use std::sync::mpsc;

use crate::app::{Message, task};

#[cfg(target_os = "linux")]
pub use platform::cursor;

#[cfg(target_os = "linux")]
mod platform {
    use std::time::Duration;

    use dbus::arg::{PropMap, RefArg, Variant};
    use dbus::{Path, blocking::Connection};

    const PORTAL: &str = "org.freedesktop.portal.Desktop";
    const DESKTOP: &str = "/org/freedesktop/portal/desktop";

    pub fn cursor(conn: &Connection) -> Vec<(&'static str, String)> {
        let p = conn.with_proxy(PORTAL, DESKTOP, Duration::from_millis(500));
        [
            ("XCURSOR_THEME", "cursor-theme"),
            ("XCURSOR_SIZE", "cursor-size"),
        ]
        .into_iter()
        .filter_map(|(name, key)| {
            let args = ("org.gnome.desktop.interface", key);
            let call = |m| p.method_call("org.freedesktop.portal.Settings", m, args);
            let reply = call("ReadOne").or_else(|e| match e.name() {
                Some("org.freedesktop.DBus.Error.UnknownMethod") => call("Read"),
                _ => Err(e),
            });
            let (Variant(v),): (Variant<Box<dyn RefArg>>,) = reply.ok()?;
            let s = v.as_str().map(String::from);
            Some((name, s.or_else(|| v.as_i64().map(|n| n.to_string()))?))
        })
        .collect()
    }

    pub struct Hold(Connection, Path<'static>);

    pub fn hold() -> anyhow::Result<Hold> {
        let conn = Connection::new_session()?;
        let p = conn.with_proxy(PORTAL, DESKTOP, Duration::from_secs(5));
        let reason = Variant(Box::new("Navify plays music".to_string()) as _);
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
    thread.spawn(run).expect("the system starts a thread");
    switch
}
