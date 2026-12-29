use std::sync::mpsc;

use crate::app::{Message, task};

#[cfg(target_os = "linux")]
pub(crate) use platform::{desktop, initial_dark, serve_crossroads, str_props, val, watch_theme};

#[cfg(target_os = "linux")]
mod platform {
    use std::collections::HashMap;
    use std::sync::OnceLock;
    use std::time::Duration;

    use dbus::arg::{PropMap, RefArg, Variant};
    use dbus::{Path, blocking::Connection, channel::MatchingReceiver, message::MatchRule};
    use dbus_crossroads::{Crossroads, IfaceBuilder};
    use tokio::sync::mpsc::UnboundedSender;

    use crate::app::{Message, act};

    const PORTAL: &str = "org.freedesktop.portal.Desktop";
    const DESKTOP: &str = "/org/freedesktop/portal/desktop";
    const SETTINGS: &str = "org.freedesktop.portal.Settings";
    const APPEARANCE: &str = "org.freedesktop.appearance";
    const WM_PREFS: &str = "org.gnome.desktop.wm.preferences";
    const INTERFACE: &str = "org.gnome.desktop.interface";

    static INITIAL_DARK: OnceLock<Option<bool>> = OnceLock::new();

    #[derive(Default)]
    pub(crate) struct Desktop {
        pub(crate) dark: Option<bool>,
        pub(crate) buttons: Option<(String, String)>,
        pub(crate) title_font: Option<String>,
        pub(crate) cursor: Vec<(&'static str, String)>,
    }

    pub(crate) fn initial_dark() -> Option<bool> {
        INITIAL_DARK.get().copied().flatten()
    }

    pub(crate) fn val(v: impl RefArg + 'static) -> Variant<Box<dyn RefArg>> {
        Variant(Box::new(v) as _)
    }

    pub(crate) fn str_props<T: Send + 'static>(b: &mut IfaceBuilder<T>, pairs: &[(&str, &str)]) {
        for &(k, v) in pairs {
            let v = v.to_owned();
            b.property(k.to_owned()).get(move |_, _| Ok(v.clone()));
        }
    }

    pub(crate) fn serve_crossroads(conn: &Connection, mut cr: Crossroads) {
        let call = move |m, c: &Connection| cr.handle_message(m, c).is_ok();
        conn.start_receive(MatchRule::new_method_call(), Box::new(call));
    }

    fn read_all(conn: &Connection, spaces: &[&str], wait_ms: u64) -> HashMap<String, PropMap> {
        let p = conn.with_proxy(PORTAL, DESKTOP, Duration::from_millis(wait_ms));
        p.method_call::<(HashMap<String, PropMap>,), _, _, _>(SETTINGS, "ReadAll", (spaces,))
            .map_or_else(|_| HashMap::new(), |(all,)| all)
    }

    pub(crate) fn watch_theme(
        conn: &Connection,
        tx: UnboundedSender<Message>,
    ) -> Result<(), dbus::Error> {
        const KEY: &str = "color-scheme";
        let apply = move |dark| {
            drop(tx.send(act(move |a| {
                if a.dark_title != Some(dark) {
                    a.dark_title = Some(dark);
                }
            })));
        };
        let rule = MatchRule::new_signal(SETTINGS, "SettingChanged")
            .with_sender(PORTAL)
            .with_path(DESKTOP);
        let changed = apply.clone();
        conn.add_match(
            rule,
            move |(space, key, Variant(value)): (String, String, Variant<u32>), _, _| {
                if space == APPEARANCE && key == KEY {
                    changed(value == 1);
                }
                true
            },
        )?;
        if let Some(scheme) = read_all(conn, &[APPEARANCE], 200)
            .get(APPEARANCE)
            .and_then(|v| v.get(KEY)?.0.as_u64())
        {
            apply(scheme == 1);
        }
        Ok(())
    }

    pub(crate) fn desktop() -> Desktop {
        let Ok(conn) = Connection::new_session() else {
            return Desktop::default();
        };
        let mut all = read_all(&conn, &[APPEARANCE, WM_PREFS, INTERFACE], 50);
        let dark = all
            .get(APPEARANCE)
            .and_then(|v| v.get("color-scheme")?.0.as_u64())
            .map(|v| v == 1);
        let _ = INITIAL_DARK.set(dark);
        let wm = all.remove(WM_PREFS);
        let str_val = |map: Option<&PropMap>, key| {
            map?.get(key)?
                .0
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
        };
        let buttons = str_val(wm.as_ref(), "button-layout").and_then(|s| {
            let (l, r) = s.trim_matches('\'').split_once(':')?;
            Some((l.to_owned(), r.to_owned()))
        });
        let title_font = str_val(wm.as_ref(), "titlebar-font");
        let cursor = all
            .remove(INTERFACE)
            .into_iter()
            .flat_map(|mut vals| {
                [
                    ("XCURSOR_THEME", "cursor-theme"),
                    ("XCURSOR_SIZE", "cursor-size"),
                ]
                .into_iter()
                .filter_map(move |(name, key)| {
                    let v = vals.remove(key)?.0;
                    let s = v
                        .as_str()
                        .map(String::from)
                        .or_else(|| v.as_i64().map(|n| n.to_string()))
                        .or_else(|| v.as_u64().map(|n| n.to_string()))?;
                    Some((name, s))
                })
            })
            .collect();
        Desktop {
            dark,
            buttons,
            title_font,
            cursor,
        }
    }

    pub struct Hold(Connection, Path<'static>);

    pub fn hold() -> anyhow::Result<Hold> {
        let conn = Connection::new_session()?;
        let p = conn.with_proxy(PORTAL, DESKTOP, Duration::from_secs(5));
        let reason = val("Navify plays music".to_string());
        let args = ("", 4u32, PropMap::from([("reason".into(), reason)]));
        let (req,) = p.method_call("org.freedesktop.portal.Inhibit", "Inhibit", args)?;
        Ok(Hold(conn, req))
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            let p = self.0.with_proxy(PORTAL, &self.1, Duration::from_secs(5));
            let _: Result<(), _> = p.method_call("org.freedesktop.portal.Request", "Close", ());
        }
    }
}

#[cfg(windows)]
mod platform {
    const CONTINUOUS: u32 = 0x8000_0000;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetThreadExecutionState(flags: u32) -> u32;
    }

    pub struct Hold;

    pub fn hold() -> anyhow::Result<Hold> {
        match unsafe { SetThreadExecutionState(CONTINUOUS | 1) } {
            0 => Err(std::io::Error::last_os_error().into()),
            _ => Ok(Hold),
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            unsafe { SetThreadExecutionState(CONTINUOUS) };
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::process::{Child, Command, id};

    pub struct Hold(Child);

    pub fn hold() -> anyhow::Result<Hold> {
        let mut cmd = Command::new("caffeinate");
        Ok(Hold(cmd.args(["-i", "-w", &id().to_string()]).spawn()?))
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            let _ = (self.0.kill(), self.0.wait());
        }
    }
}

pub fn spawn(tx: tokio::sync::mpsc::UnboundedSender<Message>) -> mpsc::Sender<bool> {
    let (switch, changes) = mpsc::channel();
    let run = move || {
        let (mut held, mut shown) = (None, String::new());
        for on in changes {
            held = held.filter(|_| on);
            if on && held.is_none() {
                let res = platform::hold().inspect_err(|e| {
                    let text = format!("Could not keep the computer awake. {e}");
                    if std::mem::replace(&mut shown, text.clone()) != text {
                        let _ = tx.send(task(move |app| app.toast(&text)));
                    }
                });
                held = res.ok();
            }
        }
    };
    let _ = std::thread::Builder::new().name("power".into()).spawn(run);
    switch
}
