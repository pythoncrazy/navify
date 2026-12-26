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

#[test]
fn stop_sets_stopped_status_and_resets_position() {
    use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
    let (_bus, mut controls, client, mut rx) = service();
    let player = client.with_proxy(BUS_NAME, PATH, WAIT);
    let status = || -> String { player.get(PLAYER, "PlaybackStatus").expect("status") };
    let pos = || -> i64 { player.get(PLAYER, "Position").expect("position") };
    controls
        .update(
            None,
            Some((Some(true), Box::new(|| 42.0), false)),
            (1.0, [true; 4]),
        )
        .expect("playing");
    assert_eq!(status(), "Playing");
    let () = player.method_call(PLAYER, "Stop", ()).expect("stop");
    assert_eq!(status(), "Stopped");
    assert_eq!(pos(), 0);
    let mut app = crate::app::App::default();
    let song: Song = serde_json::from_value(serde_json::json!({
        "id": "s1",
        "title": "Song",
        "duration": 120.0
    }))
    .expect("song");
    drop(app.handle(Message::Play(vec![song], 0, String::new(), 42.0)));
    assert!(app.playing);
    assert_eq!(app.position, 42.0);
    let Some(Message::Do(action)) = rx.try_recv().ok() else {
        panic!("Stop did not send an app message");
    };
    drop(action(&mut app));
    assert!(!app.playing);
    assert_eq!(app.position, 0.0);
    controls
        .update(
            None,
            Some((Some(false), Box::new(|| 0.0), true)),
            (1.0, [true; 4]),
        )
        .expect("paused update after stop");
    assert_eq!(status(), "Stopped");
    controls
        .update(
            None,
            Some((Some(true), Box::new(|| 0.0), false)),
            (1.0, [true; 4]),
        )
        .expect("playing again");
    assert_eq!(status(), "Playing");
}
