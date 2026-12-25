use tokio::sync::mpsc::UnboundedReceiver;

use super::*;
use crate::power::tests::{Bus, bus, channel};

const WAIT: Duration = Duration::from_secs(5);

fn service() -> (Bus, MediaControls, Connection, UnboundedReceiver<Message>) {
    let bus = bus();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let controls = MediaControls::serve(channel(&bus.1), tx).expect("media controls");
    let client = Connection::from(channel(&bus.1));
    (bus, controls, client, rx)
}

#[test]
fn a_status_that_does_not_change_sends_no_signal() {
    let (_bus, mut controls, client, _rx) = service();
    let (tx, signals) = std::sync::mpsc::channel();
    let rule = MatchRule::new().with_path(PATH);
    client.add_match_no_cb(&rule.match_str()).expect("a match");
    let send = move |s: dbus::Message, _: &Connection| tx.send(s).is_ok();
    client.start_receive(rule, Box::new(send));
    let next = || loop {
        if let Ok(signal) = signals.try_recv() {
            return signal.member().expect("a signal name").to_string();
        }
        assert!(client.process(WAIT).expect("bus runs"), "no signal");
    };
    let mut play = |moved, at: f32| {
        let state = (Some(true), Box::new(move || at) as Clock, moved);
        controls
            .update(None, Some(state), (1.0, [false; 4]))
            .expect("update");
    };
    play(false, 0.0);
    assert_eq!(next(), "PropertiesChanged");
    play(false, 0.0);
    play(true, 1.0);
    assert_eq!(next(), "Seeked");
}

#[test]
fn the_player_names_its_desktop_entry() {
    use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
    let (_bus, _controls, client, _rx) = service();
    let player = client.with_proxy(BUS_NAME, PATH, WAIT);
    let read = |name| -> String { player.get("org.mpris.MediaPlayer2", name).expect("value") };
    let dir = env!("CARGO_MANIFEST_DIR");
    let file = format!("{dir}/assets/{}.desktop", read("DesktopEntry"));
    let entry = std::fs::read_to_string(&file).expect("the desktop entry");
    let name = format!("\nName={}\n", read("Identity"));
    assert!(entry.contains(&name), "{name} is not in {file}");
}

#[test]
fn a_seek_of_zero_does_nothing() {
    let (_bus, _controls, client, mut rx) = service();
    let player = client.with_proxy(BUS_NAME, PATH, WAIT);
    for (offset, sent) in [(0_i64, false), (1_000_000, true)] {
        let () = player.method_call(PLAYER, "Seek", (offset,)).expect("seek");
        assert_eq!(rx.try_recv().is_ok(), sent);
    }
}

#[test]
fn a_song_with_no_id_is_no_track() {
    let track = properties(Some(&Song::default()), None).remove("mpris:trackid");
    let no_track = Some("/org/mpris/MediaPlayer2/TrackList/NoTrack");
    assert_eq!(track.expect("track").0.as_str(), no_track);
}
