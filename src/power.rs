use std::sync::mpsc;

use tokio::sync::mpsc::UnboundedSender;

use crate::app::{Message, task};

#[cfg(target_os = "linux")]
pub use platform::cursor;
use platform::hold;

#[cfg(target_os = "linux")]
mod platform {
    use std::time::Duration;

    use dbus::arg::{PropMap, RefArg, Variant};
    use dbus::{Path, blocking::Connection};

    const PORTAL: &str = "org.freedesktop.portal.Desktop";
    const DESKTOP: &str = "/org/freedesktop/portal/desktop";
    const TIMEOUT: Duration = Duration::from_secs(5);

    pub fn cursor(conn: &Connection) -> Vec<(&'static str, String)> {
        let portal = conn.with_proxy(PORTAL, DESKTOP, Duration::from_millis(500));
        let keys = [
            ("XCURSOR_THEME", "cursor-theme"),
            ("XCURSOR_SIZE", "cursor-size"),
        ];
        let read = |(name, key)| {
            let args = ("org.gnome.desktop.interface", key);
            let call = |method| portal.method_call("org.freedesktop.portal.Settings", method, args);
            let reply = call("ReadOne").or_else(|e| match e.name() {
                Some("org.freedesktop.DBus.Error.UnknownMethod") => call("Read"),
                _ => Err(e),
            });
            let (Variant(value),): (Variant<Box<dyn RefArg>>,) = reply.ok()?;
            let text = value.as_str().map(String::from);
            let text = text.or_else(|| value.as_i64().map(|n| n.to_string()));
            text.map(|text| (name, text))
        };
        keys.into_iter().filter_map(read).collect()
    }

    pub struct Hold {
        conn: Connection,
        request: Path<'static>,
    }

    pub fn hold() -> anyhow::Result<Hold> {
        let conn = Connection::new_session()?;
        let portal = conn.with_proxy(PORTAL, DESKTOP, TIMEOUT);
        let reason = Variant(Box::new("Navify plays music".to_string()) as _);
        let args = ("", 4u32, PropMap::from([("reason".to_string(), reason)]));
        let (request,) = portal.method_call("org.freedesktop.portal.Inhibit", "Inhibit", args)?;
        Ok(Hold { conn, request })
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            let request = self.conn.with_proxy(PORTAL, &self.request, TIMEOUT);
            let _: Result<(), _> =
                request.method_call("org.freedesktop.portal.Request", "Close", ());
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) mod tests;

#[cfg(windows)]
mod platform {
    const CONTINUOUS: u32 = 0x8000_0000;
    const SYSTEM_REQUIRED: u32 = 1;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetThreadExecutionState(flags: u32) -> u32;
    }

    pub struct Hold;

    pub fn hold() -> anyhow::Result<Hold> {
        match unsafe { SetThreadExecutionState(CONTINUOUS | SYSTEM_REQUIRED) } {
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
        let mut command = Command::new("caffeinate");
        Ok(Hold(command.args(["-i", "-w", &id().to_string()]).spawn()?))
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

pub fn spawn(tx: UnboundedSender<Message>) -> mpsc::Sender<bool> {
    let (switch, changes) = mpsc::channel::<bool>();
    let run = move || {
        let (mut held, mut shown) = (None, String::new());
        for on in changes {
            if !on {
                held = None;
            } else if held.is_none() {
                let result = hold().inspect_err(|e| {
                    let text = format!("Could not keep the computer awake. {e}");
                    if std::mem::replace(&mut shown, text.clone()) != text {
                        let _ = tx.send(task(move |app| app.toast(&text)));
                    }
                });
                held = result.ok();
            }
        }
    };
    let thread = std::thread::Builder::new().name("power".into());
    thread.spawn(run).expect("the system starts a thread");
    switch
}
