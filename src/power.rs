use std::sync::mpsc;

use crate::app::{Message, task};

#[cfg(target_os = "linux")]
pub use platform::cursor;
#[cfg(target_os = "linux")]
pub(crate) use platform::{serve_crossroads, str_props, val, watch_theme};

#[cfg(target_os = "linux")]
mod platform {
    use std::time::Duration;

    use dbus::arg::{PropMap, RefArg, Variant};
    use dbus::{Path, blocking::Connection, channel::MatchingReceiver, message::MatchRule};
    use dbus_crossroads::{Crossroads, IfaceBuilder};
    use tokio::sync::mpsc::UnboundedSender;

    use crate::app::{Message, act};

    const PORTAL: &str = "org.freedesktop.portal.Desktop";
    const DESKTOP: &str = "/org/freedesktop/portal/desktop";
    const SETTINGS: &str = "org.freedesktop.portal.Settings";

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

    fn settings(conn: &Connection, space: &str) -> Option<PropMap> {
        let p = conn.with_proxy(PORTAL, DESKTOP, Duration::from_millis(200));
        let (mut all,): (std::collections::HashMap<String, PropMap>,) =
            p.method_call(SETTINGS, "ReadAll", (&[space][..],)).ok()?;
        all.remove(space)
    }

    pub(crate) fn watch_theme(
        conn: &Connection,
        tx: UnboundedSender<Message>,
    ) -> Result<(), dbus::Error> {
        const SPACE: &str = "org.freedesktop.appearance";
        const KEY: &str = "color-scheme";
        let apply = move |dark| drop(tx.send(act(move |a| a.dark_title = Some(dark))));
        let rule = MatchRule::new_signal(SETTINGS, "SettingChanged")
            .with_sender(PORTAL)
            .with_path(DESKTOP);
        let changed = apply.clone();
        conn.add_match(
            rule,
            move |(space, key, Variant(value)): (String, String, Variant<u32>), _, _| {
                if space == SPACE && key == KEY {
                    changed(value == 1);
                }
                true
            },
        )?;
        if let Some(values) = settings(conn, SPACE)
            && let Some(scheme) = values.get(KEY).and_then(|v| v.0.as_u64())
        {
            apply(scheme == 1);
        }
        Ok(())
    }

    pub fn cursor(conn: &Connection) -> Vec<(&'static str, String)> {
        let Some(mut values) = settings(conn, "org.gnome.desktop.interface") else {
            return Vec::new();
        };
        [
            ("XCURSOR_THEME", "cursor-theme"),
            ("XCURSOR_SIZE", "cursor-size"),
        ]
        .into_iter()
        .filter_map(|(name, key)| {
            let Variant(v) = values.remove(key)?;
            let s = v.as_str().map(String::from);
            Some((name, s.or_else(|| v.as_i64().map(|n| n.to_string()))?))
        })
        .collect()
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

#[cfg(all(test, target_os = "linux"))]
pub(crate) mod tests;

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
    let thread = std::thread::Builder::new().name("power".into());
    let _ = thread.spawn(run);
    switch
}
