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

fn cursor_from(method: &'static str) -> Vec<(&'static str, String)> {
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
                method,
                ("namespace", "key"),
                ("value",),
                move |_, _, (space, key): (String, String)| {
                    assert_eq!(space, "org.gnome.desktop.interface");
                    let value: Box<dyn RefArg> = match key.as_str() {
                        "cursor-theme" => Box::new("Yaru".to_string()),
                        _ => Box::new(48),
                    };
                    let value = match method {
                        "Read" => Box::new(Variant(value)),
                        _ => value,
                    };
                    Ok((Variant(value),))
                },
            );
        });
        crossroads.insert("/org/freedesktop/portal/desktop", &[settings], ());
        ready.send(()).unwrap();
        crossroads.serve(&server)
    });
    started.recv().unwrap();
    super::cursor(&client)
}

#[test]
fn cursor_comes_from_the_desktop_settings() {
    let wanted = [
        ("XCURSOR_THEME", "Yaru".to_string()),
        ("XCURSOR_SIZE", "48".to_string()),
    ];
    assert_eq!(cursor_from("ReadOne"), wanted);
    assert_eq!(cursor_from("Read"), wanted);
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
