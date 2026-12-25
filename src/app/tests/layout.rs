use super::*;

#[test]
fn the_text_width_memo_keeps_at_most_two_generations() {
    let width = |n| width(&format!("song {n}"), 14.0, Normal);
    let first = width(0);
    (1..5000).for_each(|n| _ = width(n));
    assert!(crate::theme::shaped() <= 2048, "{}", crate::theme::shaped());
    assert_eq!(width(0), first);
}

#[test]
fn long_durations_show_hours() {
    use crate::view::{fmt_dur, fmt_long};
    assert_eq!(fmt_dur(3725.0), "1:02:05");
    let long = [36.0, 96.0, 3725.0].map(fmt_long);
    assert_eq!(long, ["36 sec", "1 min 36 sec", "1 hr 2 min"]);
}

#[tokio::test]
async fn a_key_press_ends_the_wheel_glide() {
    let _input = INPUT.lock().await;
    use iced::mouse::{Event::CursorMoved, Event::WheelScrolled, ScrollDelta};
    use iced::{Event, window::Event::RedrawRequested};
    let mut a = test_app();
    let rows = songs("abcdefghijklmnopqrstuvwxyz0123456789");
    loaded(&mut a, "songs", (rows, 36usize));
    let _ = a.update(Message::Nav("songs".into()));
    let size = (1280.0, 800.0);
    a.cfg.settings.window = size;
    let mut ui = ui(size, a.view(window::Id::unique()));
    let position = iced::Point::new(700.0, 500.0);
    ui.point_at(position);
    let delta = ScrollDelta::Lines { x: 0.0, y: -5.0 };
    ui.simulate([CursorMoved { position }, WheelScrolled { delta }].map(Event::Mouse));
    let (first, start) = (a.at.get(), std::time::Instant::now());
    ui.simulate([iced_test::simulator::press_key(
        iced::keyboard::key::Named::Escape,
        None,
    )]);
    let frames = (1..40).map(|n| start + std::time::Duration::from_millis(16 * n));
    ui.simulate(frames.map(|at| Event::Window(RedrawRequested(at))));
    assert!(first > 0.0 && a.at.get() == first, "{first} {}", a.at.get());
}

#[tokio::test]
async fn a_click_with_no_drag_starts_no_drag() {
    let _input = INPUT.lock().await;
    use iced::mouse::{Button::Left, Event::*};
    let mut a = test_app();
    (a.queue, a.panel) = (songs("abcdef").into(), panel::QUEUE);
    let size = (1280.0, 800.0);
    a.cfg.settings.window = size;
    for (x, y) in [(312.0, 400.0), (1060.0, 308.0)] {
        for release in [false, true] {
            let view = a.view(window::Id::unique());
            let mut ui = ui(size, view);
            let position = iced::Point::new(x, y);
            ui.point_at(position);
            let up = release.then_some(ButtonReleased(Left));
            let events = [CursorMoved { position }, ButtonPressed(Left)]
                .into_iter()
                .chain(up);
            ui.simulate(events.map(iced::Event::Mouse));
            ui.into_messages().for_each(|m| drop(a.update(m)));
            let dragged = a.drag.is_some() || a.queue_drag.is_some();
            assert_eq!(dragged, !release, "{x} {release}");
            (a.drag, a.queue_drag) = (None, None);
        }
    }
}

#[test]
fn a_menu_item_for_the_shown_page_closes_the_menu() {
    let mut a = app_at("profile");
    let pages = a.history.routes.len();
    let _ = a.update(crate::view::open_menu(MenuKind::User));
    let _ = a.update(Message::Nav("profile".into()));
    assert!(a.menu.is_none() && a.history.routes.len() == pages);
}

#[tokio::test]
async fn a_submenu_opens_level_with_its_item() {
    let _input = INPUT.lock().await;
    let mut a = test_app();
    let size = (1280.0, 800.0);
    a.cfg.settings.window = size;
    let _ = a.open_menu(MenuKind::Song(songs("a"), None));
    let mut label_y = Vec::new();
    for label in ["Add to playlist", "Rate"] {
        let view = a.view(window::Id::unique());
        let mut ui = ui(size, view);
        let bounds = ui.find(label).expect("a menu item").bounds();
        let position = bounds.center();
        ui.point_at(position);
        ui.simulate([iced::Event::Mouse(CursorMoved { position })]);
        ui.into_messages().for_each(|m| drop(a.update(m)));
        label_y.push((bounds.y, a.menu.as_ref().expect("an open menu").sub_y));
    }
    let [(first, first_sub), (rate, rate_sub)] = label_y[..] else {
        unreachable!()
    };
    assert_eq!((rate_sub - first_sub).round(), (rate - first).round());
}

#[test]
fn a_long_album_artist_keeps_the_album_facts_in_the_header() {
    let mut a = test_app();
    let name = "W".repeat(300);
    let album = json!({"id": "al", "name": "A", "artist": name, "songCount": 2, "duration": 120});
    let _ = a.update(Message::Nav("album:al".into()));
    put(&mut a, "album:al", (item::<Album>(album), songs("ab")));
    let mut ui = window_ui(&a);
    let facts = format!("{}2 songs, 2 min 0 sec", crate::pages::DOT);
    let full = width(&facts, 14.0, Normal);
    let facts = ui.find(facts.as_str()).expect("the album facts").bounds();
    let right = pane_right(&a);
    assert!(
        facts.width >= full.floor() && facts.x + facts.width <= right,
        "{facts:?} {full}"
    );
}

#[test]
fn the_album_header_keeps_the_artist_in_a_narrow_pane() {
    let mut a = small_app(1.5);
    let name = "Long artist name ".repeat(4);
    let album = json!({"id": "al", "name": "A", "artist": name, "songCount": 24, "duration": 5000, "year": 2000});
    let _ = a.update(Message::Nav("album:al".into()));
    put(&mut a, "album:al", (item::<Album>(album), songs("ab")));
    let mut ui = window_ui(&a);
    let (facts, at) = text_with(&mut ui, crate::pages::DOT);
    let (artist, by) = text_with(&mut ui, "Long artist");
    let ink = width(&facts, 14.0, Normal);
    assert!(
        by.y == at.y && by.x < at.x,
        "{artist} {by:?} {facts} {at:?}"
    );
    assert!(at.x + ink <= pane_right(&a), "{facts} {at:?}");
}

#[test]
fn the_right_panel_gives_way_to_the_page_in_a_small_window() {
    for (zoom, shown) in [(1.0, true), (1.1, false), (1.5, false)] {
        let mut a = small_app(zoom);
        a.panel = panel::QUEUE;
        let mut ui = window_ui(&a);
        assert_eq!(ui.find("Recently played").is_ok(), shown, "{zoom}");
        assert!(ui.find("Show Now Playing view").is_err(), "{zoom}");
        assert!(a.pane_w() >= 360.0, "{zoom} {}", a.pane_w());
    }
}

#[test]
fn more_by_names_the_artist_of_the_shown_albums() {
    let mut a = test_app();
    a.cfg.settings.window = (1280.0, 2000.0);
    let ann = json!({"id": "a", "name": "Ann"});
    let album = json!({"id": "al", "name": "Pair", "artist": "Ann • Bo", "artistId": "a",
        "artists": [ann, {"id": "b", "name": "Bo"}], "songCount": 2, "duration": 120});
    let _ = a.update(Message::Nav("album:al".into()));
    put(&mut a, "album:al", (item::<Album>(album), songs("ab")));
    let other = item::<Album>(json!({"id": "o", "name": "Other", "artistId": "a"}));
    put(&mut a, "artist:a", (item::<Artist>(ann), vec![other]));
    let mut ui = window_ui(&a);
    assert_eq!(text_with(&mut ui, "More by").0, "More by Ann");
}

#[test]
fn more_by_stays_on_one_line_for_a_long_artist_name() {
    let mut a = test_app();
    a.cfg.settings.window = (1280.0, 2000.0);
    let ann = json!({"id": "a", "name": "Words of a long artist name ".repeat(8)});
    let album = json!({"id": "al", "name": "Pair", "artistId": "a", "songCount": 2});
    let _ = a.update(Message::Nav("album:al".into()));
    put(&mut a, "album:al", (item::<Album>(album), songs("ab")));
    let other = item::<Album>(json!({"id": "o", "name": "Other", "artistId": "a"}));
    put(&mut a, "artist:a", (item::<Artist>(ann), vec![other]));
    let mut ui = window_ui(&a);
    let (title, at) = text_with(&mut ui, "More by");
    let all = ui.find("See discography").expect("the link").bounds();
    assert!(
        title.ends_with('\u{2026}') && at.height < 24.0 * 1.5,
        "{title} {at:?}"
    );
    assert!(at.x + width(&title, 24.0, Bold) <= all.x);
}

#[test]
fn the_playlist_header_shows_the_owner_line_with_any_description() {
    let words = "Words of a long description ";
    for (window_w, comment, repeat) in [(800.0, "", 0), (1280.0, words, 9), (1280.0, "W", 300)] {
        let mut a = test_app();
        a.cfg.settings.window = (window_w, 800.0);
        let mut list = playlist("p", "c");
        (list.owner, list.song_count, list.duration) = ("Owner".into(), 2, 120.0);
        list.comment = comment.repeat(repeat);
        let _ = a.update(Message::Nav("playlist:p".into()));
        put(&mut a, "playlist:p", (list, songs("ab")));
        let mut ui = window_ui(&a);
        let facts = format!("{}2 songs, 2 min 0 sec", crate::pages::DOT);
        let full = width(&facts, 14.0, Normal);
        let facts = ui.find(facts.as_str()).expect("the facts").bounds();
        let bottom = 64.0 + crate::pages::hero_h(&a);
        let fits = facts.y + facts.height <= bottom && facts.x + facts.width <= pane_right(&a);
        assert!(
            fits && facts.width >= full.floor(),
            "{window_w} {facts:?} {bottom}"
        );
    }
}

#[test]
fn the_view_button_of_a_playlist_stays_in_a_narrow_pane() {
    let mut a = test_app();
    (a.cfg.settings.window, a.panel) = ((800.0, 600.0), panel::QUEUE);
    put_mix(&mut a, "v1");
    let _ = a.update(Message::Nav(MIX.into()));
    put(&mut a, MIX, (playlist("p", "v1"), songs("ab")));
    let mut ui = window_ui(&a);
    let glyph = crate::theme::icon::LIST.to_string();
    let at = ui.find(glyph.as_str()).expect("the view button").bounds();
    assert!(
        at.width >= 16.0 && at.x + at.width <= pane_right(&a),
        "{at:?}"
    );
}

#[test]
fn the_top_bar_keeps_its_buttons_in_a_small_window() {
    use crate::theme::icon::{LEFT, RIGHT, SETTINGS};
    for zoom in [1.0, 1.25, 1.5] {
        let a = small_app(zoom);
        let mut ui = window_ui(&a);
        for glyph in [LEFT, RIGHT, SETTINGS] {
            let at = ui
                .find(glyph.to_string())
                .expect("a top bar button")
                .bounds();
            assert!(at.width >= 32.0, "{zoom} {glyph:?} {at:?}");
        }
        let avatar = ui.find("?").expect("the avatar").bounds().center_x() + 24.0;
        assert!(avatar <= a.view_size().0 - 8.0, "{zoom} {avatar}");
    }
}

#[test]
fn a_long_artist_name_wraps_in_the_now_playing_cards() {
    let mut a = test_app();
    let name = "W".repeat(60);
    let artists = json!([{"id": "ar", "name": name}, {"id": "b", "name": "B"}]);
    let found = json!({"id": "s", "title": "t", "artist": name, "artists": artists});
    (a.queue, a.panel) = (vec![item(found)].into(), panel::PLAYING);
    let mut ui = window_ui(&a);
    let names = texts(&mut ui, |content| content == name);
    let full = width(&name, 16.0, Normal);
    assert_eq!(names.len(), 2);
    for (_, at) in names {
        assert!(
            full > at.width && at.height >= 2.0 * 16.0 * 1.3,
            "{at:?} {full}"
        );
    }
}

#[test]
fn the_credits_offer_no_follow_for_an_artist_with_no_id() {
    let mut a = test_app();
    let found = item(json!({"id": "s", "title": "t", "artist": "Solo"}));
    (a.queue, a.panel) = (vec![found].into(), panel::PLAYING);
    let mut ui = window_ui(&a);
    assert!(ui.find("Credits").is_ok() && ui.find("Follow").is_err());
}

#[test]
fn a_song_of_ten_hours_keeps_its_length_in_the_duration_column() {
    let mut a = test_app();
    let album = json!({"id": "al", "name": "A", "artist": "B", "songCount": 2, "duration": 39600});
    let rows = json!([{"id": "a", "duration": 36000}, {"id": "b", "duration": 3600}]);
    let _ = a.update(Message::Nav("album:al".into()));
    put(
        &mut a,
        "album:al",
        (item::<Album>(album), item::<Vec<Song>>(rows)),
    );
    let mut ui = window_ui(&a);
    for length in ["10:00:00", "1:00:00"] {
        let full = width(length, 14.0, Normal);
        let at = ui.find(length).expect("a song length").bounds();
        assert!(at.width >= full.floor(), "{length} {at:?} {full}");
    }
}

#[test]
fn folder_track_numbers_count_only_the_songs() {
    let mut a = test_app();
    let dir = |id: &str| with(song(id), |v| v.is_dir = true);
    let rows = vec![dir("d1"), dir("d2"), dir("d3"), song("one"), song("two")];
    let _ = a.update(Message::Nav("folder:f".into()));
    put(&mut a, "folder:f", ("F".to_string(), rows));
    let mut ui = window_ui(&a);
    assert!(ui.find("1").is_ok() && ui.find("2").is_ok());
    assert!(ui.find("4").is_err() && ui.find("5").is_err());
    drop(ui);
    let _ = a.update(Message::PlayAt("folder:f".into(), 4));
    assert_eq!(playing(&a), "two");
}

#[test]
fn a_large_track_number_stays_left_of_the_title() {
    let mut a = test_app();
    let album = json!({"id": "al", "name": "A", "artist": "B", "songCount": 2, "duration": 120});
    let rows = json!([{"id": "a", "title": "one", "track": 99999}, {"id": "b", "title": "two", "track": 100000}]);
    let _ = a.update(Message::Nav("album:al".into()));
    put(
        &mut a,
        "album:al",
        (item::<Album>(album), item::<Vec<Song>>(rows)),
    );
    let mut ui = window_ui(&a);
    for (number, title) in [("99999", "one"), ("100000", "two")] {
        let full = width(number, 16.0, Normal);
        let at = ui.find(number).expect("a track number").bounds();
        let title = ui.find(title).expect("a title").bounds();
        assert!(
            at.center_x() + full / 2.0 <= title.x,
            "{number} {at:?} {title:?}"
        );
    }
}

#[test]
fn a_home_shelf_above_the_view_shows_when_the_page_scrolls_up_in_one_step() {
    use crate::pages::SCROLL_STEP;
    let mut a = test_app();
    put(
        &mut a,
        "home",
        [albums(0..8), albums(8..16), vec![], vec![]],
    );
    put(&mut a, "lib", lib(vec![], vec![]));
    let _ = a.update(Message::Nav("home".into()));
    let mut ui = window_ui(&a);
    let page = ui.find(|found: Candidate<'_>| match found {
        Candidate::Scrollable { id, bounds, .. } if id == Some(&crate::view::SCROLL.into()) => {
            Some(bounds)
        }
        _ => None,
    });
    let (page, view) = (page.expect("the page"), a.scroll().1);
    let [first, second] = ["Recently played", "Recently added"]
        .map(|title| ui.find(title).expect("a shelf").bounds().y - page.y);
    let bottom = second - 40.0;
    let step = ((bottom - 1.0) / SCROLL_STEP).floor() * SCROLL_STEP;
    let stored = step + SCROLL_STEP - 1.0;
    assert!(
        first < stored - (bottom - first) - 40.0,
        "{first} {bottom} {stored}"
    );
    drop(ui);
    a.scrolls.insert("home".into(), (stored, view));
    assert!(window_ui(&a).find("Recently played").is_ok(), "{stored}");
}

#[test]
fn a_menu_and_its_submenu_stay_in_a_small_window() {
    let mut a = small_app(1.5);
    let lists = (0..20).map(|n| playlist(&n.to_string(), "c")).collect();
    put(&mut a, "lib", lib(lists, vec![]));
    let found = item(json!({"id": "a", "title": "t", "artistId": "ar", "albumId": "al"}));
    let remove = Some(("Remove from queue", Message::Noop));
    let kind = MenuKind::Song(vec![found], remove);
    for (sub, label) in [(0, "Add to playlist"), (1, "New playlist")] {
        a.menu = Some(Menu {
            x: 300.0,
            y: 200.0,
            kind: kind.clone(),
            sub,
            ..Default::default()
        });
        let mut ui = window_ui(&a);
        let at = ui.find(label).expect("a menu item").bounds().center();
        let mut bottom = 0.0f32;
        let _ = ui.find(|found: Candidate<'_>| {
            if let Candidate::Scrollable {
                visible_bounds: Some(shown),
                ..
            } = found
                && shown.contains(at)
            {
                bottom = bottom.max(shown.y + shown.height);
            }
            None::<()>
        });
        let limit = a.view_size().1 - 8.0;
        assert!(
            bottom > 0.0 && bottom.round() <= limit.round(),
            "{label} {bottom} {limit}"
        );
    }
}

#[test]
fn the_volume_bar_stays_in_a_narrow_window_at_a_large_zoom() {
    use crate::theme::icon::{FULL, VOL2};
    for zoom in [1.0, 1.25, 1.5] {
        let mut a = small_app(zoom);
        (a.queue, a.cfg.settings.volume) = (songs("a").into(), 0.8);
        let mut ui = window_ui(&a);
        let mut at = |glyph: char| ui.find(glyph.to_string()).expect("a button").bounds();
        let (mute, full) = (at(VOL2), at(FULL));
        let bar = full.x - mute.x - 32.0 - 8.0;
        assert!(bar >= 16.0, "{zoom} {mute:?} {full:?}");
        assert!(full.x + 24.0 <= a.view_size().0 - 8.0, "{zoom} {full:?}");
    }
}

#[test]
fn the_radio_title_stays_left_with_no_stations() {
    let mut a = app_at("radio");
    let station: Song = item(json!({"id": "r", "name": "Station", "streamUrl": "http://x"}));
    let lefts = [vec![station], vec![]].map(|stations| {
        put(&mut a, "radio", stations);
        let mut ui = window_ui(&a);
        let pane = 16.0 + a.library_width();
        let titles = texts(&mut ui, |text| text == "Radio stations");
        let title = titles.iter().find(|(_, at)| at.x > pane);
        title.expect("the page title").1.x.round()
    });
    assert_eq!(lefts[0], lefts[1]);
}

#[test]
fn the_album_sort_chips_wrap_in_a_narrow_pane() {
    for (window_w, panel) in [(800.0, 0), (1280.0, panel::PLAYING), (1280.0, 0)] {
        let mut a = test_app();
        (a.cfg.settings.window, a.panel) = ((window_w, 800.0), panel);
        let _ = a.update(Message::Nav("albums".into()));
        put(&mut a, "albums", (vec![], albums(0..3), vec![]) as Trio);
        let mut ui = window_ui(&a);
        let head = 64.0 + crate::pages::grid_y(&a);
        for label in ["Recently added", "Most played", "Random"] {
            let at = ui.find(label).expect("a sort chip").bounds();
            let full = width(label, 14.0, Medium);
            let fits = at.width >= full.floor() && at.x + at.width <= pane_right(&a);
            assert!(
                fits && at.y + at.height <= head,
                "{window_w} {label} {at:?} {head}"
            );
        }
    }
}

#[test]
fn the_disc_menu_opens_at_its_label() {
    let mut a = test_app();
    let artist = item::<Artist>(json!({"id": "ar", "name": "N"}));
    let releases = json!([
        {"id": "a", "name": "A"}, {"id": "s", "name": "S", "releaseTypes": ["single"]},
        {"id": "c", "name": "C", "isCompilation": true}
    ]);
    put(&mut a, "artist:ar", (artist, item::<Vec<Album>>(releases)));
    for (group, label) in [
        ("all", "All"),
        ("single", "Singles and EPs"),
        ("compilation", "Compilations"),
    ] {
        let _ = a.update(Message::Nav(format!("discography:ar:{group}")));
        let at = window_ui(&a).find(label).expect("the group label").bounds();
        let x = crate::pages::disc_x(&a) + 8.0;
        assert!(
            (at.x - x).abs() < 0.01,
            "{label}: label at {}, menu at {x}",
            at.x
        );
    }
}

#[test]
fn the_discography_chips_wrap_in_a_narrow_pane() {
    let mut a = small_app(1.5);
    let _ = a.update(Message::Nav("artist:ar".into()));
    let releases = json!([
        {"id": "a", "name": "A"}, {"id": "s", "name": "S", "releaseTypes": ["single"]},
        {"id": "c", "name": "C", "isCompilation": true}
    ]);
    let artist = item::<Artist>(json!({"id": "ar", "name": "N"}));
    put(&mut a, "artist:ar", (artist, item::<Vec<Album>>(releases)));
    let mut ui = window_ui(&a);
    for label in ["Popular releases", "Singles and EPs", "Compilations"] {
        let at = ui.find(label).expect("a release chip").bounds();
        let full = width(label, 14.0, Medium);
        let fits = at.width >= full.floor() && at.x + at.width <= pane_right(&a);
        assert!(fits, "{label} {at:?}");
    }
}

#[test]
fn all_library_rows_show_in_a_tall_window() {
    let mut a = test_app();
    a.cfg.settings.window = (1280.0, 1600.0);
    let names = (0..14).map(|n| format!("List {n:02}"));
    let lists = names.map(|name| with(playlist(&name, "v1"), |v| v.name = name.as_str().into()));
    put(&mut a, "lib", lib(lists.collect(), vec![]));
    put(&mut a, "home", Home::default());
    let mut ui = window_ui(&a);
    let (_, last) = text_with(&mut ui, "List 13");
    assert!(last.y + last.height < a.view_size().1 - BARS, "{last:?}");
}

#[tokio::test]
async fn the_cover_of_all_albums_in_your_library_opens_the_page() {
    let _input = INPUT.lock().await;
    let mut a = test_app();
    put(&mut a, "lib", lib(vec![], vec![]));
    put(&mut a, "home", Home::default());
    (a.lib_filter, a.hover) = (2, Some("lib:albums".into()));
    let mut ui = window_ui(&a);
    let (_, name) = text_with(&mut ui, "All albums");
    click_at(&mut ui, iced::Point::new(name.x - 36.0, name.center_y()));
    let opens = |m: &Message| matches!(m, Message::Nav(route) if route == "albums");
    let plays = |m: &Message| matches!(m, Message::PlayPage(..));
    let messages: Vec<_> = ui.into_messages().collect();
    assert!(!messages.iter().any(plays), "plays");
    assert!(messages.iter().any(opens), "opens");
}

#[tokio::test]
async fn the_play_button_of_the_paused_list_in_your_library_resumes_it() {
    let _input = INPUT.lock().await;
    let mut a = test_app();
    put_mix(&mut a, "");
    put(&mut a, "home", Home::default());
    (a.queue, a.source.page, a.playing) = (songs("a").into(), "playlist:p".into(), false);
    a.hover = Some("lib:playlist:p".into());
    let mut ui = window_ui(&a);
    let (_, name) = text_with(&mut ui, "Mix");
    click_at(&mut ui, iced::Point::new(name.x - 36.0, name.center_y()));
    let messages: Vec<_> = ui.into_messages().collect();
    assert!(
        !messages.iter().any(|m| matches!(m, Message::PlayPage(..))),
        "restarts"
    );
    assert!(
        messages.iter().any(|m| matches!(m, Message::Toggle)),
        "resumes"
    );
}

#[tokio::test]
async fn a_tall_window_loads_the_pages_that_fill_it_with_no_scroll() {
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = asked.clone();
    let url = serve(move |head| {
        let offset = head
            .split(['?', '&', ' '])
            .find_map(|p| p.strip_prefix("offset="));
        let offset: usize = offset.and_then(|n| n.parse().ok()).expect("an offset");
        log.lock().expect("a log").push(offset);
        let ids = offset..(offset + PAGE).min(250);
        let albums: Vec<_> = ids.map(|n| json!({"id": n.to_string()})).collect();
        let list = json!({"status": "ok", "albumList2": {"album": albums}});
        subsonic(list)
    });
    let all = &[0, 100, 200, 250][..];
    let cases = [
        (800.0, false, &[0][..]),
        (4000.0, false, &[0, 100]),
        (8000.0, false, all),
    ];
    for (height, index, sent) in cases.into_iter().chain([(8000.0, true, &[][..])]) {
        let mut a = server_app(url.clone(), false);
        a.cfg.settings.window = (1280.0, height);
        a.catalog = catalog(albums(0..250), vec![]).filter(|_| index);
        put(&mut a, "lib", lib(vec![], vec![]));
        asked.lock().expect("a log").clear();
        let t = a.update(Message::Nav("albums".into()));
        drain_all(&mut a, t, |_| false).await;
        assert_eq!(*asked.lock().expect("a log"), sent, "{height} {index}");
    }
    for (height, more) in [(800.0, false), (2400.0, true)] {
        let mut a = test_app();
        (a.cfg.settings.window, a.route) = ((1280.0, height), "songs".into());
        let rows = (0..PAGE).map(|n| song(&n.to_string())).collect::<Vec<_>>();
        loaded(&mut a, "songs", (rows, 500_usize));
        assert_eq!(a.pages.pending.contains("songs#100"), more, "{height}");
    }
}

struct Flag(bool);

impl iced::advanced::widget::operation::Focusable for Flag {
    fn is_focused(&self) -> bool {
        self.0
    }
    fn focus(&mut self) {
        self.0 = true;
    }
    fn unfocus(&mut self) {
        self.0 = false;
    }
}

#[tokio::test]
async fn tab_scrolls_the_focused_item_into_view() {
    use iced::advanced::widget::operation::Outcome;

    let mut a = test_app();
    put(
        &mut a,
        "artist:ar",
        (Artist::default(), vec![Album::default()]),
    );
    let _ = a.update(Message::Nav("settings".into()));
    for (modal, list, start) in [
        (None, crate::view::SCROLL, 700.0),
        (
            Some(("ar".into(), modal::ARTIST)),
            crate::view::LAYER_SCROLL,
            300.0,
        ),
    ] {
        (a.modal, a.at) = (modal, start.into());
        let (mut items, mut area) = (Vec::new(), None);
        let _ = window_ui(&a).find(|found: Candidate<'_>| {
            match found {
                Candidate::Focusable { id, bounds, .. } => items.push((id.cloned(), bounds)),
                Candidate::Scrollable {
                    id,
                    bounds,
                    content_bounds,
                    ..
                } if id == Some(&list.into()) => area = Some((bounds, content_bounds)),
                _ => {}
            }
            None::<()>
        });
        let (view, content) = area.expect("a scroll area");
        let (mut at, mut focused) = (Offset(start), vec![false; items.len()]);
        for _ in 0..items.len() {
            let task = a.update(key("Tab"));
            let mut actions = into_stream(task).expect("a focus");
            while let Some(action) = actions.next().await {
                let mut op = match action {
                    Action::Widget(op) => op,
                    Action::Output(moved) => {
                        let _ = a.handle(moved);
                        continue;
                    }
                    _ => continue,
                };
                loop {
                    let shift = iced::Vector::new(0.0, at.0);
                    op.scrollable(Some(&list.into()), view, content, shift, &mut at);
                    for ((id, bounds), on) in items.iter().zip(&mut focused) {
                        let mut flag = Flag(*on);
                        op.focusable(id.as_ref(), *bounds, &mut flag);
                        *on = flag.0;
                    }
                    match op.finish() {
                        Outcome::Chain(next) => op = next,
                        _ => break,
                    }
                }
            }
            assert!(a.modal.is_some() || a.at.get() == at.0);
            let shown = focused.iter().position(|on| *on).expect("a focused item");
            let row = items[shown].1;
            if content.contains(row.center()) {
                let top = row.y - content.y - at.0;
                assert!(
                    top >= 0.0 && top + row.height <= view.height,
                    "{row:?} {view:?}"
                );
            }
        }
    }
}

#[test]
fn each_view_of_the_library_sort_menu_takes_the_keyboard_focus() {
    let mut a = test_app();
    let _ = a.open_menu(MenuKind::LibSort);
    let mut ui = window_ui(&a);
    let layer = iced::widget::Id::from("layer");
    for glyph in crate::pages::LIB_VIEWS.map(String::from) {
        let (mut glyph_at, mut focus) = (None, Vec::new());
        let _ = ui.find(|found: Candidate<'_>| {
            match found {
                Candidate::Text {
                    content, bounds, ..
                } if *content == glyph => glyph_at = Some(bounds.center()),
                Candidate::Focusable { id, bounds, .. } if id == Some(&layer) => focus.push(bounds),
                _ => {}
            }
            None::<()>
        });
        let at = glyph_at.expect("a view button");
        assert!(focus.iter().any(|f| f.contains(at)), "{glyph}");
    }
}

#[test]
fn a_wide_user_menu_stays_under_the_avatar() {
    let mut a = test_app();
    let other = Server {
        id: "y".into(),
        name: "navidrome.music-library.home-server.example.org".into(),
        ..Default::default()
    };
    a.cfg.servers = vec![server(&a), other];
    a.cfg.active = Some("x".into());
    let _ = a.update(crate::view::open_menu(MenuKind::User));
    let mut ui = window_ui(&a);
    let at = ui.find("Log out").expect("a menu item").bounds().center();
    let mut right = 0.0f32;
    let _ = ui.find(|found: Candidate<'_>| {
        if let Candidate::Scrollable { bounds, .. } = found
            && bounds.contains(at)
        {
            right = bounds.x + bounds.width;
        }
        None::<()>
    });
    let (view_width, _) = a.view_size();
    assert!(
        right >= view_width - 16.0 && right <= view_width,
        "{right} {view_width}"
    );
}

#[tokio::test]
async fn the_artist_dialog_shows_that_it_loads() {
    let mut a = test_app();
    let _ = a.update(Message::Modal("ar".into(), modal::ARTIST));
    assert!(matches!(a.modal, Some((_, modal::ARTIST))));
    window_ui(&a)
        .find("Loading the artist details.")
        .expect("a note");
    put(
        &mut a,
        "artist:ar",
        (
            item::<Artist>(json!({"id": "ar", "albumCount": 3})),
            albums(0..3),
        ),
    );
    let mut ui = window_ui(&a);
    assert!(ui.find("Albums").is_ok() && ui.find("Loading the artist details.").is_err());
}

#[tokio::test]
async fn the_arrow_keys_keep_the_focused_menu_item_in_view() {
    use iced::advanced::widget::operation::{Focusable, Outcome, Scrollable};
    use iced::{Rectangle, Vector};
    struct Seen(Vec<(Rectangle, f32)>, Option<Rectangle>);
    impl Operation for Seen {
        fn traverse(&mut self, f: &mut dyn FnMut(&mut dyn Operation)) {
            f(self);
        }
        fn scrollable(
            &mut self,
            _: Option<&Id>,
            _: Rectangle,
            inner: Rectangle,
            at: Vector,
            _: &mut dyn Scrollable,
        ) {
            self.0.push((inner, at.y));
        }
        fn focusable(&mut self, _: Option<&Id>, bounds: Rectangle, state: &mut dyn Focusable) {
            self.1 = self.1.or(state.is_focused().then_some(bounds));
        }
    }
    let _input = INPUT.lock().await;
    let mut a = small_app(1.5);
    let found = item(json!({"id": "a", "title": "t", "artistId": "ar", "albumId": "al"}));
    let remove = Some(("Remove from queue", Message::Noop));
    a.menu = Some(Menu {
        x: 300.0,
        y: 200.0,
        kind: MenuKind::Song(vec![found], remove),
        ..Default::default()
    });
    let mut renderer = renderer().await;
    let (mut cache, size) = (Cache::default(), a.view_size());
    for press in 0..11 {
        let task = a.update(key("ArrowDown"));
        let view = a.view(window::Id::unique());
        let mut ui = UserInterface::build(view, size.into(), cache, &mut renderer);
        let mut actions = into_stream(task).expect("a focus change");
        while let Some(action) = actions.next().await {
            let Action::Widget(op) = action else { continue };
            let mut op = Some(op);
            while let Some(mut now) = op.take() {
                ui.operate(&renderer, now.as_mut());
                op = match now.finish() {
                    Outcome::Chain(next) => Some(next),
                    _ => None,
                };
            }
        }
        let mut seen = Seen(Vec::new(), None);
        ui.operate(&renderer, &mut seen);
        let focused = seen.1.expect("a focused item");
        let around = seen
            .0
            .iter()
            .filter(|(inner, _)| inner.contains(focused.center()));
        let top = focused.y - around.map(|(_, y)| y).sum::<f32>();
        let bottom = top + focused.height;
        assert!(
            top.round() >= 8.0 && bottom.round() <= (size.1 - 8.0).round(),
            "{press} {top} {bottom}"
        );
        cache = ui.into_cache();
    }
}

#[test]
fn the_details_dialogs_show_a_load_error_in_place_of_the_load_note() {
    for (kind, key, what) in [
        (modal::SONG, "song:s", "song"),
        (modal::ARTIST, "artist:s", "artist"),
    ] {
        let mut a = test_app();
        drop(a.update(Message::Modal("s".into(), kind)));
        drop(a.page_loaded(key.into(), 0, Err("The server is down.".into())));
        let mut ui = window_ui(&a);
        let loading = format!("Loading the {what} details.");
        assert!(ui.find(loading.as_str()).is_err(), "{key}");
        assert!(ui.find("The server is down.").is_ok(), "{key}");
    }
}

#[test]
fn the_album_header_shows_no_lone_dot_after_a_long_first_artist() {
    let lone = format!("{}\u{2026}", crate::pages::DOT.trim_end());
    for n in 0..32 {
        let mut a = test_app();
        a.cfg.settings.window = (1280.0 - n as f32, 800.0);
        let first = json!({"id": "a", "name": "a".repeat(62)});
        let second = json!({"id": "b", "name": "Bobby Long"});
        let album = json!({"id": "al", "name": "A", "artists": [first, second],
            "songCount": 2, "duration": 120});
        let _ = a.update(Message::Nav("album:al".into()));
        put(&mut a, "album:al", (item::<Album>(album), songs("ab")));
        let mut ui = window_ui(&a);
        assert!(ui.find(lone.as_str()).is_err(), "{n}");
    }
}

#[test]
fn an_artist_line_shows_no_lone_comma() {
    let artists: Vec<Artist> =
        item(json!([{"id": "a", "name": "Ann"}, {"id": "b", "name": "Bobby"}]));
    let ann = width("Ann", 14.0, Normal);
    for n in 0..24 {
        let line = crate::view::artists_line(&artists, 14.0, ann + n as f32, Color::WHITE);
        let mut ui = ui((400.0, 40.0), line);
        assert!(ui.find(",\u{2026}").is_err(), "{n}");
    }
}

#[tokio::test]
async fn a_click_next_to_a_dialog_closes_it_in_a_small_window() {
    let _input = INPUT.lock().await;
    let kinds = [
        modal::SHORTCUTS,
        modal::SONG,
        modal::ARTIST,
        modal::EDIT,
        modal::QUICK,
    ];
    for (kind, side) in kinds.iter().flat_map(|&kind| [(kind, 0), (kind, 1)]) {
        let mut a = small_app(1.5);
        put_mix(&mut a, "c");
        drop(a.update(Message::Modal("p".into(), kind)));
        let (width, height) = a.view_size();
        let (x, y) = either(side == 0, (8.0, height / 2.0), (width / 2.0, 8.0));
        let position = iced::Point::new(x, y);
        let mut ui = window_ui(&a);
        click_at(&mut ui, position);
        ui.into_messages().for_each(|m| drop(a.update(m)));
        assert!(a.modal.is_none(), "{kind} {position:?}");
    }
}

#[test]
fn a_long_toast_keeps_a_margin_at_the_window_sides() {
    let mut a = test_app();
    a.cfg.settings.window = (800.0, 600.0);
    drop(a.toast(&"Could not play the song. ".repeat(12)));
    let mut ui = window_ui(&a);
    let (_, at) = text_with(&mut ui, "Could not play");
    assert!(
        at.x >= 32.0 && at.x + at.width <= a.view_size().0 - 32.0,
        "{at:?}"
    );
}

#[test]
fn a_collapsed_library_shows_the_items_that_its_hidden_search_text_does_not_match() {
    let mut a = test_app();
    let mut beta = playlist("b", "c");
    beta.name = "Beta".into();
    put(&mut a, "home", [vec![], vec![], vec![], vec![]] as Home);
    put(&mut a, "lib", lib(vec![playlist("a", "c"), beta], vec![]));
    (a.search.library, a.cfg.settings.lib_collapsed) = (Some("mix".into()), true);
    a.hover = Some("lib:playlist:b".into());
    let (play, left) = (crate::theme::icon::PLAY.to_string(), a.library_width());
    let mut ui = window_ui(&a);
    let buttons = texts(&mut ui, |text| text == play);
    assert!(buttons.iter().any(|(_, at)| at.x < left));
}

#[test]
fn a_panel_key_in_a_narrow_window_tells_the_user_why_no_panel_shows() {
    let mut a = small_app(1.1);
    drop(a.update(Message::Panel(panel::QUEUE)));
    assert_eq!(a.side(), 0);
    let toast = a.toast.as_ref().map(|(_, text)| text.as_str());
    assert_eq!(toast, Some("The window is too narrow for this panel."));
    let mut ui = window_ui(&a);
    assert!(ui.find("Show Now Playing view").is_err());
}

#[test]
fn the_song_details_show_the_artist_of_a_plain_subsonic_song() {
    let mut a = test_app();
    put(
        &mut a,
        "song:s",
        json!({"id": "s", "title": "T", "artist": "Ann"}),
    );
    a.modal = Some(("s".into(), modal::SONG));
    let mut ui = window_ui(&a);
    assert!(ui.find("Ann").is_ok());
}

#[test]
fn a_library_search_with_no_match_says_so() {
    let mut a = test_app();
    put(&mut a, "home", [vec![], vec![], vec![], vec![]] as Home);
    put(&mut a, "lib", lib(vec![playlist("a", "c")], vec![]));
    a.search.library = Some("Zed".into());
    let mut ui = window_ui(&a);
    assert!(
        ui.find("No item in Your Library matches \u{201c}Zed\u{201d}.")
            .is_ok()
    );
}

#[test]
fn the_library_search_ignores_accents() {
    let mut a = test_app();
    put(&mut a, "home", [vec![], vec![], vec![], vec![]] as Home);
    let mut beyonce = playlist("a", "c");
    beyonce.name = "Beyonc\u{e9}".into();
    put(&mut a, "lib", lib(vec![beyonce], vec![]));
    a.search.library = Some("beyonce".into());
    let mut ui = window_ui(&a);
    assert!(ui.find("Beyonc\u{e9}").is_ok());
}

#[tokio::test]
async fn a_hovered_card_play_button_does_not_repeat_warm_on_rebuild() {
    use iced::mouse::{Cursor, Event::CursorMoved};
    use iced::window::Event::RedrawRequested;
    use iced::{Event, Point};
    let _input = INPUT.lock().await;
    let mut a = test_app();
    let album = item::<Album>(json!({"id": "a0", "name": "Album 0", "artist": "Art"}));
    put(&mut a, "home", [vec![album], vec![], vec![], vec![]]);
    put(&mut a, "lib", lib(vec![], vec![]));
    let _ = a.update(Message::Nav("home".into()));
    let size = a.view_size();
    let mut renderer = renderer().await;
    let mut cache = Cache::default();
    let card_at = window_ui(&a).find("Art").expect("a card").bounds();
    let button = Point::new(card_at.x + 120.0, card_at.y - 60.0);
    let mut step = |events: &[Event]| {
        let mut ui = UserInterface::build(
            a.view(window::Id::unique()),
            size.into(),
            std::mem::take(&mut cache),
            &mut renderer,
        );
        let mut messages = Vec::new();
        let (_, _) = ui.update(
            events,
            Cursor::Available(button),
            &mut renderer,
            &mut iced::advanced::clipboard::Null,
            &mut messages,
        );
        cache = ui.into_cache();
        messages
    };
    let now = std::time::Instant::now();
    let _ = step(&[
        Event::Mouse(CursorMoved { position: button }),
        Event::Window(RedrawRequested(now)),
        Event::Window(RedrawRequested(now + std::time::Duration::from_millis(400))),
    ]);
    let second = step(&[Event::Window(RedrawRequested(
        now + std::time::Duration::from_millis(500),
    ))]);
    assert!(
        !second.iter().any(|m| matches!(m, Message::Warm(_))),
        "rebuilding the view repeated Message::Warm"
    );
}

#[test]
fn narrow_track_table_with_ratings_and_plays_keeps_positive_title_width() {
    let mut a = small_app(1.0);
    a.panel = panel::QUEUE;
    a.cfg.settings.ratings = true;
    a.cfg.settings.plays = true;
    let rows = vec![with(song("a"), |s| s.title = "Track Alpha".into())];
    loaded(&mut a, "songs", (rows, 1usize));
    let _ = a.update(Message::Nav("songs".into()));
    let mut ui = window_ui(&a);
    assert!(ui.find("Title").is_ok(), "Title column header missing");
    let (shown, at) = text_with(&mut ui, "Track");
    assert!(
        at.width > 0.0 && at.x + at.width <= pane_right(&a),
        "{shown} {at:?}"
    );
}

#[test]
fn ell_fit_respects_max_width_for_combining_and_rtl_text() {
    let samples = [
        "e\u{0301}e\u{0301}e\u{0301}e\u{0301}e\u{0301}e\u{0301}",
        "Tie\u{0302}\u{0301}ng Vie\u{0302}\u{0323}t Nam",
        "\u{0645}\u{0631}\u{062d}\u{0628}\u{0627} \u{0628}\u{0627}\u{0644}\u{0639}\u{0627}\u{0644}\u{0645} \u{0627}\u{0644}\u{0639}\u{0631}\u{0628}\u{064a}",
        "\u{05e9}\u{05dc}\u{05d5}\u{05dd} \u{05e2}\u{05d5}\u{05dc}\u{05dd} \u{05d2}\u{05d3}\u{05d5}\u{05dc}",
        "\u{0928}\u{092e}\u{0938}\u{094d}\u{0924}\u{0947} \u{0926}\u{0941}\u{0928}\u{093f}\u{092f}\u{093e}",
        "a\u{093e}a\u{093e}a\u{093e}a\u{093e}a\u{093e}",
    ];
    let ell_w = width("\u{2026}", 16.0, Medium);
    for text in samples {
        for max in [1.0, ell_w + 1.0, 20.0, 35.0, 50.0, 75.0, 100.0] {
            let mut ui = ui(
                (400.0, 100.0),
                crate::theme::ell_fit(text, max, 16.0, Medium).0,
            );
            let shown: Vec<_> = texts(&mut ui, |_| true);
            if max >= ell_w
                && let Some((s, _)) = shown.first()
            {
                let w = width(s, 16.0, Medium);
                assert!(w <= max + 0.5, "text={text:?} max={max} shown={s:?} w={w}");
            }
        }
    }
}
