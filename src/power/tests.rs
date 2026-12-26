use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;

use dbus::arg::{RefArg, Variant};
use dbus::blocking::Connection;
use dbus::channel::Channel;
use dbus_crossroads::Crossroads;

pub(crate) struct Bus(Child, pub(crate) String);

impl Drop for Bus {
    fn drop(&mut self) {
        self.0.kill().expect("the test bus stops");
        self.0.wait().expect("the test bus stops");
    }
}

pub(crate) fn bus() -> Bus {
    let mut daemon = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--print-address=1"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("dbus-daemon starts");
    let mut address = String::new();
    let out = daemon.stdout.as_mut().expect("the address is on stdout");
    BufReader::new(out)
        .read_line(&mut address)
        .expect("dbus-daemon prints its address");
    Bus(daemon, address.trim().to_string())
}

pub(crate) fn channel(address: &str) -> Channel {
    let mut channel = Channel::open_private(address).expect("the test bus accepts a connection");
    channel
        .register()
        .expect("the test bus registers the connection");
    channel
}

#[test]
fn cursor_comes_from_the_desktop_settings() {
    use std::collections::HashMap;

    let bus = bus();
    let client = Connection::from(channel(&bus.1));
    assert!(super::cursor(&client).is_empty());
    let (ready, started) = mpsc::channel();
    let server = bus.1.clone();
    std::thread::spawn(move || {
        let server = Connection::from(channel(&server));
        server
            .request_name("org.freedesktop.portal.Desktop", false, false, false)
            .unwrap();
        let mut crossroads = Crossroads::new();
        let settings = crossroads.register("org.freedesktop.portal.Settings", |b| {
            b.method(
                "ReadAll",
                ("namespaces",),
                ("value",),
                move |_, _, (spaces,): (Vec<String>,)| {
                    assert_eq!(spaces, ["org.gnome.desktop.interface"]);
                    let props = dbus::arg::PropMap::from([
                        (
                            "cursor-theme".into(),
                            Variant(Box::new("Yaru".to_string()) as Box<dyn RefArg>),
                        ),
                        (
                            "cursor-size".into(),
                            Variant(Box::new(48i32) as Box<dyn RefArg>),
                        ),
                    ]);
                    Ok((HashMap::from([(spaces[0].clone(), props)]),))
                },
            );
        });
        crossroads.insert("/org/freedesktop/portal/desktop", &[settings], ());
        ready.send(()).unwrap();
        crossroads.serve(&server)
    });
    started.recv().unwrap();
    let wanted = [
        ("XCURSOR_THEME", "Yaru".to_string()),
        ("XCURSOR_SIZE", "48".to_string()),
    ];
    assert_eq!(super::cursor(&client), wanted);
}

#[test]
fn cursor_does_not_stall_on_a_silent_portal() {
    let bus = bus();
    let silent = Connection::from(channel(&bus.1));
    silent
        .request_name("org.freedesktop.portal.Desktop", false, false, false)
        .unwrap();
    let client = Connection::from(channel(&bus.1));
    let start = std::time::Instant::now();
    assert!(super::cursor(&client).is_empty());
    assert!(start.elapsed() < std::time::Duration::from_millis(800));
    drop(silent);
}

#[test]
fn a_failed_hold_shows_its_error_one_time() {
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent") };
    let (tx, mut notes) = tokio::sync::mpsc::unbounded_channel();
    let switch = super::spawn(tx);
    for on in [true, false, true, false] {
        switch.send(on).expect("the power thread runs");
    }
    drop(switch);
    let mut count = 0;
    while notes.blocking_recv().is_some() {
        count += 1;
    }
    assert_eq!(count, 1);
}
