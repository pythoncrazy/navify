use std::sync::mpsc;

use dbus::message::Message;

use super::*;
use crate::power::tests::{Bus, bus, channel};

const WAIT: Duration = Duration::from_secs(5);

fn service() -> (Bus, MediaControls, Connection) {
    let bus = bus();
    let config = PlatformConfig {
        display_name: "navify",
        dbus_name: "navify",
        hwnd: None,
    };
    let mut controls = MediaControls::new(config).expect("the media controls");
    let serve = controls.serve(channel(&bus.1), |_| {});
    serve.expect("the media controls start");
    let client = Connection::from(channel(&bus.1));
    (bus, controls, client)
}

#[test]
fn a_status_that_does_not_change_sends_no_signal() {
    let (_bus, mut controls, client) = service();
    let (tx, signals) = mpsc::channel();
    let rule = MatchRule::new().with_path(PATH);
    client.add_match_no_cb(&rule.match_str()).expect("a match");
    client.start_receive(
        rule,
        Box::new(move |signal: Message, _| tx.send(signal).is_ok()),
    );
    let next = || loop {
        if let Ok(signal) = signals.try_recv() {
            return signal.member().expect("a signal name").to_string();
        }
        assert!(
            client.process(WAIT).expect("the test bus runs"),
            "no signal"
        );
    };
    controls
        .set_playback(MediaPlayback::Playing { progress: None })
        .expect("a status");
    assert_eq!(next(), "PropertiesChanged");
    controls
        .set_playback(MediaPlayback::Playing { progress: None })
        .expect("the same status");
    controls.set_clock(Box::new(|| 1.0), true).expect("a seek");
    assert_eq!(next(), "Seeked");
}
