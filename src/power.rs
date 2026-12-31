use std::sync::mpsc;

use crate::app::{Message, task};

#[cfg(target_os = "linux")]
pub(crate) use platform::{desktop, initial_dark, serve_crossroads, str_props, val, watch_theme};

#[cfg(target_os = "linux")]
mod platform {
    use std::collections::HashMap;
    use std::path::PathBuf;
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
        pub(crate) gtk_theme: Option<String>,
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

    fn gtk_theme_env() -> (Option<String>, Option<bool>) {
        let Ok(raw) = std::env::var("GTK_THEME") else {
            return (None, None);
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return (None, None);
        }
        let (name, variant) = trimmed.split_once(':').unwrap_or((trimmed, ""));
        let theme = (!name.trim().is_empty()).then(|| name.trim().to_owned());
        let dark = match variant.trim().to_ascii_lowercase().as_str() {
            "dark" => Some(true),
            "light" => Some(false),
            _ => None,
        };
        (theme, dark)
    }

    pub(crate) fn watch_theme(
        conn: &Connection,
        tx: UnboundedSender<Message>,
    ) -> Result<(), dbus::Error> {
        const KEY: &str = "color-scheme";
        let pinned = gtk_theme_env().1.is_some();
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
                if !pinned && space == APPEARANCE && key == KEY {
                    let mut dark = matches!(value, 1 | 2).then_some(value == 1);
                    read_gtk_ini(&mut None, &mut dark, &mut None);
                    changed(dark == Some(true));
                }
                true
            },
        )?;
        if !pinned
            && let Some(scheme) = read_all(conn, &[APPEARANCE], 200)
                .get(APPEARANCE)
                .and_then(|v| v.get(KEY)?.0.as_u64())
                .filter(|&s| matches!(s, 1 | 2))
        {
            apply(scheme == 1);
        }
        Ok(())
    }

    fn parse_layout(s: &str) -> Option<(String, String)> {
        let (l, r) = s.trim().trim_matches('\'').split_once(':')?;
        Some((l.to_owned(), r.to_owned()))
    }

    fn read_gtk_ini(
        theme: &mut Option<String>,
        dark: &mut Option<bool>,
        buttons: &mut Option<(String, String)>,
    ) {
        let cfg = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
        let Some(cfg) = cfg else { return };
        for sub in ["gtk-4.0/settings.ini", "gtk-3.0/settings.ini"] {
            if theme.is_some() && dark.is_some() && buttons.is_some() {
                break;
            }
            let Ok(text) = std::fs::read_to_string(cfg.join(sub)) else {
                continue;
            };
            let mut in_settings = true;
            for raw in text.lines() {
                let line = raw.trim();
                if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                    continue;
                }
                if line.starts_with('[') && line.ends_with(']') {
                    in_settings = line[1..line.len() - 1]
                        .trim()
                        .eq_ignore_ascii_case("settings");
                    continue;
                }
                if !in_settings {
                    continue;
                }
                let Some((k, v)) = line.split_once('=') else {
                    continue;
                };
                let (k, v) = (k.trim(), v.trim());
                if k == "gtk-theme-name" && theme.is_none() && !v.is_empty() {
                    *theme = Some(v.to_owned());
                } else if k == "gtk-application-prefer-dark-theme" && dark.is_none() {
                    *dark = match v.to_ascii_lowercase().as_str() {
                        "true" | "1" => Some(true),
                        "false" | "0" => Some(false),
                        _ => None,
                    };
                } else if k == "gtk-decoration-layout" && buttons.is_none() {
                    *buttons = parse_layout(v);
                }
            }
        }
    }

    pub(crate) fn desktop() -> Desktop {
        let mut all = Connection::new_session()
            .map(|c| read_all(&c, &[APPEARANCE, WM_PREFS, INTERFACE], 50))
            .unwrap_or_default();
        let scheme = all
            .get(APPEARANCE)
            .and_then(|v| v.get("color-scheme")?.0.as_u64());
        let mut dark = match scheme {
            Some(1) => Some(true),
            Some(2) => Some(false),
            _ => None,
        };
        let wm = all.remove(WM_PREFS);
        let str_val = |map: Option<&PropMap>, key| {
            map?.get(key)?
                .0
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
        };
        let mut buttons = str_val(wm.as_ref(), "button-layout").and_then(|s| parse_layout(&s));
        let title_font = str_val(wm.as_ref(), "titlebar-font");
        let iface = all.remove(INTERFACE);
        let mut gtk_theme = str_val(iface.as_ref(), "gtk-theme");
        let cursor = iface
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
        let (env_theme, env_dark) = gtk_theme_env();
        if let Some(name) = env_theme {
            gtk_theme = Some(name);
        }
        if let Some(d) = env_dark {
            dark = Some(d);
        }
        if gtk_theme.is_none() || dark.is_none() || buttons.is_none() {
            read_gtk_ini(&mut gtk_theme, &mut dark, &mut buttons);
        }
        if dark.is_none() && scheme == Some(0) {
            dark = Some(false);
        }
        let _ = INITIAL_DARK.set(dark);
        Desktop {
            dark,
            buttons,
            title_font,
            gtk_theme,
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
