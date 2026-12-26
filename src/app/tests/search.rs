use super::*;

#[test]
fn an_exact_title_with_the_is_the_top_result() {
    let titled = |title: &str| with(song(title), |v| v.title = title.into());
    let found = [titled("End of the Road"), titled("The End")];
    let (top, _) = crate::pages::search_hits((&[], &[], &found), "the end");
    assert_eq!(top, Some((SONG, 1)));
}

#[test]
fn quick_search_folds_the_playlist_names() {
    let mut a = test_app();
    let cafe = with(playlist("p", "v1"), |v| v.name = "Café Jazz".into());
    put(&mut a, "lib", lib(vec![cafe], vec![]));
    put(&mut a, "search:cafe", Trio::default());
    a.search.quick = Some("cafe".into());
    let (found, _) = crate::pages::quick(&a);
    assert_eq!(found.first().map(|f| f.name), Some("Café Jazz"));
}

#[test]
fn a_second_open_of_the_search_page_adds_no_history() {
    let mut a = test_app();
    let open = |route: &str| Message::Nav(route.into());
    send(&mut a, [open("home"), open("search")]);
    let history = a.history.routes.clone();
    assert_eq!(&send(&mut a, [open("search")]).history.routes, &history);
}

#[test]
fn quick_search_loads_the_home_data_again_after_a_trim() {
    let mut a = test_app();
    let _ = a.update(key("C+K"));
    assert!(a.search.quick.is_some() && a.pages.is_loading("home"));
}

#[test]
fn search_prefers_exact_names_and_shows_the_top_hit_once() {
    let artist = |name| item::<Vec<Artist>>(json!([{"name": name}]));
    let album = |name| item::<Vec<Album>>(json!([{"name": name}]));
    let on = |title, album| item::<Song>(json!({"title": title, "album": album}));
    let hits =
        |(artists, albums, songs): &Trio, q| crate::pages::search_hits((artists, albums, songs), q);
    let data = (artist("Another"), album("An"), vec![on("An", "")]);
    assert_eq!(hits(&data, "AN"), (Some((1, 0)), vec![(2, 0), (0, 0)]));
    assert_eq!(hits(&data, "a").0, Some((0, 0)));
    assert_eq!(hits(&data, "other").0, Some((2, 0)));
    let data = (artist("Beyoncé"), vec![], vec![on("An", "")]);
    for q in ["beyonce", "Bey"] {
        assert_eq!(hits(&data, q).0, Some((0, 0)));
    }
    let pepper = "Sgt. Pepper's Lonely Hearts Club Band (Super Deluxe Edition)";
    let songs = ["Strawberry Fields Forever", "Beatles Interview"].map(|t| on(t, pepper));
    let data = (artist("The Beatles"), album(pepper), songs.into());
    let (top, rest) = hits(&data, "sgt pepper super deluxe");
    assert_eq!((top, rest[0]), (Some((1, 0)), (2, 0)));
    assert_eq!(hits(&data, "beatles").0, Some((0, 0)));
}

#[test]
fn the_all_tab_of_search_keeps_no_hidden_selection() {
    let mut a = test_app();
    let found: Trio = (vec![], vec![], songs("abcdefghijkl"));
    loaded(&mut a, "search:a", found);
    let _ = a.update(Message::Nav("search:a".into()));
    let _ = a.update(row_menu("search:a", 8));
    assert!(a.menu.is_some());
    send(&mut a, [Message::MenuClose, key("C+A")]);
    let _ = a.update(arrow(false, Modifiers::empty()));
    assert!(a.selection.at.is_none() && a.selection.rows.is_empty());
}

#[tokio::test]
async fn back_to_search_does_not_use_the_offset_of_another_tab() {
    let mut a = app_at("search:x");
    let _ = a.show_tab(1);
    a.at.set(900.0);
    let _ = a.update(task(|a| a.scrolled(900.0, 600.0)));
    let _ = a.update(Message::Nav("settings".into()));
    let _ = a.update(Message::Back);
    assert_eq!((a.search.tab, a.scrolls.get("search:x")), (0, None));
}

#[test]
fn the_top_search_result_cuts_a_long_artist_name() {
    let mut a = app_at("search:x");
    let found: Song = item(json!({"id": "s", "title": "x", "artist": "W".repeat(300)}));
    put(&mut a, "search:x", (vec![], vec![], vec![found]) as Trio);
    let mut ui = window_ui(&a);
    let (line, at) = text_with(&mut ui, &format!("Song{}", crate::pages::DOT));
    let width = width(&line, 14.0, Normal);
    assert!(at.x + width <= pane_right(&a), "{at:?} {width}");
}

#[test]
fn the_kind_tags_of_the_search_results_keep_their_text_in_a_narrow_pane() {
    let mut a = small_app(0.9);
    a.panel = panel::QUEUE;
    put(
        &mut a,
        "lib",
        lib(vec![playlist("p", "v1"), playlist("q", "v1")], vec![]),
    );
    let _ = a.update(Message::Nav("search:mix".into()));
    put(&mut a, "search:mix", (vec![], vec![], songs("ab")) as Trio);
    let mut tags = texts(&mut window_ui(&a), |text| {
        ["Playlist", "Song"].contains(&text)
    });
    tags.retain(|(_, at)| at.height < 16.0);
    assert!(tags.iter().any(|(tag, _)| tag == "Playlist"), "{tags:?}");
    for (tag, at) in tags {
        let ink = width(&tag, 12.0, Bold);
        assert!(at.width >= ink, "{tag} {at:?} {ink}");
    }
}

#[test]
fn a_quick_search_row_keeps_the_name_left_of_the_kind_at_a_large_zoom() {
    let mut a = small_app(1.5);
    let name = "Words of a long album name ".repeat(4);
    let album = item::<Album>(json!({"id": "al", "name": name}));
    put(&mut a, "home", [vec![album], vec![], vec![], vec![]]);
    (a.modal, a.search.quick) = (Some(("".into(), modal::QUICK)), Some(String::new()));
    let mut ui = window_ui(&a);
    let (shown, at) = text_with(&mut ui, "Words");
    let right = at.x + width(&shown, 16.0, Medium);
    let kind = ui.find("Album").expect("the kind tag").bounds();
    assert!(right <= kind.x, "{at:?} {right} {kind:?}");
}

#[test]
fn the_search_chips_wrap_in_a_narrow_pane() {
    let mut a = small_app(1.5);
    server_mut(&mut a).native = true;
    a.cfg.settings.lyrics_search = true;
    let _ = a.update(Message::Nav("search:x".into()));
    let found: Song = item(json!({"id": "s", "title": "x"}));
    put(&mut a, "search:x", (vec![], vec![], vec![found]) as Trio);
    let mut ui = window_ui(&a);
    let head = 64.0 + crate::pages::grid_y(&a);
    for label in ["All", "Playlists", "Lyrics"] {
        let at = ui.find(label).expect("a search chip").bounds();
        let full = width(label, 14.0, Medium);
        let fits = at.width >= full.floor() && at.x + at.width <= pane_right(&a);
        assert!(fits && at.y + at.height <= head, "{label} {at:?} {head}");
    }
}

#[test]
fn non_native_search_hides_the_lyrics_chip() {
    let mut a = small_app(1.5);
    a.cfg.settings.lyrics_search = true;
    let _ = a.update(Message::Nav("search:x".into()));
    let found: Song = item(json!({"id": "s", "title": "x"}));
    put(&mut a, "search:x", (vec![], vec![], vec![found]) as Trio);
    let mut ui = window_ui(&a);
    assert!(ui.find("Playlists").is_ok());
    assert!(ui.find("Lyrics").is_err());
    drop(ui);
    put(&mut a, "search:x", Trio::default());
    let mut ui = window_ui(&a);
    assert!(ui.find("No results found for \u{201c}x\u{201d}").is_ok());
    assert!(ui.find("Lyrics").is_err());
}

#[test]
fn the_search_song_rows_start_at_the_list_top_when_the_chips_wrap() {
    let row_at = |window, lyrics_search| {
        let mut a = test_app();
        server_mut(&mut a).native = true;
        (a.cfg.settings.window, a.cfg.settings.zoom) = (window, 1.5);
        a.cfg.settings.lyrics_search = lyrics_search;
        let _ = a.update(Message::Nav("search:x".into()));
        let found: Vec<Song> = item(json!([{"id": "s", "title": "Found"}]));
        put(&mut a, "search:x", (vec![], vec![], found) as Trio);
        let _ = a.show_tab(1);
        let (_, at) = text_with(&mut window_ui(&a), "Found");
        (at.y - crate::pages::list_y(&a)).round()
    };
    assert_eq!(row_at((800.0, 600.0), true), row_at((1400.0, 800.0), false));
}

#[test]
fn the_search_tabs_without_song_rows_keep_no_hidden_selection() {
    for tab in 2..=LYRICS_TAB {
        let mut a = test_app();
        a.cfg.settings.lyrics_search = true;
        let found: Trio = (vec![], albums(0..2), songs("abc"));
        loaded(&mut a, "search:a", found);
        let _ = a.update(Message::Nav("search:a".into()));
        let _ = a.show_tab(tab);
        send(&mut a, [key("C+A"), key("Enter")]);
        assert!(
            a.selection.at.is_none() && a.selection.rows.is_empty(),
            "{tab}"
        );
        assert!(a.queue.is_empty(), "{tab}");
    }
}

#[tokio::test]
async fn the_quick_search_keeps_the_chosen_row_in_view_in_a_small_window() {
    let mut a = small_app(1.5);
    put(&mut a, "home", [albums(0..12), vec![], vec![], vec![]]);
    let _ = a.update(key("C+K"));
    let list = window_ui(&a).find(|found: Candidate<'_>| match found {
        Candidate::Scrollable {
            id,
            bounds,
            content_bounds,
            ..
        } if id == Some(&"quick list".into()) => Some((bounds, content_bounds)),
        _ => None,
    });
    let (view, content) = list.expect("the quick list");
    let mut at = Offset(0.0);
    let steps = (1..12).map(|row| ("ArrowDown", row));
    for (combo, row) in steps.chain([("ArrowDown", 0), ("ArrowUp", 11)]) {
        let task = a.update(key(combo));
        let mut actions = into_stream(task).expect("a scroll");
        while let Some(action) = actions.next().await {
            if let Action::Widget(mut op) = action {
                let shift = iced::Vector::new(0.0, at.0);
                op.scrollable(Some(&"quick list".into()), view, content, shift, &mut at);
            }
        }
        let top = row as f32 * crate::view::dialog::QUICK_ROW - at.0;
        let bottom = top + crate::view::dialog::QUICK_ROW;
        assert_eq!(crate::pages::quick(&a).1, row);
        assert!(
            top.round() >= 0.0 && bottom.round() <= view.height.round(),
            "{row} {top} {view:?}"
        );
    }
}

#[tokio::test]
async fn a_changed_search_text_shows_the_results_from_the_top() {
    let mut a = test_app();
    for query in ["abc", "abcd"] {
        let found: Trio = (vec![], vec![], songs("abcdefghijkl"));
        put(&mut a, &format!("search:{query}"), found);
    }
    let _ = a.type_search("abc".into(), 0, false);
    a.at.set(900.0);
    let _ = a.update(task(|a| a.scrolled(900.0, 600.0)));
    let _ = a.type_search("abcd".into(), 0, false);
    let _ = a.type_search("abc".into(), 0, false);
    assert_eq!((a.route.as_str(), a.at.get()), ("search:abc", 0.0));
    let _ = a.update(Message::Nav("home".into()));
    let _ = a.type_search("abc".into(), 0, false);
    assert_eq!((a.route.as_str(), a.at.get()), ("search:abc", 0.0));
}

#[test]
fn the_top_search_result_shows_a_short_name_in_a_narrow_pane() {
    let found = |title: &str| item::<Song>(json!({"id": "s", "title": title, "artist": "A"}));
    for (title, cut) in [("Hit", false), (&*"Words of a long name ".repeat(4), true)] {
        let mut a = small_app(1.5);
        let _ = a.update(Message::Nav("search:x".into()));
        let page = (vec![], vec![], vec![found(title)]) as Trio;
        put(&mut a, "search:x", page);
        let mut ui = window_ui(&a);
        let (shown, at) = text_with(&mut ui, &title[..1]);
        assert_eq!(shown.ends_with('\u{2026}'), cut, "{shown}");
        let heart = ui.find(crate::theme::icon::SAVE.to_string());
        let heart = heart.expect("the heart button").bounds();
        let right = at.x + width(&shown, 24.0, Bold);
        assert!(
            right.round() <= heart.x.round(),
            "{shown} {right} {heart:?}"
        );
    }
}

#[test]
fn the_top_search_result_keeps_a_long_artist_name_left_of_the_follow_button() {
    let mut a = test_app();
    (a.cfg.settings.window, a.cfg.settings.zoom) = ((1280.0, 800.0), 1.0);
    let _ = a.update(Message::Nav("search:x".into()));
    let name = "Words of a long name ".repeat(4);
    let artists = item::<Vec<Artist>>(json!([{"id": "ar", "name": name}]));
    put(&mut a, "search:x", (artists, vec![], vec![]) as Trio);
    let mut ui = window_ui(&a);
    let (shown, at) = text_with(&mut ui, "Words");
    let follow = ui.find("Follow").expect("the follow button").bounds();
    let right = at.x + width(&shown, 24.0, Bold);
    assert!(
        right.round() <= follow.x.round(),
        "{shown} {right} {follow:?}"
    );
}

#[test]
fn a_playlist_with_the_search_name_is_the_top_result_of_all() {
    let mut a = test_app();
    let trip = with(playlist("p", "v1"), |v| v.name = "Road Trip".into());
    put(&mut a, "lib", lib(vec![trip], vec![]));
    let _ = a.update(Message::Nav("search:road trip".into()));
    let found: Vec<Song> = item(json!([{"id": "s", "title": "Trip on the road"}]));
    put(&mut a, "search:road trip", (vec![], vec![], found) as Trio);
    let left = 16.0 + a.library_width();
    let lists = texts(&mut window_ui(&a), |text| text == "Road Trip");
    let list = lists.iter().find(|(_, at)| at.x > left);
    let (_, list) = list.expect("the playlist in the results");
    let (_, song) = text_with(&mut window_ui(&a), "Trip on the road");
    assert!(list.y < song.y, "{list:?} {song:?}");
}

#[test]
fn a_followed_artist_row_in_the_search_list_shows_the_full_follow_button() {
    let mut a = app_at("search:x");
    let found: Song = item(json!({"id": "s", "title": "x"}));
    let artist: Artist = item(json!({"id": "ar", "name": "xylo", "starred": true}));
    put(
        &mut a,
        "search:x",
        (vec![artist], vec![], vec![found]) as Trio,
    );
    let full = width("Following", 14.0, Bold);
    for hover in [None, Some("search:x#m0".to_string())] {
        a.hover = hover.clone();
        let mut ui = window_ui(&a);
        let pill = ui.find("Following").expect("the follow button").bounds();
        assert!(pill.width >= full.floor(), "{hover:?} {pill:?} {full}");
    }
}

#[test]
fn the_quick_search_keeps_the_chosen_album_when_the_list_changes() {
    let mut a = test_app();
    let home = |ids: [&str; 3]| {
        let albums = ids.map(|id| json!({"id": id, "name": id}));
        [item::<Vec<Album>>(json!(albums)), vec![], vec![], vec![]]
    };
    put(&mut a, "home", home(["Zero", "One", "Two"]));
    send(&mut a, [key("C+K"), key("ArrowDown")]);
    loaded(&mut a, "home", home(["Two", "Zero", "One"]));
    let (rows, at) = crate::pages::quick(&a);
    assert_eq!(rows[at].name, "One");
}

#[test]
fn genre_covers_match_non_ascii_case_and_skip_empty_covers() {
    let mut a = app_at("search");
    let albums = vec![
        Album {
            id: "a1".into(),
            genre: "Rock".into(),
            cover: "".into(),
            ..Default::default()
        },
        Album {
            id: "a2".into(),
            genre: "Rock".into(),
            cover: "c-rock".into(),
            ..Default::default()
        },
        Album {
            id: "a3".into(),
            genre: "\u{e9}lectro".into(),
            cover: "c-electro".into(),
            ..Default::default()
        },
    ];
    a.catalog = catalog(albums, vec![]);
    let genres = vec![
        crate::api::Genre {
            name: "Rock".into(),
        },
        crate::api::Genre {
            name: "\u{c9}lectro".into(),
        },
    ];
    put(&mut a, "genres", genres);
    assert_eq!(crate::pages::genre_cover(&a, "Rock"), Some("c-rock"));
    assert_eq!(
        crate::pages::genre_cover(&a, "\u{c9}lectro"),
        Some("c-electro")
    );
    draw_view(&a);
    let wanted: Vec<_> = a
        .covers
        .frame
        .borrow()
        .iter()
        .map(|(id, _)| id.clone())
        .collect();
    assert!(
        wanted.iter().any(|id| id == "c-rock") && wanted.iter().any(|id| id == "c-electro"),
        "{wanted:?}"
    );
}

#[test]
fn browse_shows_empty_note_caches_genre_covers_and_clears_rotated_art() {
    let mut a = app_at("search");
    put(&mut a, "genres", Vec::<crate::api::Genre>::new());
    {
        let mut ui = window_ui(&a);
        assert!(ui.find("Browse all").is_ok());
        assert!(ui.find("No genres found.").is_ok());
    }

    let long_name = "ElectronicExperimentalAmbientSynthwave";
    let genres = vec![crate::api::Genre {
        name: long_name.into(),
    }];
    let album1 = Album {
        id: "a1".into(),
        genre: long_name.into(),
        cover: "c-first".into(),
        ..Default::default()
    };
    let album2 = Album {
        id: "a2".into(),
        genre: long_name.into(),
        cover: "c-second".into(),
        ..Default::default()
    };
    a.catalog = catalog(vec![album1], vec![]);
    put(&mut a, "genres", genres);

    let g = a.data::<Vec<crate::api::Genre>>("genres").expect("genres");
    let first = crate::pages::genre_covers(&a, g);
    let second = crate::pages::genre_covers(&a, g);
    assert!(Arc::ptr_eq(&first, &second), "genre cover map should cache");
    assert_eq!(first[0].as_deref(), Some("c-first"));

    a.catalog = catalog(vec![album2], vec![]);
    let g = a.data::<Vec<crate::api::Genre>>("genres").expect("genres");
    let third = crate::pages::genre_covers(&a, g);
    assert!(
        !Arc::ptr_eq(&first, &third),
        "cache must invalidate on catalog change"
    );
    assert_eq!(third[0].as_deref(), Some("c-second"));

    let mut ui = window_ui(&a);
    let (_, label) = text_with(&mut ui, "Electronic");
    let room = (a.main_w() - 24.0).min(1152.0 + 24.0);
    let columns = (room / 280.0).max(2.0) as usize;
    let tile_w = room / columns as f32 - 24.0;
    let tile_x = label.x - 16.0;
    let art_left = tile_x + tile_w * 0.55;
    assert!(
        label.x + label.width <= art_left,
        "genre label {label:?} reaches rotated art at {art_left} (tile_w={tile_w})"
    );
}
