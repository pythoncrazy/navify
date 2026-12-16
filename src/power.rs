use std::sync::mpsc;

use tokio::sync::mpsc::UnboundedSender;

use crate::app::{Message, task};

use platform::hold;

#[cfg(target_os = "linux")]
mod platform {
    use std::time::Duration;

    use dbus::arg::{PropMap, Variant};
    use dbus::{Path, blocking::Connection};

    const PORTAL: &str = "org.freedesktop.portal.Desktop";
    const TIMEOUT: Duration = Duration::from_secs(5);

    pub struct Hold {
        conn: Connection,
        request: Path<'static>,
    }

    pub fn hold() -> Result<Hold, String> {
        let conn = Connection::new_session().map_err(|e| e.to_string())?;
        let portal = conn.with_proxy(PORTAL, "/org/freedesktop/portal/desktop", TIMEOUT);
        let mut options = PropMap::new();
        let reason = Variant(Box::new("Navify plays music".to_string()) as _);
        options.insert("reason".to_string(), reason);
        let args = ("", 4u32, options);
        let (request,) = portal
            .method_call("org.freedesktop.portal.Inhibit", "Inhibit", args)
            .map_err(|e| e.to_string())?;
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

#[cfg(windows)]
mod platform {
    const CONTINUOUS: u32 = 0x8000_0000;
    const SYSTEM_REQUIRED: u32 = 1;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetThreadExecutionState(flags: u32) -> u32;
    }

    pub struct Hold;

    pub fn hold() -> Result<Hold, String> {
        match unsafe { SetThreadExecutionState(CONTINUOUS | SYSTEM_REQUIRED) } {
            0 => Err(std::io::Error::last_os_error().to_string()),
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

    pub fn hold() -> Result<Hold, String> {
        Command::new("caffeinate")
            .args(["-i", "-w", &id().to_string()])
            .spawn()
            .map(Hold)
            .map_err(|e| e.to_string())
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
        let mut held = None;
        for on in changes {
            if !on {
                held = None;
            } else if held.is_none() {
                let result = hold().inspect_err(|e| {
                    let text = format!("Could not keep the computer awake. {e}");
                    let _ = tx.send(task(move |app| app.toast(&text)));
                });
                held = result.ok();
            }
        }
    };
    let thread = std::thread::Builder::new().name("power".into());
    thread.spawn(run).expect("the system starts a thread");
    switch
}
