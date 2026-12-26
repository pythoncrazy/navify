use super::*;

#[tokio::test]
async fn failed_scrobbles_do_not_count() {
    let mut a = test_app();
    let _ = a.update(Message::Play(songs("a"), 0, "t".into(), 0.0));
    a.listening.heard = 60.0;
    let sent = a.listen(false);
    assert_eq!(a.edits.plays["a"], 1);
    drain(&mut a, sent, |_| false).await;
    assert!(a.toast.is_some() && a.edits.plays["a"] == 0);
}

#[tokio::test]
async fn a_full_play_count_does_not_wrap_or_drop_on_a_failed_scrobble() {
    let mut a = test_app();
    let _ = a.update(play(vec![with(song("a"), |s| s.play_count = u32::MAX)]));
    a.listening.heard = 60.0;
    let sent = a.listen(false);
    drain(&mut a, sent, |_| false).await;
    assert!(a.toast.is_some());
    assert_eq!(a.edits.plays["a"], u32::MAX);
}

#[tokio::test]
async fn stations_have_no_restart_and_no_place_in_playlists() {
    let mut a = test_app();
    let mut v = songs("ab");
    v[1].url = "http://127.0.0.1:9/radio".into();
    let _ = a.update(Message::Play(v, 1, String::new(), 0.0));
    a.position = 9.0;
    assert_eq!(playing(send(&mut a, [Message::Prev])), "a");
    assert_eq!(ids(crate::pages::add_songs(&a)), "a");
}

#[tokio::test]
async fn the_sleep_timer_stops_playback() {
    let mut a = test_app();
    let _ = a.update(play(songs("abc")));
    let old = a.sleep(Some(1));
    let stop = a.sleep(Some(2));
    drain(&mut a, old, |_| false).await;
    assert!(a.playing, "The old timer stopped playback.");
    drain(&mut a, stop, |_| false).await;
    assert!(!a.playing && a.loaded && a.sleep.is_none());
    let _ = a.update(Message::Toggle);
    let _ = a.sleep(Some(0));
    let n = plays(&a);
    let _ = a.audio_event(n, Event::Ended);
    assert!(!a.playing && a.sleep.is_none());
    assert_eq!((playing(&a), a.position), ("b", 0.0));
    let _ = a.update(Message::Toggle);
    assert!(a.playing);
}

#[tokio::test]
async fn a_resume_after_a_playback_error_keeps_the_listened_time() {
    let mut a = test_app();
    a.cfg.settings.scrobble = true;
    let long = with(song("a"), |v| v.duration = 600.0);
    let _ = a.update(play(vec![long]));
    a.listening.heard = 250.0;
    drop(a.listen(true));
    assert!(a.listening.sent);
    a.position = 300.0;
    let n = plays(&a);
    let _ = a.audio_event(n, Event::Error("down".into()));
    let _ = a.update(Message::Toggle);
    assert!(a.playing && a.listening.sent && a.listening.heard >= 250.0);
}

#[tokio::test]
async fn a_server_error_in_place_of_audio_shows_the_server_message() {
    let mut a = test_app();
    let _ = a.update(play(songs("ab")));
    let body = json!({"subsonic-response": {"status": "failed",
        "error": {"code": 70, "message": "Song not found"}}});
    let _ = a.audio_event(0, Event::Failed("b".into(), body.to_string()));
    let toast = a.toast.map(|(_, text)| text);
    let note = "Playback failed. The server reported error 70: Song not found";
    assert_eq!(toast.as_deref(), Some(note));
}

#[tokio::test]
async fn a_new_song_at_a_saved_position_gets_its_own_scrobble_state() {
    let mut a = test_app();
    a.cfg.settings.scrobble = true;
    let long = |id| with(song(id), |v| v.duration = 600.0);
    let _ = a.update(Message::Play(
        vec![long("a"), long("b")],
        0,
        String::new(),
        0.0,
    ));
    a.listening.heard = 250.0;
    drop(a.listen(true));
    drop(a.halt());
    drop(a.play_index(1, 42.0));
    assert!(!a.listening.sent && a.listening.heard < 1.0);
    drop(a.halt());
    a.position = 95.0;
    a.cfg.settings.queue_skip = "B".into();
    let _ = a.update(play(vec![long("b")]));
    assert!(a.queue.is_empty() && a.position == 0.0);
    let _ = a.update(Message::Play(
        vec![long("b"), long("c")],
        0,
        String::new(),
        5.0,
    ));
    assert!(playing(&a) == "c" && a.position == 0.0);
    a.queue = vec![with(song("c"), |v| v.duration = 0.0)].into();
    drop(a.play_index(0, 0.0));
    a.position = 60.0;
    drop(a.seek(80.0));
    assert_eq!(a.position, 60.0);
}

#[tokio::test]
async fn a_removed_song_does_not_play_after_a_late_start_event() {
    let mut a = test_app();
    send(&mut a, [play(songs("abc")), remove_from_queue(1)]);
    let n = plays(&a);
    let _ = a.audio_event(n, Event::Started("b".into()));
    assert_eq!(playing(&a), "c");
    send(&mut a, [play(songs("abcb")), remove_from_queue(1)]);
    let n = plays(&a);
    let _ = a.audio_event(n, Event::Started("b".into()));
    assert_eq!((playing(&a), a.queue.index), ("c", 1));
}

#[test]
fn gain_follows_the_replaygain_settings() {
    let mut a = test_app();
    let song = |gains| item::<Song>(json!({"id": "s", "replayGain": gains}));
    let near = |a: &App, song: &Song, db: f32| (20.0 * a.gain(song).log10() - db).abs() < 0.01;
    let track = song(json!({"trackGain": 6.0, "trackPeak": 1.5}));
    assert!(near(&a, &track, -20.0 * 1.5f32.log10()));
    a.cfg.settings.rg_clip = false;
    assert!(near(&a, &track, 6.0));
    a.cfg.settings.preamp_db = -2.0;
    assert!(near(&a, &track, 4.0));
    a.cfg.settings.replaygain = "off".into();
    assert_eq!(a.gain(&track), 1.0);
    let album = song(json!({"albumGain": 6.0, "albumPeak": 2.0, "trackPeak": 1.0}));
    (a.cfg.settings.replaygain, a.cfg.settings.rg_clip) = ("album".into(), true);
    a.cfg.settings.preamp_db = 0.0;
    assert!(near(&a, &album, -20.0 * 2.0f32.log10()));
}

#[tokio::test]
async fn playback_does_not_count_a_track_before_it_starts() {
    let mut a = test_app();
    a.cfg.settings.crossfade_secs = 12.0;
    let short = item(json!({"id": "short", "duration": 3}));
    let _ = a.update(play(vec![short]));
    assert!(!a.edits.plays.contains_key("short"));
    let _ = a.clear_queue();
    assert!(a.edits.plays.is_empty());
}

#[tokio::test]
async fn the_connect_panel_names_a_saved_device_that_is_not_available() {
    let _input = INPUT.lock().await;
    let mut a = test_app();
    a.panel = panel::DEVICES;
    let id = "alsa:hw:CARD=Gone,DEV=0";
    a.cfg.settings.device = id.into();
    a.cfg.settings.device_name = "USB DAC".into();
    let mut ui = window_ui(&a);
    assert!(ui.find("USB DAC").is_ok() && ui.find("This device is not available.").is_err());
    drop(ui);
    let speakers = ("x".to_string(), "Speakers".to_string());
    put(&mut a, "devices", vec![speakers.clone()]);
    let mut ui = window_ui(&a);
    assert!(ui.find(id).is_err() && ui.find("USB DAC").is_ok());
    assert!(ui.find("This device is not available.").is_ok());
    assert!(ui.find("System default").is_ok());
    let speakers_at = ui.find("Speakers").expect("a device").bounds().center();
    click_at(&mut ui, speakers_at);
    ui.into_messages().for_each(|m| drop(a.update(m)));
    let settings = a.cfg.settings;
    assert_eq!((settings.device, settings.device_name), speakers);
}

#[test]
fn a_long_device_name_stays_in_the_connect_panel() {
    let mut a = test_app();
    a.panel = panel::DEVICES;
    let (word, words) = ("W".repeat(80), "Words of a long device name ".repeat(4));
    put(
        &mut a,
        "devices",
        vec![("x".to_string(), word.clone()), ("y".into(), words)],
    );
    a.cfg.settings.device = word;
    let mut ui = window_ui(&a);
    let right = 16.0 + a.library_width() + a.pane_w() + 8.0 + a.right_w();
    let names = texts(&mut ui, |content| content.starts_with('W'));
    assert_eq!(names.len(), 3);
    for (name, at) in names {
        let shown = width(&name, 16.0, Medium);
        let lines = at.height / (16.0 * 1.3);
        assert!(
            at.x + shown <= right - 8.0 && lines < 1.5,
            "{name} {at:?} {right}"
        );
    }
}

#[tokio::test]
async fn a_song_that_fades_into_the_next_song_counts_as_played() {
    for (by_time, part) in [(true, 50.0), (false, 100.0)] {
        let mut a = test_app();
        let settings = &mut a.cfg.settings;
        (settings.scrobble, settings.scrobble_by_time) = (true, by_time);
        (settings.scrobble_pct, settings.crossfade_secs) = (part, 6.0);
        let long = with(song("a"), |v| v.duration = 180.0);
        let _ = a.update(play(vec![long, song("b")]));
        a.listening.heard = 173.0;
        drop(a.listen(true));
        assert!(!a.edits.plays.contains_key("a"));
        a.listening.heard = 174.3;
        let _ = a.audio_event(0, Event::Started("b".into()));
        assert_eq!((playing(&a), a.edits.plays.get("a")), ("b", Some(&1)));
    }
}

#[tokio::test]
async fn a_new_play_of_the_last_song_at_a_line_counts_again() {
    let mut a = test_app();
    a.cfg.settings.scrobble = true;
    let long = vec![with(song("a"), |v| v.duration = 600.0)];
    let _ = a.update(play(long.clone()));
    a.listening.heard = 100.0;
    let _ = a.update(play(songs("b")));
    assert!(a.edits.plays.is_empty());
    let _ = a.update(play(long.clone()));
    a.listening.heard = 300.0;
    drop(a.listen(true));
    let _ = a.audio_event(0, Event::Ended);
    assert!(!a.loaded && a.edits.plays["a"] == 1);
    let _ = a.update(Message::Play(long, 0, String::new(), 60.0));
    a.listening.heard = 300.0;
    drop(a.listen(true));
    assert_eq!((a.position, a.edits.plays["a"]), (60.0, 2));
}

#[tokio::test]
async fn a_hover_opens_no_song_that_the_click_does_not_play() {
    let mut a = player_app();
    loaded(&mut a, "album:a1", (Album::default(), songs("abc")));
    for (mode, aim, hover, opens) in [
        (2, None, Some("album:a1#1"), false),
        (1, Some("album:a1"), None, false),
        (1, None, Some("album:a1#1"), true),
        (0, Some("album:a1"), None, true),
    ] {
        a.cfg.settings.play_mode = mode;
        (a.warm.aim, a.warm.opened) = (aim.map(String::from), None);
        a.hover = hover.map(String::from);
        let _ = a.update(Message::Noop);
        assert_eq!(a.warm.opened.is_some(), opens, "mode {mode}");
    }
}

#[tokio::test]
async fn a_next_song_that_fails_to_start_becomes_the_current_song() {
    let mut a = test_app();
    let _ = a.update(play(songs("abcd")));
    a.position = 59.5;
    let _ = a.audio_event(0, Event::Failed("b".into(), "down".into()));
    assert_eq!(
        (playing(&a), a.position, a.playing, a.loaded),
        ("b", 0.0, false, false)
    );
    assert!(
        a.toast
            .as_ref()
            .is_some_and(|(_, note)| note.contains("down"))
    );
    let _ = a.update(Message::Toggle);
    assert_eq!((playing(&a), a.position, a.playing), ("b", 0.0, true));
    let _ = a.audio_event(0, Event::Failed("c".into(), "down".into()));
    let _ = a.update(Message::Next(true));
    assert_eq!((playing(&a), a.playing), ("d", true));
    send(&mut a, [play(songs("abc")), remove_from_queue(1)]);
    let _ = a.audio_event(0, Event::Failed("b".into(), "down".into()));
    assert_eq!((playing(&a), a.playing), ("c", true));
}

#[tokio::test]
async fn a_hover_opens_no_song_that_the_queue_filter_skips() {
    let mut a = player_app();
    loaded(&mut a, "album:a1", (Album::default(), songs("abc")));
    for (skip, aim, hover, opens) in [
        ("c", None, Some("album:a1#2"), false),
        ("c", None, Some("album:a1#1"), true),
        ("a,b,c", Some("album:a1"), None, false),
        ("a", Some("album:a1"), None, true),
    ] {
        a.cfg.settings.queue_skip = skip.into();
        (a.warm.aim, a.warm.opened) = (aim.map(String::from), None);
        a.hover = hover.map(String::from);
        let _ = a.update(Message::Noop);
        assert_eq!(a.warm.opened.is_some(), opens, "{skip} {hover:?}");
    }
}

#[tokio::test]
async fn song_radio_asks_before_it_loads_and_replaces_the_queue() {
    let similar = json!({"status": "ok", "similarSongs2": {"song": [{"id": "r"}, {"id": "s"}]}});
    let body = json!({ "subsonic-response": similar }).to_string();
    let url = serve(move |_| ("200 OK", body.clone()));
    let mut a = player_app();
    a.session = server_app(url, false).session;
    let _ = a.update(Message::Play(songs("q"), 0, "t".into(), 0.0));
    a.cfg.settings.confirm_queue = true;
    let _ = a.update(radio("q"));
    assert!(matches!(a.modal, Some((_, modal::REPLACE_QUEUE))));
    let _ = a.update(Message::MenuClose);
    let _ = a.update(radio("q"));
    let t = a.update(Message::Confirm);
    drain_all(&mut a, t, |a| queue(a) == "rs").await;
    assert!(a.modal.is_none() && playing(&a) == "r");
}

#[test]
fn select_all_and_enter_on_the_radio_page_play_nothing() {
    let mut a = app_at("radio");
    let stations = [("r1", "One"), ("r2", "Two")].map(|(id, name)| {
        item::<Song>(json!({"id": id, "name": name, "streamUrl": "http://127.0.0.1:9/radio"}))
    });
    put(&mut a, "radio", Vec::from(stations));
    send(&mut a, [key("C+A"), key("Enter")]);
    assert!(a.selection.at.is_none() && a.selection.rows.is_empty() && a.queue.is_empty());
}

#[test]
fn the_window_title_of_a_station_has_no_empty_artist() {
    let mut a = test_app();
    let station = with(song("Radio X"), |v| {
        v.url = "http://radio.example/live".into()
    });
    (a.queue, a.playing) = (vec![station].into(), true);
    assert_eq!(a.title(), "Radio X");
    a.queue = vec![with(song("Hit"), |v| v.artist = "Band".into())].into();
    assert_eq!(a.title(), "Hit \u{2022} Band");
}

#[test]
fn the_radio_page_tells_when_the_server_has_no_stations() {
    let mut a = app_at("radio");
    put(&mut a, "radio", Vec::<Song>::new());
    assert!(
        window_ui(&a)
            .find("The server has no radio stations.")
            .is_ok()
    );
}

#[tokio::test]
async fn the_speaker_at_volume_zero_brings_back_the_last_volume() {
    use crate::theme::icon::{MUTE, VOL2};
    use iced::mouse::{Button::Left, Event::*};
    let _input = INPUT.lock().await;
    let mut a = test_app();
    a.queue = songs("a").into();
    let _ = a.update(Message::Volume(0.6));
    let mut ui = window_ui(&a);
    let speaker = ui.find(VOL2.to_string()).expect("the speaker").bounds();
    let y = speaker.center_y();
    for (x, button) in [
        (72.0, Some(ButtonPressed(Left))),
        (36.0, None),
        (-40.0, None),
    ] {
        let position = iced::Point::new(speaker.x + x, y);
        ui.point_at(position);
        let events = std::iter::once(CursorMoved { position }).chain(button);
        ui.simulate(events.map(iced::Event::Mouse));
    }
    ui.simulate([iced::Event::Mouse(ButtonReleased(Left))]);
    ui.into_messages().for_each(|m| drop(a.update(m)));
    assert_eq!(a.cfg.settings.volume, 0.0);
    let mut ui = window_ui(&a);
    let muted = ui.find(MUTE.to_string()).expect("muted").bounds();
    click_at(&mut ui, muted.center());
    ui.into_messages().for_each(|m| drop(a.update(m)));
    assert_eq!((a.cfg.settings.volume, a.muted), (0.6, false));
}

#[cfg(all(unix, not(target_os = "macos")))]
#[tokio::test]
async fn a_failed_notification_shows_its_error_one_time() {
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent") };
    let mut a = test_app();
    for shown in [true, false, false] {
        a.toast = None;
        let note = a.notify(song("a"));
        drain(&mut a, note, |_| false).await;
        assert_eq!(a.toast.is_some(), shown);
    }
}

#[cfg(target_os = "linux")]
fn media_app(address: &str) -> App {
    let channel = crate::power::tests::channel(address);
    let tx = tokio::sync::mpsc::unbounded_channel().0;
    let controls = media::MediaControls::serve(channel, tx).expect("the media controls start");
    let mut a = test_app();
    a.media = Some(controls);
    a
}

#[cfg(target_os = "linux")]
#[test]
fn the_media_controls_show_no_previous_and_no_artist_for_the_first_station() {
    use crate::power::tests::{bus, channel};
    use dbus::arg::{PropMap, prop_cast};
    use dbus::blocking::{Connection, stdintf::org_freedesktop_dbus::Properties};
    let bus = bus();
    let client = Connection::from(channel(&bus.1));
    let path = "/org/mpris/MediaPlayer2";
    let player = client.with_proxy(
        "org.mpris.MediaPlayer2.navify",
        path,
        Duration::from_secs(5),
    );
    let get = |name| player.get::<bool>("org.mpris.MediaPlayer2.Player", name);
    let mut a = media_app(&bus.1);
    let station = |id| Song {
        url: "http://127.0.0.1:9/radio".into(),
        artist: "".into(),
        ..song(id)
    };
    a.queue = vec![station("a"), station("b")].into();
    drop(a.update_media(false));
    assert!(!get("CanGoPrevious").expect("a value"));
    let metadata: PropMap = player
        .get("org.mpris.MediaPlayer2.Player", "Metadata")
        .expect("a value");
    let artists = prop_cast::<Vec<String>>(&metadata, "xesam:artist");
    assert_eq!(artists, Some(&vec![]));
    a.queue.index = 1;
    drop(a.update_media(false));
    assert!(get("CanGoPrevious").expect("a value"));
}

#[cfg(target_os = "linux")]
#[test]
fn media_control_errors_show_plain_text() {
    use crate::power::tests::bus;
    let note = |a: &App| {
        a.toast
            .as_ref()
            .map(|t| t.1.to_string())
            .unwrap_or_default()
    };
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent") };
    let mut a = test_app();
    drop(a.media_init(0));
    assert!(note(&a).starts_with("Media controls are not available. "));
    assert!(!note(&a).contains("D-Bus error"), "{}", note(&a));
    let bus = bus();
    let mut a = media_app(&bus.1);
    drop(bus);
    let start = Instant::now();
    while a.media.is_some() && start.elapsed() < Duration::from_secs(5) {
        a.playing = !a.playing;
        drop(a.update_media(false));
        std::thread::sleep(Duration::from_millis(10));
    }
    let stopped = "Could not update the media controls. The media controls stopped.";
    assert_eq!(note(&a), stopped);
}

#[cfg(target_os = "linux")]
#[test]
fn a_song_with_a_duration_out_of_range_keeps_the_media_controls() {
    use crate::power::tests::{bus, channel};
    let bus = bus();
    let mut a = media_app(&bus.1);
    let far: Song = crate::api::parse(json!({"id": "a", "duration": 1e20})).expect("a song");
    a.queue = vec![far].into();
    drop(a.update_media(false));
    drop(a.update(Message::Seek(1e20)));
    let client = dbus::blocking::Connection::from(channel(&bus.1));
    let player = client.with_proxy(
        "org.mpris.MediaPlayer2.navify",
        "/org/mpris/MediaPlayer2",
        Duration::from_secs(5),
    );
    let at = dbus::blocking::stdintf::org_freedesktop_dbus::Properties::get::<i64>(
        &player,
        "org.mpris.MediaPlayer2.Player",
        "Position",
    );
    assert_eq!(at.expect("a position"), i64::MAX);
    assert!(a.media.is_some() && a.toast.is_none());
}

#[tokio::test]
async fn a_counted_play_loads_the_open_song_details_again() {
    let url = serve(|head| {
        let song = json!({"id": "a", "title": "A", "playCount": 1});
        let reply = match head.contains("/rest/scrobble") {
            true => json!({"subsonic-response": {"status": "ok"}}),
            false => json!({"subsonic-response": {"status": "ok", "song": song}}),
        };
        ("200 OK", reply.to_string())
    });
    let mut a = server_app(url, false);
    let _ = a.update(Message::Play(songs("a"), 0, "t".into(), 0.0));
    put(&mut a, "song:a", json!({"id": "a", "title": "A"}));
    assert!(a.update(open_modal("a", modal::SONG)).units() == 0);
    a.listening.heard = 60.0;
    let sent = a.listen(false);
    let counted = |a: &App| {
        a.data::<Value>("song:a")
            .is_some_and(|s| s["playCount"] == 1)
    };
    drain_all(&mut a, sent, counted).await;
    assert!(counted(&a));
}

#[tokio::test]
async fn a_pause_while_a_play_loads_opens_the_song_paused() {
    let url = serve(|_| {
        let found = json!([{"id": "x"}, {"id": "y"}]);
        let album = json!({"id": "a1", "name": "A", "song": found});
        let reply = json!({"status": "ok", "album": album, "similarSongs2": {"song": found}});
        subsonic(reply)
    });
    let mut a = player_app();
    a.session = server_app(url, false).session;
    for play in [play_page("album:a1", 0), radio("a")] {
        let _ = a.update(Message::Play(songs("ab"), 0, "t".into(), 0.0));
        let t = a.update(play);
        let _ = a.update(Message::Toggle);
        drain(&mut a, Some(t), |a| queue(a) == "xy").await;
        assert!(playing(&a) == "x" && !a.playing && a.position == 0.0);
        let _ = a.update(Message::Toggle);
        assert!(playing(&a) == "x" && a.playing);
    }
}

#[tokio::test]
async fn the_sleep_timer_menu_marks_the_active_choice() {
    let _input = INPUT.lock().await;
    let size = (1280.0, 800.0);
    for (secs, label) in [(600, "10 minutes"), (0, "End of track")] {
        let mut a = test_app();
        a.cfg.settings.window = size;
        let _ = a.sleep(Some(secs));
        let _ = a.open_menu(MenuKind::Song(songs("a"), None));
        let mut menu = ui(size, a.view(window::Id::unique()));
        let position = menu.find("Sleep timer").expect("a menu item").bounds();
        let position = position.center();
        menu.point_at(position);
        menu.simulate([iced::Event::Mouse(CursorMoved { position })]);
        menu.into_messages().for_each(|m| drop(a.update(m)));
        let mut ui = ui(size, a.view(window::Id::unique()));
        let check = crate::theme::icon::CHECK.to_string();
        let check = ui.find(check).expect("a mark").bounds();
        let choice = ui.find(label).expect("the choice").bounds();
        assert!(
            (check.center_y() - choice.center_y()).abs() < 2.0,
            "{label}"
        );
    }
}

#[tokio::test]
async fn a_hover_opens_the_song_that_a_reload_puts_under_the_pointer() {
    let mut a = player_app();
    loaded(&mut a, "album:a1", (Album::default(), songs("abc")));
    a.hover = Some("album:a1#1".into());
    let _ = a.update(Message::Noop);
    loaded(&mut a, "album:a1", (Album::default(), songs("xabc")));
    let opened = a.warm.opened.as_ref().map(|(row, id)| (&**row, &**id));
    assert_eq!(opened, Some(("album:a1#1", "a")));
}

#[tokio::test]
async fn the_early_open_reads_the_rows_of_a_new_playlist_page() {
    let mut a = player_app();
    put_mix(&mut a, "c");
    put(&mut a, MIX, (playlist("p", "c"), songs("abcd")));
    let _ = a.update(Message::Nav(MIX.into()));
    let _ = a.update(act(|a| a.playlist_sort = 1 | crate::pages::SORT_DOWN));
    a.hover = Some(format!("{MIX}#0"));
    let _ = a.update(act(|a| put(a, MIX, (playlist("p", "d"), songs("ab")))));
    let opened = a.warm.opened.as_ref().map(|(row, id)| (&**row, &**id));
    assert_eq!(opened, Some(("playlist:p#0", "b")));
}

#[tokio::test]
async fn a_play_after_a_held_load_that_the_queue_filter_stopped_plays_at_once() {
    let url = serve(|_| {
        let found = json!([{"id": "x", "title": "x"}, {"id": "y", "title": "y"}]);
        let album = json!({"id": "a1", "name": "A", "song": found});
        let reply = json!({"status": "ok", "album": album});
        subsonic(reply)
    });
    let mut a = player_app();
    a.session = server_app(url, false).session;
    a.cfg.settings.queue_skip = "y".into();
    let _ = a.update(Message::Play(songs("ab"), 0, "t".into(), 0.0));
    let start = |a: &mut App, songs: Vec<Song>, name| {
        a.start(songs.into(), Source::new(name, ""), Some(1), false, 0.0)
    };
    let t = a.load_songs("album:a1".into(), true, false, "Could not play.", start);
    let _ = a.update(Message::Toggle);
    drain(&mut a, t, |a| {
        a.toast.as_ref().is_some_and(|t| t.1.contains("filter"))
    })
    .await;
    let _ = a.update(Message::Play(songs("cd"), 0, "t".into(), 0.0));
    assert!(playing(&a) == "c" && a.playing);
}

#[tokio::test]
async fn a_play_after_a_held_load_with_no_songs_plays_at_once() {
    let url = serve(|_| {
        let reply = json!({"status": "ok", "album": {"id": "a1", "name": "A", "song": []}});
        subsonic(reply)
    });
    let mut a = player_app();
    a.session = server_app(url, false).session;
    let _ = a.update(Message::Play(songs("ab"), 0, "t".into(), 0.0));
    let t = a.update(play_page("album:a1", 0));
    let _ = a.update(Message::Toggle);
    drain(&mut a, t, |a| a.toast.is_some()).await;
    assert_eq!(a.toast.as_ref().map(|t| &*t.1), Some("Nothing to play."));
    let _ = a.update(Message::Play(songs("cd"), 0, "t".into(), 0.0));
    assert!(playing(&a) == "c" && a.playing);
}

#[tokio::test]
async fn a_recently_played_row_keeps_its_hover_tag_after_a_reload() {
    let _input = INPUT.lock().await;
    let mut a = test_app();
    (a.panel, a.recent_tab, a.cfg.settings.window) = (panel::QUEUE, true, (1280.0, 800.0));
    let mut tags = Vec::new();
    for _ in 0..2 {
        put(
            &mut a,
            "songs:recent",
            (vec![song("first"), song("second")], 2usize),
        );
        a.hover = None;
        let mut ui = window_ui(&a);
        let position = text_with(&mut ui, "second").1.center();
        ui.point_at(position);
        let moved = iced::Event::Mouse(iced::mouse::Event::CursorMoved { position });
        ui.simulate([moved]);
        ui.into_messages().for_each(|m| drop(a.update(m)));
        tags.push(a.hover.clone().expect("a lit row"));
    }
    assert_eq!(tags[0], tags[1]);
}

#[tokio::test]
async fn a_failed_next_song_does_not_scrobble_or_join_recent() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let url = serve(move |head| {
        log.lock()
            .expect("a log")
            .push(head.lines().next().unwrap_or_default().to_string());
        subsonic(json!({"status": "ok"}))
    });
    let mut a = server_app(url, false);
    a.cfg.settings.scrobble = true;
    let start = a.update(play(songs("ab")));
    drain(&mut a, start, |_| !asked.lock().expect("a log").is_empty()).await;
    asked.lock().expect("a log").clear();
    let failed = a.audio_event(0, Event::Failed("b".into(), "down".into()));
    assert_eq!(
        (playing(&a), a.position, a.playing, a.loaded),
        ("b", 0.0, false, false)
    );
    assert_eq!(ids(&a.recent), "a");
    assert!(
        a.toast
            .as_ref()
            .is_some_and(|(_, note)| note.contains("down"))
    );
    let mut actions = into_stream(failed.expect("a task")).expect("a stream");
    let _ = tokio::time::timeout(Duration::from_millis(200), actions.next()).await;
    assert!(asked.lock().expect("a log").is_empty());
}

#[tokio::test]
async fn a_failed_play_does_not_scrobble() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let url = serve(move |head| {
        let first = head.lines().next().unwrap_or_default().to_string();
        if first.contains("/rest/stream") {
            std::thread::sleep(Duration::from_millis(300));
            return ("500 Internal Server Error", String::new());
        }
        log.lock().expect("a log").push(first);
        subsonic(json!({"status": "ok"}))
    });
    let mut a = player_app();
    a.session = server_app(url, false).session;
    a.cfg.settings.scrobble = true;
    let short = with(song("a"), |v| v.duration = 0.4);
    let started = a.update(play(vec![short]));
    let mut actions = into_stream(started).expect("a stream");
    let deadline = Instant::now() + Duration::from_millis(450);
    while Instant::now() < deadline {
        let left = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, actions.next()).await {
            Ok(Some(Action::Output(m))) => drop(a.update(m)),
            _ => break,
        }
    }
    let _ = a.audio_event(
        plays(&a),
        Event::Error("The server returned HTTP 500.".into()),
    );
    assert!(
        asked.lock().expect("a log").is_empty(),
        "scrobbled: {:?}",
        asked.lock().expect("a log")
    );
    assert!(a.edits.plays.is_empty() && a.recent.is_empty());
}

#[tokio::test]
async fn rapid_next_skips_do_not_scrobble_skipped_tracks() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let url = serve(move |head| {
        let first = head.lines().next().unwrap_or_default().to_string();
        if first.contains("/rest/stream") {
            std::thread::sleep(Duration::from_millis(80));
            return ("500 Internal Server Error", String::new());
        }
        if first.contains("/rest/scrobble") {
            log.lock().expect("a log").push(first);
        }
        subsonic(json!({"status": "ok"}))
    });
    let mut a = player_app();
    a.session = server_app(url, false).session;
    a.cfg.settings.scrobble = true;
    let mut tasks = vec![a.update(play(songs("abcdefghij")))];
    for _ in 0..9 {
        tasks.push(a.update(Message::Next(true)));
    }
    let all = Task::batch(tasks);
    let mut actions = into_stream(all).expect("a stream");
    let deadline = Instant::now() + Duration::from_millis(300);
    while Instant::now() < deadline {
        let left = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, actions.next()).await {
            Ok(Some(Action::Output(m))) => drop(a.update(m)),
            _ => break,
        }
    }
    assert!(asked.lock().expect("a log").is_empty());
    assert!(a.recent.is_empty());
}

#[tokio::test]
async fn non_native_lyrics_falls_back_to_plain_get_lyrics() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let url = serve(move |head| {
        let line = head.lines().next().unwrap_or_default().to_string();
        log.lock().expect("log").push(line.clone());
        if line.contains("getSong?") {
            subsonic(
                json!({"status": "ok", "song": {"id": "s1", "artist": "Muse", "title": "Hysteria"}}),
            )
        } else if line.contains("getLyrics?") {
            assert!(
                line.contains("artist=Muse") && line.contains("title=Hysteria"),
                "{line}"
            );
            subsonic(
                json!({"status": "ok", "lyrics": {"artist": "Muse", "title": "Hysteria", "value": "Line 1\n\nLine 2\r\n"}}),
            )
        } else {
            subsonic(json!({"status": "ok"}))
        }
    });
    let mut a = server_app(url.clone(), false);
    let track = Song {
        id: "s1".into(),
        title: "Hysteria".into(),
        artist: "Muse".into(),
        duration: 180.0,
        ..Default::default()
    };
    a.queue = vec![track].into();
    load(&mut a, "lyrics:s1").await;
    let lyrics = a
        .data::<Vec<crate::api::Lyrics>>("lyrics:s1")
        .expect("lyrics");
    assert_eq!(lyrics.len(), 1);
    assert!(!lyrics[0].synced);
    assert_eq!(
        lyrics[0].lines,
        [
            (None, "Line 1".into()),
            (None, String::new()),
            (None, "Line 2".into())
        ]
    );
    {
        let mut log = asked.lock().expect("log");
        assert_eq!(log.len(), 1, "{log:?}");
        assert!(log[0].contains("getLyrics?"));
        log.clear();
    }
    let direct = a
        .session
        .as_ref()
        .expect("session")
        .lyrics("s1")
        .await
        .expect("direct");
    assert_eq!(direct.len(), 1);
    let log = asked.lock().expect("log");
    assert_eq!(log.len(), 2, "{log:?}");
    assert!(log[0].contains("getSong?") && log[1].contains("getLyrics?"));
}

#[tokio::test]
async fn non_native_artist_play_falls_back_to_album_tracks_when_top_songs_empty() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let url = serve(move |head| {
        let line = head.lines().next().unwrap_or_default().to_string();
        log.lock().expect("log").push(line.clone());
        if line.contains("getTopSongs?") {
            subsonic(json!({"status": "ok", "topSongs": {}}))
        } else if line.contains("getArtist?") {
            subsonic(json!({
                "status": "ok",
                "artist": {
                    "id": "ar1",
                    "name": "Miles",
                    "album": [
                        {"id": "al1", "name": "Old", "year": 1959},
                        {"id": "al2", "name": "New", "year": 1970}
                    ]
                }
            }))
        } else if line.contains("getAlbum?") && line.contains("id=al2") {
            subsonic(
                json!({"status": "ok", "album": {"id": "al2", "name": "New", "song": [{"id": "s2", "title": "Two"}]}}),
            )
        } else if line.contains("getAlbum?") && line.contains("id=al1") {
            subsonic(
                json!({"status": "ok", "album": {"id": "al1", "name": "Old", "song": [{"id": "s1", "title": "One"}]}}),
            )
        } else {
            subsonic(json!({"status": "ok"}))
        }
    });
    let mut a = server_app(url.clone(), false);
    let t = a.load_songs(
        "artist:ar1".into(),
        true,
        false,
        "fail",
        |a, songs, name| {
            a.queue = songs.into();
            a.source.name = name;
            None
        },
    );
    drain_all(&mut a, t, |a| !a.queue.is_empty()).await;
    assert_eq!(ids(a.queue.iter()), "s2s1");
    assert_eq!(a.source.name, "Miles");
    assert!(a.toast.is_none());
    assert_eq!(
        asked
            .lock()
            .expect("log")
            .iter()
            .filter(|l| l.contains("getArtist?"))
            .count(),
        1
    );

    asked.lock().expect("log").clear();
    let mut b = server_app(url, false);
    let ar: Artist = item(json!({"id": "ar1", "name": "Miles"}));
    let al: Vec<Album> = item(json!([{"id": "al2", "name": "New", "year": 1970}]));
    put(&mut b, "artist:ar1", (ar, al));
    let t = b.load_songs("artist:ar1".into(), true, false, "fail", |a, songs, _| {
        a.queue = songs.into();
        None
    });
    drain_all(&mut b, t, |a| !a.queue.is_empty()).await;
    assert_eq!(ids(b.queue.iter()), "s2");
    assert_eq!(
        asked
            .lock()
            .expect("log")
            .iter()
            .filter(|l| l.contains("getArtist?"))
            .count(),
        0
    );
}
