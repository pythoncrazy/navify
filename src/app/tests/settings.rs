use super::*;

#[tokio::test]
async fn a_start_uses_the_saved_player_settings() {
    let mut cfg = Config::default();
    let saved = &mut cfg.settings;
    (saved.shuffle, saved.repeat, saved.volume) = (true, 1, 0.3);
    let a = App::new(cfg);
    assert_eq!(
        (
            a.queue.shuffled(),
            a.cfg.settings.repeat,
            a.cfg.settings.volume
        ),
        (true, 1, 0.3)
    );
}

#[test]
fn settings_check_rejects_values_out_of_range() {
    let read = |saved| -> config::Settings { serde_json::from_value(saved).expect("settings") };
    let saved = read(json!({"system_frame": true, "tray": true, "zoom": 1.25}));
    assert!(saved.tray && saved.zoom == 1.25 && saved.window == (1280.0, 800.0));
    assert!(config::Settings::default().check().is_ok());
    for wrong in [json!({"crossfade_secs": 60.0}), json!({"zoom": 3.0})] {
        assert!(read(wrong).check().is_err());
    }
}

#[test]
fn saved_settings_out_of_range_are_sanitized_at_load() {
    let saved = json!({
        "settings": {
            "lib_sort": 3,
            "window": [350.0, 700.0],
            "panels": [250.0, 500.0],
            "volume": 2.5,
            "zoom": 3.0,
            "replaygain": "bad",
            "transcode_max_bitrate": 7,
            "crossfade_secs": -5.0,
        }
    });
    let cfg: Config = serde_json::from_value(saved).expect("sanitized config");
    let s = &cfg.settings;
    assert!(s.check().is_ok());
    assert_eq!(s.lib_sort, 2);
    assert_eq!(s.window, (400.0, 700.0));
    assert_eq!(s.panels, (280.0, 420.0));
    assert_eq!(s.volume, 1.0);
    assert_eq!(s.zoom, 1.5);
    assert_eq!(s.replaygain, "track");
    assert_eq!(s.transcode_max_bitrate, 0);
    assert_eq!(s.crossfade_secs, 0.0);
}

#[test]
fn config_load_backs_up_corrupt_json_and_drops_invalid_server_urls() {
    let dir = config::dir("config").join("load-test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("config dir");
    let file = dir.join("config.json");
    std::fs::write(&file, "{not valid json").expect("write corrupt");
    let loaded = Config::load_from(&file);
    assert!(loaded.servers.is_empty() && loaded.active.is_none());
    assert!(!file.exists() && dir.join("config.json.bak").exists());

    std::fs::write(&file, "{second").expect("write another invalid file");
    let _ = Config::load_from(&file);
    let read = |name| std::fs::read_to_string(dir.join(name)).expect("a backup");
    assert_eq!(read("config.json.bak"), "{not valid json");
    assert_eq!(read("config.json.bak.1"), "{second");

    let mixed = json!({
        "active": "bad",
        "servers": [
            {"id": "bad", "url": ""},
            {"id": "file", "url": "file:///etc/passwd"},
            {"id": "ok", "url": "http://127.0.0.1:4533"}
        ],
        "settings": {"window": [350.0, 700.0], "panels": [250.0, 320.0]}
    });
    std::fs::write(&file, mixed.to_string()).expect("write mixed");
    let loaded = Config::load_from(&file);
    assert_eq!(loaded.servers.len(), 1);
    assert_eq!(loaded.servers[0].id, "ok");
    assert!(loaded.active.is_none());
    assert_eq!(loaded.settings.window, (400.0, 700.0));
    assert_eq!(loaded.settings.panels, (280.0, 320.0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn shift_and_an_arrow_cannot_be_a_shortcut() {
    let mut a = test_app();
    for combo in ["Shift+ArrowDown", "Shift+ArrowUp", "Shift+Enter"] {
        a.recording = Some("next");
        let _ = a.update(Message::Key(combo.into(), false));
        assert!(a.cfg.settings.keys.is_empty(), "{combo}");
    }
    a.recording = Some("next");
    let _ = a.update(Message::Key("Alt+ArrowDown".into(), false));
    assert_eq!(a.binding("next"), "Alt+ArrowDown");
}

#[test]
fn a_shortcut_with_a_sign_works_on_a_cyrillic_layout() {
    use iced::keyboard::key::Code;
    let press = |text: &str, code| {
        let key = Key::Character(text.into());
        let status = iced::event::Status::Ignored;
        match key_event(
            &key,
            Physical::Code(code),
            Modifiers::COMMAND,
            false,
            status,
        ) {
            Some(Message::Key(combo, _)) => combo,
            _ => panic!("no shortcut"),
        }
    };
    assert_eq!(press("\u{431}", Code::Comma), "C+,");
    assert_eq!(press("\u{43a}", Code::KeyK), "C+K");
    assert_eq!(press(";", Code::KeyM), "C+;");
}

#[test]
fn a_settings_paste_changes_only_the_given_settings() {
    let old = config::Settings {
        scrobble: false,
        shuffle: true,
        keys: [("next".into(), "C+J".into())].into(),
        ..Default::default()
    };
    let new =
        crate::pages::parse_settings(r#"{"zoom": 1.25, "repeat": 2}"#, &old).expect("settings");
    assert_eq!(
        (new.zoom, new.scrobble, new.shuffle, new.repeat),
        (1.25, false, true, 0)
    );
    assert_eq!(new.keys, old.keys);
    let swap = r#"{"keys": {"next": "", "toggle": "C+J"}}"#;
    assert!(crate::pages::parse_settings(swap, &old).is_ok());
    let bad = [
        r#"{"transcode_format": "flac"}"#,
        r#"{"transcode_max_bitrate": 7}"#,
        r#"{"keys": {"toggle": "C+K"}}"#,
        r#"{"keys": {"nothing": "C+M"}}"#,
    ];
    assert!(
        bad.iter()
            .all(|text| crate::pages::parse_settings(text, &old).is_err())
    );
}

#[test]
fn a_settings_paste_sets_the_volume_as_the_volume_bar_does() {
    let mut a = test_app();
    (a.cfg.settings.volume, a.loud, a.muted) = (0.0, 0.3, true);
    drop(crate::pages::apply_settings(
        &mut a,
        Some(r#"{"volume": 0.5}"#.into()),
    ));
    assert_eq!((a.cfg.settings.volume, a.loud, a.muted), (0.5, 0.5, false));
}

#[test]
fn a_settings_paste_cannot_give_a_fixed_key_to_a_shortcut() {
    let old = config::Settings::default();
    for combo in "Tab Escape Enter Shift+Delete ArrowLeft Shift+ArrowUp".split(' ') {
        let text = format!(r#"{{"keys": {{"toggle": "{combo}"}}}}"#);
        let pasted = crate::pages::parse_settings(&text, &old);
        assert!(pasted.is_err(), "{combo}");
    }
    let text = r#"{"keys": {"toggle": "Shift+ArrowRight", "seek_fwd": ""}}"#;
    assert!(crate::pages::parse_settings(text, &old).is_ok());
}

#[test]
fn a_saved_shortcut_on_a_fixed_key_is_not_set() {
    let text = r#"{"settings": {"keys": {"next": "Shift+Enter", "prev": "C+J"}}}"#;
    let cfg: Config = serde_json::from_str(text).expect("a config");
    let old = &cfg.settings;
    let keys = [
        ("next".into(), String::new()),
        ("prev".into(), "C+J".into()),
    ];
    assert_eq!(old.keys, keys.into());
    let copy = serde_json::to_string(old).expect("settings are JSON");
    let pasted = crate::pages::parse_settings(&copy, old);
    assert!(pasted.is_ok(), "{pasted:?}");
}

#[tokio::test]
async fn a_shortcut_with_its_default_keys_is_not_saved() {
    let mut a = test_app();
    a.recording = Some("quick");
    let _ = a.update(key("C+K"));
    assert!(a.cfg.settings.keys.is_empty());
    a.recording = Some("next");
    let _ = a.update(key("C+K"));
    a.recording = Some("quick");
    let _ = a.update(key("C+K"));
    assert_eq!(a.cfg.settings.keys, [("next".into(), String::new())].into());
}

#[tokio::test]
async fn the_shortcuts_dialog_shows_the_plus_key() {
    let mut a = test_app();
    a.cfg
        .settings
        .keys
        .insert("search".into(), "C+Shift++".into());
    send(&mut a, [key("C+/")]);
    let mut dialog = ui(window::Settings::default().size, crate::view::view(&a));
    dialog.find("+").expect("a keycap for the plus key");
}

#[tokio::test]
async fn a_key_press_closes_an_open_settings_list() {
    let _input = INPUT.lock().await;
    use iced::keyboard::key::Named::Escape;
    let mut a = app_at("settings");
    a.search.page = Some("zoom".into());
    let size = (1280.0, 800.0);
    a.cfg.settings.window = size;
    for key in [false, true] {
        a.cfg.settings.zoom = 1.0;
        let view = a.view(window::Id::unique());
        let mut ui = ui(size, view);
        click_at(&mut ui, iced::Point::new(1056.0, 221.0));
        if key {
            assert_eq!(ui.tap_key(Escape), iced::event::Status::Captured);
            let captured = iced::event::Status::Captured;
            let code = iced::keyboard::key::Code::Escape;
            let esc = key_event(
                &Key::Named(Escape),
                Physical::Code(code),
                Modifiers::empty(),
                false,
                captured,
            );
            assert!(esc.is_none());
            click_at(&mut ui, iced::Point::new(1056.0, 221.0));
            let q = Key::Character("q".into());
            let mut press = iced_test::simulator::press_key(q.clone(), None);
            if let iced::Event::Keyboard(iced::keyboard::Event::KeyPressed { modifiers, .. }) =
                &mut press
            {
                *modifiers = Modifiers::COMMAND;
            }
            let status = ui.simulate([press])[0];
            let code = iced::keyboard::key::Code::KeyQ;
            let quit = key_event(&q, Physical::Code(code), Modifiers::COMMAND, false, status);
            assert!(matches!(quit, Some(Message::Key(combo, false)) if combo == "C+Q"));
        }
        click_at(&mut ui, iced::Point::new(1056.0, 253.0));
        ui.into_messages().for_each(|m| drop(a.update(m)));
        assert_eq!(a.cfg.settings.zoom, either(key, 1.0, 0.8));
    }
}

#[tokio::test]
async fn the_settings_labels_do_not_overlap_the_controls_in_a_narrow_pane() {
    for (window_w, panel) in [
        (800.0, panel::PLAYING),
        (800.0, 0),
        (1100.0, panel::PLAYING),
    ] {
        let mut a = test_app();
        (a.cfg.settings.window, a.panel) = ((window_w, 600.0), panel);
        let _ = a.update(Message::Nav("settings".into()));
        let mut ui = window_ui(&a);
        for label in ["ReplayGain", "Gain for tracks without ReplayGain"] {
            let at = ui.find(label).expect("a settings label").bounds();
            let words = label.split(' ').map(|word| width(word, 14.0, Normal));
            let lines = (width(label, 14.0, Normal) / at.width).ceil();
            let tall = at.height >= lines * 14.0 * 1.3 - 1.0;
            assert!(
                tall && words.fold(0.0, f32::max) <= at.width,
                "{window_w} {panel} {label} {at:?}"
            );
        }
    }
}

#[test]
fn a_shortcut_closes_the_open_menu() {
    let mut a = test_app();
    loaded(&mut a, "songs", (songs("abc"), 3usize));
    let _ = a.update(Message::Nav("songs".into()));
    for combo in ["C+/", "C+A"] {
        a.modal = None;
        let _ = a.update(row_menu("songs", 1));
        assert!(a.menu.is_some(), "{combo}");
        let _ = a.update(key(combo));
        assert!(a.menu.is_none(), "{combo}");
    }
}

#[test]
fn the_settings_search_shows_the_text_as_typed_when_no_setting_matches() {
    let mut a = app_at("settings");
    a.search.page = Some("Zqx".into());
    window_ui(&a)
        .find("No settings match \"Zqx\"")
        .expect("the text as typed");
}

#[tokio::test]
async fn tab_during_a_shortcut_record_moves_the_focus() {
    let mut a = test_app();
    a.recording = Some("next");
    let moved = a.update(key("Tab"));
    assert!(a.recording.is_none() && a.cfg.settings.keys.is_empty());
    assert!(!is_empty(Some(moved)));
}

#[tokio::test]
async fn a_held_key_does_not_run_the_shortcut_that_it_records() {
    let mut a = test_app();
    (a.cfg.settings.volume, a.recording) = (0.5, Some("vol_up"));
    let press = |repeat| Message::Key("U".into(), repeat);
    send(&mut a, [press(false), press(true), press(true)]);
    assert_eq!((a.binding("vol_up"), a.cfg.settings.volume), ("U", 0.5));
    send(&mut a, [press(false), press(true)]);
    assert!(a.cfg.settings.volume > 0.55, "{}", a.cfg.settings.volume);
}

#[test]
fn the_library_search_key_does_nothing_without_room_for_the_library() {
    let mut a = test_app();
    (a.cfg.settings.lib_collapsed, a.cfg.settings.window) = (true, (700.0, 800.0));
    let _ = a.update(key("C+Alt+F"));
    assert!(a.cfg.settings.lib_collapsed && a.search.library.is_none());
    a.cfg.settings.window = (1280.0, 800.0);
    let _ = a.update(key("C+Alt+F"));
    assert!(!a.cfg.settings.lib_collapsed && a.search.library.is_some());
}

#[test]
fn a_shortcut_for_the_hidden_page_leaves_full_screen() {
    let mut a = test_app();
    a.queue = songs("a").into();
    put(&mut a, "lib", lib(vec![], songs("ab")));
    for (route, combo) in [("settings", "C+F"), ("home", "C+Alt+F"), ("search", "C+L")] {
        a.route = route.into();
        let _ = a.set_full(true);
        let _ = a.update(key(combo));
        assert!(!a.full, "{combo}");
    }
    a.route = "liked".into();
    a.selection.pick("liked".into(), 1, Modifiers::empty());
    let _ = a.set_full(true);
    assert!(a.selection.at.is_none());
    let _ = a.update(key("C+A"));
    assert!(!a.full && a.selection.rows.len() == 2);
}

#[tokio::test]
async fn alt_with_a_list_key_in_a_text_field_does_not_change_the_selected_songs() {
    use iced::keyboard::key::{Code, Named};
    let mut a = playlist_app(().into());
    send(&mut a, [key("C+A")]);
    for named in [Named::Backspace, Named::Delete, Named::Enter] {
        let code = match named {
            Named::Backspace => Code::Backspace,
            Named::Delete => Code::Delete,
            _ => Code::Enter,
        };
        let captured = iced::event::Status::Captured;
        let event = key_event(
            &Key::Named(named),
            Physical::Code(code),
            Modifiers::ALT,
            false,
            captured,
        );
        if let Some(message) = event {
            send(&mut a, [message]);
        }
    }
    assert_eq!(rows(&a, MIX), "abc");
    assert!(a.queue.is_empty());
}

#[test]
fn the_shortcuts_dialog_names_no_key_when_its_shortcut_is_not_set() {
    let mut a = test_app();
    let keys = &mut a.cfg.settings.keys;
    keys.insert("shortcuts".into(), String::new());
    a.modal = Some(("".into(), modal::SHORTCUTS));
    let mut ui = window_ui(&a);
    assert!(ui.find("Keyboard Shortcuts").is_ok());
    assert!(ui.find("to open or close this dialog.").is_err());
}

#[test]
fn the_settings_title_keeps_a_gap_to_the_open_search_field() {
    for zoom in [1.0, 1.25, 1.5] {
        let mut a = small_app(zoom);
        let _ = a.update(Message::Nav("settings".into()));
        a.search.page = Some(String::new());
        let mut ui = window_ui(&a);
        let title = text_with(&mut ui, "Settings").1;
        let field = ui
            .find(iced::widget::Id::new("setfind"))
            .expect("a field")
            .bounds();
        let gap = field.x - title.x - title.width;
        let inside = field.x + field.width <= pane_right(&a);
        assert!(gap >= 16.0 && inside, "{zoom} {title:?} {field:?}");
    }
}

#[test]
fn key_groups_match_keys_and_have_unique_ids_and_defaults() {
    let total: usize = KEY_GROUPS.iter().map(|(_, count)| *count).sum();
    assert_eq!(total, KEYS.len());
    let mut ids = HashSet::new();
    let mut defaults = HashSet::new();
    for action in &KEYS {
        assert!(ids.insert(action.0), "duplicate id {}", action.0);
        assert!(!action.2.is_empty(), "empty default for {}", action.0);
        assert!(!fixed(action.2), "fixed default for {}", action.0);
        assert!(defaults.insert(action.2), "duplicate combo {}", action.2);
    }
}

#[tokio::test]
async fn zoom_mute_and_lyrics_shortcuts_work_and_support_cyrillic() {
    use iced::keyboard::key::Code;
    let mut a = test_app();
    assert_eq!(a.cfg.settings.zoom, 1.0);
    for (combo, want) in [
        ("C+=", 1.1),
        ("C+Shift+=", 1.25),
        ("C+Shift++", 1.5),
        ("C++", 1.5),
    ] {
        let _ = a.update(key(combo));
        assert_eq!(a.cfg.settings.zoom, want, "{combo}");
    }
    for want in [1.25, 1.1, 1.0, 0.9, 0.8, 0.8] {
        let _ = a.update(key("C+-"));
        assert_eq!(a.cfg.settings.zoom, want);
    }
    let _ = a.update(key("C+0"));
    assert_eq!(a.cfg.settings.zoom, 1.0);

    a.cfg.settings.keys.insert("zoom_in".into(), "C+]".into());
    let _ = a.update(key("C+Shift+="));
    assert_eq!(a.cfg.settings.zoom, 1.0);
    let _ = a.update(key("C+]"));
    assert_eq!(a.cfg.settings.zoom, 1.1);
    a.cfg.settings.keys.clear();

    a.cfg
        .settings
        .keys
        .insert("search".into(), "C+Shift++".into());
    let _ = a.update(key("C+Shift++"));
    assert_eq!((a.route.as_str(), a.cfg.settings.zoom), ("search", 1.1));
    a.cfg.settings.keys.clear();

    (a.cfg.settings.volume, a.loud, a.muted) = (0.6, 0.6, false);
    let _ = a.update(key("C+Shift+ArrowDown"));
    assert!(a.muted);
    let _ = a.update(key("C+Shift+ArrowDown"));
    assert!(!a.muted && a.cfg.settings.volume == 0.6);
    (a.cfg.settings.volume, a.loud, a.muted) = (0.0, 0.4, false);
    let _ = a.update(key("C+Shift+ArrowDown"));
    assert!(!a.muted && a.cfg.settings.volume == 0.4);

    let _ = a.update(Message::Nav("home".into()));
    let _ = a.update(key("Alt+Shift+Y"));
    assert_eq!(a.route, "lyrics");
    let _ = a.update(key("Alt+Shift+Y"));
    assert_eq!(a.route, "home");
    a.queue = songs("a").into();
    let _ = a.update(Message::Nav("lyrics".into()));
    let _ = a.set_full(true);
    let _ = a.update(key("Alt+Shift+Y"));
    assert_eq!((a.route.as_str(), a.full), ("lyrics", false));

    let press = |text: &str, code, mods| {
        let key = Key::Character(text.into());
        match key_event(
            &key,
            Physical::Code(code),
            mods,
            false,
            iced::event::Status::Ignored,
        ) {
            Some(Message::Key(combo, _)) => combo,
            _ => panic!("no shortcut"),
        }
    };
    assert_eq!(press("=", Code::Equal, Modifiers::COMMAND), "C+=");
    assert_eq!(
        press(
            "\u{44a}",
            Code::Equal,
            Modifiers::COMMAND | Modifiers::SHIFT
        ),
        "C+Shift+="
    );
    assert_eq!(press("\u{445}", Code::Minus, Modifiers::COMMAND), "C+-");
    assert_eq!(press("0", Code::Digit0, Modifiers::COMMAND), "C+0");
    assert_eq!(
        press("\u{43d}", Code::KeyY, Modifiers::ALT | Modifiers::SHIFT),
        "Alt+Shift+Y"
    );

    let _ = a.update(key("C+/"));
    let mut ui = window_ui(&a);
    for label in [
        "Mute or unmute",
        "Lyrics",
        "Zoom in",
        "Zoom out",
        "Reset zoom",
    ] {
        ui.find(label).expect(label);
    }
}
