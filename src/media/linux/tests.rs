use std::sync::mpsc;

use dbus::message::Message;

use super::*;
use crate::power::tests::{Bus, bus, channel};

const WAIT: Duration = Duration::from_secs(5);

fn service(
    handler: impl Fn(MediaControlEvent) + Send + 'static,
) -> (Bus, MediaControls, Connection) {
    let bus = bus();
    let config = PlatformConfig {
        display_name: "navify",
        dbus_name: "navify",
        hwnd: None,
    };
    let mut controls = MediaControls::new(config).expect("the media controls");
    let serve = controls.serve(channel(&bus.1), handler);
    serve.expect("the media controls start");
    let client = Connection::from(channel(&bus.1));
    (bus, controls, client)
}

#[test]
fn a_status_that_does_not_change_sends_no_signal() {
    let (_bus, mut controls, client) = service(|_| {});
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

#[test]
fn the_player_names_its_desktop_entry() {
    use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
    let (_bus, _controls, client) = service(|_| {});
    let player = client.with_proxy("org.mpris.MediaPlayer2.navify", PATH, WAIT);
    let read = |name| -> String {
        let value = player.get("org.mpris.MediaPlayer2", name);
        value.expect("the property has a value")
    };
    let file = format!(
        "{}/assets/{}.desktop",
        env!("CARGO_MANIFEST_DIR"),
        read("DesktopEntry")
    );
    let entry = std::fs::read_to_string(&file).expect("the desktop entry");
    let name = format!("\nName={}\n", read("Identity"));
    assert!(entry.contains(&name), "{name} is not in {file}");
}

#[test]
fn a_seek_of_zero_does_nothing() {
    let (tx, events) = mpsc::channel();
    let (_bus, _controls, client) = service(move |event| drop(tx.send(event)));
    let player = client.with_proxy("org.mpris.MediaPlayer2.navify", PATH, WAIT);
    for offset in [0, 1_000_000_i64] {
        let () = player
            .method_call(PLAYER, "Seek", (offset,))
            .expect("a seek");
    }
    let event = events.recv_timeout(WAIT).expect("an event");
    let second = MediaControlEvent::SeekBy(Forward, Duration::from_secs(1));
    assert_eq!(format!("{event:?}"), format!("{second:?}"));
}

#[test]
fn a_song_with_no_id_is_no_track() {
    let metadata = MediaMetadata {
        id: Some(""),
        ..Default::default()
    };
    let mut all = properties(metadata);
    let track = all.remove("mpris:trackid").expect("a track id");
    let no_track = Some("/org/mpris/MediaPlayer2/TrackList/NoTrack");
    assert_eq!(track.0.as_str(), no_track);
}
