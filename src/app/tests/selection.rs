use super::*;

#[test]
fn a_like_on_liked_songs_clears_the_selection() {
    let mut a = test_app();
    loaded(&mut a, "songs", (songs("abc"), 3usize));
    let liked = with(song("a"), |v| v.starred = true);
    loaded(&mut a, "lib", lib(vec![], vec![liked]));
    let _ = a.update(Message::Nav("liked".into()));
    a.selection.pick("liked".into(), 0, Modifiers::empty());
    send(&mut a, [star(SONG, &["b"], true)]);
    assert_eq!(rows(&a, "liked"), "ba");
    assert!(a.selection.at.is_none() && a.selection.rows.is_empty());
}

#[test]
fn select_all_on_an_artist_page_picks_only_the_shown_songs() {
    let mut a = test_app();
    let artist = Artist {
        id: "x".into(),
        name: "X".into(),
        ..Default::default()
    };
    loaded(&mut a, "artist:x", (artist, Vec::<Album>::new()));
    loaded(&mut a, "top:x", songs("abcdefghijkl"));
    send(&mut a, [Message::Nav("artist:x".into()), key("C+A")]);
    assert_eq!(a.selection.rows.len(), 5);
    a.artist.popular_all = true;
    send(&mut a, [key("C+A")]);
    assert_eq!(a.selection.rows.len(), 10);
}

#[tokio::test]
async fn show_less_keeps_no_hidden_popular_song_in_the_selection() {
    let _input = INPUT.lock().await;
    let mut a = test_app();
    a.cfg.settings.window = (1280.0, 2000.0);
    let artist = Artist {
        id: "x".into(),
        name: "X".into(),
        ..Default::default()
    };
    loaded(&mut a, "artist:x", (artist, Vec::<Album>::new()));
    loaded(&mut a, "top:x", songs("abcdefghijkl"));
    let _ = a.update(Message::Nav("artist:x".into()));
    a.artist.popular_all = true;
    send(&mut a, [key("C+A")]);
    let mut ui = window_ui(&a);
    let (_, less) = text_with(&mut ui, "Show less");
    ui.point_at(less.center());
    let moved = iced::mouse::Event::CursorMoved {
        position: less.center(),
    };
    let moved = std::iter::once(iced::Event::Mouse(moved));
    ui.simulate(moved.chain(iced_test::simulator::click()));
    ui.into_messages().for_each(|m| drop(a.update(m)));
    assert!(!a.artist.popular_all);
    let _ = a.update(row_menu("artist:x", 0));
    let Some(MenuKind::Song(picked, _)) = a.menu.map(|menu| menu.kind) else {
        panic!("no song menu");
    };
    assert_eq!(ids(&picked), "a");
}

#[tokio::test]
async fn enter_plays_nothing_after_a_control_click_clears_the_selection() {
    let mut a = player_app();
    let _ = a.update(Message::Nav("album:x".into()));
    put(&mut a, "album:x", (Album::default(), songs("abc")));
    let click = |mods| act(move |a| a.selection.pick("album:x".into(), 1, mods));
    send(
        &mut a,
        [click(Modifiers::empty()), click(Modifiers::COMMAND)],
    );
    assert!(a.selection.rows.is_empty());
    send(&mut a, [key("Enter")]);
    assert!(a.queue.is_empty());
}

#[tokio::test]
async fn enter_plays_a_selected_row_after_a_control_click_removes_one() {
    let mut a = player_app();
    let _ = a.update(Message::Nav("album:x".into()));
    put(&mut a, "album:x", (Album::default(), songs("abcde")));
    let click = |n, mods| act(move |a| a.selection.pick("album:x".into(), n, mods));
    let ctrl = Modifiers::COMMAND;
    send(
        &mut a,
        [
            click(1, Modifiers::empty()),
            click(4, ctrl),
            click(3, ctrl),
            click(3, ctrl),
        ],
    );
    assert_eq!(a.selection.at.as_ref().map(|s| s.1), Some(4));
    send(&mut a, [click(1, Modifiers::SHIFT)]);
    assert!(a.selection.rows.iter().eq(&[1, 2, 3, 4]));
    send(&mut a, [click(4, ctrl), key("Enter")]);
    assert_eq!(playing(&a), "d");
}

#[test]
fn the_arrow_keys_keep_the_selected_song_of_a_release_in_view() {
    let mut a = test_app();
    a.cfg.settings.window = (1280.0, 800.0);
    let route = "discography:ar";
    let _ = a.update(Message::Nav(route.into()));
    let album: Album = item(json!({"id": "al", "name": "Long", "songCount": 40}));
    put(
        &mut a,
        "artist:ar",
        (item::<Artist>(json!({"id": "ar"})), vec![album.clone()]),
    );
    let tracks: Vec<Song> = (0..40).map(|n| song(&format!("s{n}"))).collect();
    put(&mut a, "album:al", (album, tracks));
    let _ = a.update(act(|a| {
        a.selection.pick("album:al".into(), 0, Modifiers::empty())
    }));
    let down = || arrow(false, Modifiers::empty());
    send(&mut a, [(); 30].map(|()| down()));
    let (offset, height) = a.scroll();
    assert!(offset > 0.0 && offset == a.at.get(), "{offset}");
    let first = a.scroll();
    send(&mut a, [down()]);
    let step = a.scroll().0 - first.0;
    assert!(step > 0.0 && step <= a.row_h(), "{step}");
    let up = || arrow(true, Modifiers::empty());
    let top = crate::pages::release_top(&a, "album:al").expect("the release");
    for _ in 0..31 {
        send(&mut a, [up()]);
        let row = a.selection.at.as_ref().expect("a selection").1;
        let below_bar = top + row as f32 * a.row_h() - a.scroll().0;
        assert!(
            below_bar >= 120.0 || a.scroll().0 == 0.0,
            "{row} {below_bar}"
        );
    }
    assert!(a.scroll().0 < offset - height / 2.0, "{:?}", a.scroll());
}

#[test]
fn fewer_copies_move_the_selection_and_its_menu_to_the_last_copy() {
    let mut a = mix_app("", "abaca");
    a.selection.pick(MIX.into(), 2, Modifiers::empty());
    a.selection.pick(MIX.into(), 4, Modifiers::SHIFT);
    let _ = a.update(row_menu(MIX, 4));
    loaded(&mut a, MIX, (playlist("p", ""), songs("caba")));
    assert_eq!(a.selection.rows, [0, 3].into());
    assert_eq!(a.selection.at, Some((MIX.into(), 3)));
    assert_eq!(a.menu.as_ref().expect("song menu").row, "playlist:p#3");
}

#[test]
fn a_library_reload_keeps_the_liked_selection_on_the_same_songs() {
    let mut a = test_app();
    loaded(&mut a, "lib", lib(vec![], songs("abc")));
    let _ = a.update(Message::Nav("liked".into()));
    let _ = a.update(act(|a| {
        a.selection.pick("liked".into(), 1, Modifiers::empty())
    }));
    loaded(&mut a, "lib", lib(vec![], songs("dabc")));
    assert_eq!(a.selection.at, Some(("liked".into(), 2)));
    assert_eq!(a.selection.rows, [2].into());
    let _ = a.update(Message::Key("Enter".into(), false));
    assert_eq!(playing(&a), "b");
}

#[test]
fn a_new_selection_after_a_reload_keeps_the_clicked_row() {
    let mut a = test_app();
    loaded(&mut a, "lib", lib(vec![], songs("abc")));
    let _ = a.update(Message::Nav("liked".into()));
    let _ = a.update(act(|a| {
        a.selection.pick("liked".into(), 1, Modifiers::empty())
    }));
    let _ = a.update(Message::MenuClose);
    loaded(&mut a, "lib", lib(vec![], songs("dabc")));
    let _ = a.update(act(|a| {
        a.selection.pick("liked".into(), 0, Modifiers::empty())
    }));
    assert_eq!(a.selection.at, Some(("liked".into(), 0)));
}

#[test]
fn a_playlist_reload_keeps_the_selection_on_the_same_songs() {
    let mut a = test_app();
    put_mix(&mut a, "c");
    loaded(&mut a, MIX, (playlist("p", "c"), songs("abcd")));
    let _ = a.update(Message::Nav(MIX.into()));
    let _ = a.update(act(|a| a.selection.pick(MIX.into(), 1, Modifiers::empty())));
    let _ = a.update(act(|a| a.selection.pick(MIX.into(), 2, Modifiers::SHIFT)));
    loaded(&mut a, MIX, (playlist("p", "d"), songs("xbcd")));
    assert_eq!(a.selection.at, Some((MIX.into(), 2)));
    assert_eq!(a.selection.rows, [1, 2].into());
    loaded(&mut a, MIX, (playlist("p", "e"), songs("cxb")));
    assert_eq!(a.selection.at, Some((MIX.into(), 0)));
    assert_eq!(a.selection.rows, [0, 2].into());
}

#[test]
fn enter_plays_no_hidden_release_row_in_the_discography_grid() {
    let mut a = app_at("discography:ar");
    let album: Album = item(json!({"id": "al", "name": "A", "songCount": 2}));
    let artist = (item::<Artist>(json!({"id": "ar"})), vec![album.clone()]);
    put(&mut a, "artist:ar", artist);
    put(&mut a, "album:al", (album, songs("ab")));
    let _ = a.update(act(|a| {
        a.selection.pick("album:al".into(), 1, Modifiers::empty())
    }));
    send(&mut a, [set(|s, on| s.disc_grid = on, true), key("Enter")]);
    assert!(a.selection.at.is_none() && a.selection.rows.is_empty() && a.queue.is_empty());
}

#[test]
fn a_reload_without_the_chosen_release_kind_shows_the_popular_releases() {
    let mut a = app_at("artist:ar");
    let artist = || item::<Artist>(json!({"id": "ar", "name": "Ar"}));
    let one: Album = item(json!({"id": "al", "name": "Long Play"}));
    let two: Album = item(json!({"id": "si", "name": "Short", "releaseTypes": ["Single"]}));
    put(&mut a, "artist:ar", (artist(), vec![one.clone(), two]));
    a.artist.chip = 2;
    loaded(&mut a, "artist:ar", (artist(), vec![one]));
    let mut ui = window_ui(&a);
    assert!(ui.find("Long Play").is_ok());
}

#[test]
fn a_discography_group_that_is_gone_shows_all_releases() {
    let mut a = test_app();
    let artist = || item::<Artist>(json!({"id": "ar", "name": "N"}));
    let one: Album = item(json!({"id": "al", "name": "Long Play"}));
    let two: Album = item(json!({"id": "si", "name": "Short", "releaseTypes": ["Single"]}));
    let _ = a.update(Message::Nav("discography:ar:single".into()));
    put(&mut a, "artist:ar", (artist(), vec![one.clone(), two]));
    loaded(&mut a, "artist:ar", (artist(), vec![one]));
    let mut ui = window_ui(&a);
    assert!(ui.find("Long Play").is_ok() && ui.find("All").is_ok());
}

#[test]
fn the_row_of_an_open_song_menu_follows_its_song_after_a_reload() {
    let mut a = mix_app("c", "abcd");
    let _ = a.update(row_menu(MIX, 1));
    loaded(&mut a, MIX, (playlist("p", "d"), songs("xabcd")));
    assert_eq!(
        a.menu.as_ref().expect("the song menu").row,
        format!("{MIX}#2")
    );
    loaded(&mut a, MIX, (playlist("p", "e"), songs("xacd")));
    assert_eq!(a.menu.as_ref().expect("the song menu").row, "");
}

#[test]
fn a_playlist_sort_or_filter_keeps_the_selected_songs() {
    use crate::pages::SORT_DOWN;
    let mut a = mix_app("c", "abcd");
    let _ = a.update(act(|a| a.selection.pick(MIX.into(), 1, Modifiers::empty())));
    let _ = a.update(act(|a| a.selection.pick(MIX.into(), 3, Modifiers::COMMAND)));
    let _ = a.update(act(|a| a.playlist_sort = 1 | SORT_DOWN));
    assert_eq!(rows(&a, MIX), "dcba");
    assert_eq!(
        (a.selection.at.clone(), a.selection.rows.clone()),
        (Some((MIX.into(), 0)), [0, 2].into())
    );
    let _ = a.update(act(|a| a.search.page = Some("b".into())));
    assert_eq!(
        (a.selection.at.clone(), a.selection.rows.clone()),
        (Some((MIX.into(), 0)), [0].into())
    );
}

#[test]
fn the_name_sort_of_the_discography_ignores_accents_and_articles() {
    let mut a = app_at("discography:ar");
    let albums = ["Zed", "The Cat", "\u{c9}clair", "Fig"];
    let albums = albums.map(|name| item::<Album>(json!({"id": name, "name": name})));
    let artist = item::<Artist>(json!({"id": "ar"}));
    put(&mut a, "artist:ar", (artist, albums.to_vec()));
    let _ = a.update(set(|s, on| s.disc_grid = on, true));
    a.artist.by_name = true;
    let mut ui = window_ui(&a);
    let mut place = |name: &str| {
        let bounds = ui.find(name).expect("a card").bounds();
        (bounds.y as i32, bounds.x as i32)
    };
    let places = ["The Cat", "\u{c9}clair", "Fig", "Zed"].map(&mut place);
    assert!(places.is_sorted(), "{places:?}");
}

#[test]
fn shift_selection_in_a_mixed_folder_skips_subdirectories() {
    let mut a = test_app();
    let dir = with(song("d1"), |s| s.is_dir = true);
    let rows = vec![song("a"), dir, song("b")];
    put(&mut a, "folder:mix", (String::from("Mix"), rows));
    let _ = a.update(Message::Nav("folder:mix".into()));
    a.selection.pick("folder:mix".into(), 0, Modifiers::empty());
    send(&mut a, [key("Shift+ArrowDown")]);
    assert_eq!(a.selection.rows, [0, 2].into());
    a.selection.pick("folder:mix".into(), 2, Modifiers::COMMAND);
    assert_eq!(a.selection.at, Some(("folder:mix".into(), 0)));
    send(&mut a, [key("Enter")]);
    assert_eq!(playing(&a), "a");
}

#[test]
fn duplicate_song_selection_survives_sorts_reverses_filters_and_menus() {
    use std::collections::BTreeSet;

    use crate::pages::SORT_DOWN;
    let mut a = mix_app("v1", "abacab");
    for (picked, menu_at) in [
        (vec![0usize], Some(0)),
        (vec![2], Some(2)),
        (vec![4], Some(4)),
        (vec![0, 4], Some(4)),
        (vec![0, 1, 2, 3, 4, 5], Some(2)),
    ] {
        let _ = a.update(act(|a| {
            (a.search.page, a.playlist_sort, a.menu) = (None, 0, None);
            a.selection.clear();
        }));
        for (idx, &row) in picked.iter().enumerate() {
            let mods = either(idx == 0, Modifiers::empty(), Modifiers::COMMAND);
            a.selection.pick(MIX.into(), row, mods);
        }
        if let Some(m) = menu_at {
            let _ = a.update(row_menu(MIX, m));
        }
        let mut expected_rows: BTreeSet<usize> = picked.into_iter().collect();
        let mut expected_at = a.selection.at.as_ref().map(|s| s.1);
        let mut expected_menu = menu_at;
        let mut old_order = range(6);
        for (find, sort) in [
            (None, 1),
            (None, 1 | SORT_DOWN),
            (None, 1),
            (Some("a"), 1 | SORT_DOWN),
            (Some("a"), 1),
            (Some("c"), 1),
            (None, 0),
        ] {
            let _ = a.update(act(move |a| {
                (a.search.page, a.playlist_sort) = (find.map(str::to_string), sort);
            }));
            let new_order = a
                .playlist_rows(MIX)
                .map_or_else(|| range(6), |r| (**r).clone());
            let picked_map: HashMap<u32, usize> = expected_rows
                .iter()
                .filter_map(|&i| Some((*old_order.get(i)?, i)))
                .collect();
            let moved: HashMap<usize, usize> = new_order
                .iter()
                .enumerate()
                .filter_map(|(i, n)| Some((*picked_map.get(n)?, i)))
                .collect();
            expected_menu = expected_menu.and_then(|n| moved.get(&n).copied());
            expected_rows = moved.values().copied().collect();
            expected_at = expected_at
                .and_then(|r| moved.get(&r).copied())
                .or_else(|| expected_rows.first().copied());
            old_order = new_order;
            let actual: BTreeSet<usize> = a.selection.rows.iter().copied().collect();
            assert_eq!(actual, expected_rows, "find={find:?} sort={sort}");
            assert_eq!(
                a.selection.at.as_ref().map(|s| s.1),
                expected_at,
                "find={find:?} sort={sort}"
            );
            let menu_row = a.menu.as_ref().map(|m| m.row.as_str());
            let want_menu = expected_menu.map(|n| format!("{MIX}#{n}"));
            assert_eq!(
                menu_row,
                Some(want_menu.as_deref().unwrap_or("")),
                "find={find:?} sort={sort}"
            );
        }
    }
}

#[test]
fn selection_remapping_preserves_anchor_and_all_rows_on_ten_thousand_songs() {
    use crate::pages::SORT_DOWN;
    let list: Vec<Song> = (0..10_000)
        .map(|i| {
            let mut s = song(&format!("s{}", i % 2_500));
            s.title = format!(
                "{:05}-{}",
                (i * 7919) % 10_000,
                either(i % 10 == 0, "hit", "row")
            )
            .into();
            s.duration = 60.0 + (i % 400) as f32;
            s
        })
        .collect();
    let mut a = test_app();
    put_mix(&mut a, "v1");
    put(&mut a, MIX, (playlist("p", "v1"), list));
    let _ = a.update(Message::Nav(MIX.into()));
    send(&mut a, [key("C+A")]);
    assert_eq!(a.selection.rows.len(), 10_000);
    assert_eq!(a.selection.rows.first(), Some(&0));
    assert_eq!(a.selection.rows.last(), Some(&9_999));
    assert!(a.selection.rows.contains(&0) && a.selection.rows.contains(&9_999));
    assert!(!a.selection.rows.contains(&10_000));
    let _ = a.update(act(|a| a.playlist_sort = 1));
    assert_eq!(a.selection.rows.len(), 10_000);
    let at_asc = a.selection.at.as_ref().expect("selected").1;
    let _ = a.update(act(|a| a.playlist_sort = 1 | SORT_DOWN));
    assert_eq!(a.selection.rows.len(), 10_000);
    assert_eq!(a.selection.at, Some((MIX.into(), 9_999 - at_asc)));
    let _ = a.update(act(|a| a.search.page = Some("hit".into())));
    assert_eq!(a.selection.rows.len(), 1_000);
    assert!(a.selection.rows.iter().copied().eq(0..1_000));
    let _ = a.update(act(|a| a.search.page = Some("missing-query".into())));
    assert!(a.selection.at.is_none() && a.selection.rows.is_empty());

    a.search.page = None;
    let _ = a.update(act(|a| a.playlist_sort = 0));
    a.selection.pick(MIX.into(), 5, Modifiers::empty());
    a.selection.pick(MIX.into(), 10, Modifiers::COMMAND);
    let _ = a.update(act(|a| a.playlist_sort = 1));
    let order = a.playlist_rows(MIX).expect("sorted").clone();
    let moved_anchor = order.iter().position(|&n| n == 10).expect("anchor");
    let target = either(
        moved_anchor + 2 < 10_000,
        moved_anchor + 2,
        moved_anchor - 2,
    );
    a.selection.pick(MIX.into(), target, Modifiers::SHIFT);
    assert_eq!(a.selection.rows.len(), 3);
    assert!(a.selection.rows.contains(&moved_anchor) && a.selection.rows.contains(&target));
}

#[test]
fn control_click_picks_the_lower_neighbor_on_equal_distance() {
    let mut a = mix_app("v1", "abcdef");
    a.selection.pick(MIX.into(), 1, Modifiers::empty());
    a.selection.pick(MIX.into(), 3, Modifiers::COMMAND);
    a.selection.pick(MIX.into(), 5, Modifiers::COMMAND);
    a.selection.pick(MIX.into(), 3, Modifiers::COMMAND);
    assert_eq!(a.selection.at, Some((MIX.into(), 1)));
    assert_eq!(a.selection.rows, [1, 5].into());
}
