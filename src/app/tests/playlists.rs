use super::*;

#[tokio::test]
async fn a_canceled_edit_releases_the_playlist() {
    let mut a = test_app();
    let edit = |a: &mut App| a.change_rows("p".into(), vec!["s".into()], Vec::new());
    drop(edit(&mut a));
    let t = edit(&mut a);
    drain(&mut a, t, |a| a.edits.playlists.is_empty()).await;
    assert!(a.edits.playlists.is_empty());
    let (_, note) = a.toast.expect("a note");
    assert!(note.contains("earlier playlist change"));
}

#[tokio::test]
async fn a_partly_known_add_keeps_the_server_rows() {
    let mut a = test_app();
    let p = with(playlist("p", "v1"), |v| v.song_count = 2);
    put(&mut a, "lib", lib(vec![p.clone()], vec![]));
    put(&mut a, MIX, (p, songs("xy")));
    a.queue = songs("ac").into();
    let add = ["a", "b", "c"].map(Arc::from).into();
    let _ = a.change_rows("p".into(), add, Vec::new());
    assert_eq!(rows(&a, MIX), "xy");
    let counts = |p: &Playlist| p.song_count;
    assert_eq!(a.data::<PlaylistPage>(MIX).map(|p| counts(&p.0)), Some(5));
    assert_eq!(a.playlist("p").map(counts), Some(5));
    let _ = a.change_rows("p".into(), vec!["a".into()], Vec::new());
    assert_eq!(a.playlist("p").map(counts), Some(6));
}

#[tokio::test]
async fn a_failed_rename_restores_the_queue_name() {
    let mut a = test_app();
    put_mix(&mut a, "v1");
    (a.source.page, a.source.name) = (MIX.into(), "Mix".into());
    let t = a.update(edit_playlist("p", "New", "", false));
    assert_eq!(a.source.name, "New");
    drain(&mut a, t, |a| a.edits.playlists.is_empty()).await;
    assert_eq!(a.playlist("p").map(|p| &*p.name), Some("Mix"));
    assert_eq!(a.source.name, "Mix");
}

#[tokio::test]
async fn a_failed_change_after_a_rename_keeps_the_new_name() {
    let url = serve(|head| {
        let status = either(head.contains("songIdToAdd"), "failed", "ok");
        subsonic(json!({"status": status, "error": {"code": 0}}))
    });
    let mut a = server_app(url, false);
    put_mix(&mut a, "v1");
    (a.source.page, a.source.name) = (MIX.into(), "Mix".into());
    let rename = edit_playlist("p", "New", "", false);
    let first = a.update(rename);
    let add = a.change_rows("p".into(), vec!["s".into()], Vec::new());
    let t = batch![first, add];
    drain(&mut a, t, |a| a.edits.playlists.is_empty()).await;
    assert_eq!(a.playlist("p").map(|p| &*p.name), Some("New"));
    assert_eq!(a.source.name, "New");
}

#[tokio::test]
async fn a_read_from_before_a_playlist_edit_cannot_replace_it() {
    let mut a = test_app();
    let _ = a.request(MIX, 0);
    let _ = a.change_rows("p".into(), vec!["s".into()], Vec::new());
    a.edits.playlists.clear();
    loaded(&mut a, MIX, (Playlist::default(), Vec::<Song>::new()));
    assert!(!a.pages.cache.contains_key(MIX));
    assert!(a.pages.is_loading("playlist:p"));
}

#[tokio::test]
async fn a_remove_from_an_old_playlist_page_checks_the_server_order() {
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = asked.clone();
    let url = serve(move |head| {
        let call = head.split(['/', '?']).nth(2).unwrap_or_default();
        log.lock().expect("a log").push(call.to_string());
        let entry = json!([{"id": "x"}, {"id": "b"}, {"id": "c"}]);
        let list = json!({"status": "ok", "playlist": {"id": "p", "entry": entry}});
        subsonic(list)
    });
    let mut a = server_app(url, false);
    put_mix(&mut a, "v1");
    put(&mut a, MIX, (playlist("p", "v1"), songs("abc")));
    let _ = a.update(Message::Nav(MIX.into()));
    let old = Instant::now().checked_sub(STALE + Duration::from_secs(1));
    a.pages.cache.get_mut(MIX).expect("the playlist").at = old.expect("an old time");
    let t = a.update(task(|a| a.remove_rows(vec![0])));
    drain(&mut a, t, |a| a.edits.playlists.is_empty()).await;
    assert_eq!(*asked.lock().expect("a log"), ["getPlaylist"]);
    assert_eq!(rows(&a, MIX), "abc");
    let (_, note) = a.toast.expect("a note");
    assert!(note.contains("changed on the server"), "{note}");
}

#[tokio::test]
async fn add_to_playlist_adds_all_songs_of_a_filtered_playlist() {
    let mut a = index_app();
    let find = act(|a| (a.search.page, a.playlist_sort) = (Some("a".into()), 17));
    assert_eq!(
        rows(send(&mut a, [Message::Nav(MIX.into()), find]), MIX),
        "bb"
    );
    let dest = playlist("dest", "");
    a.edit::<Lib>("lib", |l| l.playlists.push(dest.clone()));
    put(&mut a, "playlist:dest", (dest, Vec::<Song>::new()));
    let _ = a.update(task(|a| a.add_page((MIX.into(), "dest".into()))));
    assert_eq!(rows(&a, "playlist:dest"), "bab");
}

#[tokio::test]
async fn the_add_panel_shows_the_play_history_and_a_note_for_no_match() {
    let mut a = server_app("http://127.0.0.1:9".into(), true);
    put_mix(&mut a, "");
    put(&mut a, MIX, (playlist("p", ""), songs("abc")));
    let _ = a.nav(MIX.into());
    let _ = a.update(Message::Panel(panel::ADD));
    assert!(a.pages.is_loading("songs:recent"));
    loaded(&mut a, "songs:recent", (songs("xy"), 2usize));
    assert_eq!(ids(crate::pages::add_songs(&a)), "xy");
    let mut ui = window_ui(&a);
    assert!(ui.find("Recently played").is_ok() && ui.find("No songs match your search.").is_err());
    drop(ui);
    a.search.songs = Some("zzz".into());
    put(&mut a, "search:zzz", Trio::default());
    let mut ui = window_ui(&a);
    assert!(ui.find("No songs match your search.").is_ok());
}

#[tokio::test]
async fn smart_playlists_keep_their_songs() {
    for (rules, left) in [(json!({"all": []}), "abc"), (().into(), "")] {
        let mut a = playlist_app(rules);
        let _ = a.update(row_menu(MIX, 0));
        let kind = &a.menu.as_ref().expect("a menu").kind;
        assert_eq!(matches!(kind, MenuKind::Song(_, Some(_))), left.is_empty());
        let remove = [Message::MenuClose, key("C+A"), key("Delete")];
        send(&mut a, remove);
        assert_eq!(rows(&a, MIX), left);
    }
    let mut a = playlist_app(().into());
    let _ = a.update(row_menu(MIX, 1));
    let menu = a.menu.take().expect("a menu").kind;
    a.edit::<PlaylistPage>(MIX, |p| drop(p.1.remove(0)));
    let MenuKind::Song(_, Some((_, remove))) = menu else {
        panic!("no remove item");
    };
    assert_eq!(rows(send(&mut a, [remove]), MIX), "c");
}

#[tokio::test]
async fn failed_playlist_changes_keep_the_library() {
    for m in [
        task(|a| a.delete_playlist("p".into())),
        edit_playlist("p", "New", "", true),
        edit_playlist("p", " ", "", true),
        task(|a| a.remove_rows(vec![0])),
        Message::AddToPlaylist("p".into(), vec!["d".into()]),
    ] {
        let mut a = playlist_app(().into());
        let t = a.update(m);
        drain(&mut a, t, |a| a.edits.writes == 0).await;
        let l = a.data::<Lib>("lib").expect("the library");
        assert!(l.playlists.iter().map(|p| p.name.as_str()).eq(["Mix"]));
        assert_eq!(rows(&a, MIX), "abc");
    }
}

#[tokio::test]
async fn playlist_search_and_sort_keep_the_server_order() {
    let mut a = player_app();
    let _ = a.update(Message::Nav(MIX.into()));
    loaded(&mut a, MIX, (playlist("p", ""), songs("cab")));
    let _ = a.update(Message::AddToPlaylist("p".into(), vec!["a".into()]));
    assert!(matches!(a.modal, Some((_, modal::DUPLICATE))) && a.held_message.is_some());
    let _ = a.update(Message::MenuClose);
    assert!(a.modal.is_none() && a.held_message.is_none());
    let play = |row| play_at(MIX, row);
    assert_eq!(
        queue(send(&mut a, [act(|a| a.playlist_sort = 1), play(0)])),
        "abc"
    );
    a.cfg.settings.play_mode = 3;
    assert_eq!(queue(send(&mut a, [play(2)])), "acbc");
    let find = act(|a| a.search.page = Some("B".into()));
    send(&mut a, [find, key("C+A"), key("Delete")]);
    let (p, left) = a.data::<PlaylistPage>(MIX).expect("playlist");
    assert_eq!(ids(left), "ca");
    assert_eq!((p.song_count, p.duration), (2, 120.0));
    a.search.library = Some("P".into());
    let _ = a.update(Message::MenuClose);
    assert!(a.search.page.is_none() && a.search.library.is_none());
}

#[tokio::test]
async fn playlist_search_and_sort_ignore_accents() {
    let mut a = player_app();
    let _ = a.update(Message::Nav(MIX.into()));
    let mut rows = songs("abc");
    for (song, title) in rows.iter_mut().zip(["Zed", "\u{c9}clair", "Fig"]) {
        song.title = title.into();
    }
    loaded(&mut a, MIX, (playlist("p", ""), rows));
    let shown = |a: &App| ids(a.songs_of(MIX).expect("rows").0.iter());
    let _ = a.update(act(|a| a.playlist_sort = 1));
    assert_eq!(shown(&a), "bca");
    let _ = a.update(act(|a| a.search.page = Some("ecl".into())));
    assert_eq!(shown(&a), "b");
}

#[tokio::test]
async fn a_rename_after_a_failed_change_restores_the_queue_name() {
    let url = serve(|head| {
        let status = either(head.contains("songIdToAdd"), "failed", "ok");
        subsonic(json!({"status": status, "error": {"code": 0}}))
    });
    let mut a = server_app(url, false);
    put_mix(&mut a, "v1");
    (a.source.page, a.source.name) = (MIX.into(), "Mix".into());
    let add = a.change_rows("p".into(), vec!["s".into()], Vec::new());
    let rename = edit_playlist("p", "New", "", false);
    let second = a.update(rename);
    drain(&mut a, batch![add, second], |a| {
        a.edits.playlists.is_empty()
    })
    .await;
    assert_eq!(a.playlist("p").map(|p| &*p.name), Some("Mix"));
    assert_eq!(a.source.name, "Mix");
}

#[tokio::test]
async fn a_paragraph_mark_before_hebrew_in_a_playlist_name_keeps_the_app_running() {
    use iced::advanced::{Clipboard, clipboard::Kind};
    use iced::keyboard::Event::{KeyPressed, ModifiersChanged};
    struct Copied;
    impl Clipboard for Copied {
        fn read(&self, _: Kind) -> Option<String> {
            Some("b\u{2029}\u{5d1}".into())
        }
        fn write(&mut self, _: Kind, _: String) {}
    }
    let _input = INPUT.lock().await;
    let mut a = test_app();
    put_mix(&mut a, "c");
    let _ = a.update(open_modal("p", modal::EDIT));
    a.form.name = "zz".into();
    let field = window_ui(&a)
        .find("zz")
        .expect("the name field")
        .bounds()
        .center();
    let mut renderer = renderer().await;
    let (view, size) = (a.view(window::Id::unique()), a.view_size().into());
    let mut ui = UserInterface::build(view, size, Cache::default(), &mut renderer);
    let mut paste = iced_test::simulator::press_key(Key::Character("v".into()), None);
    if let iced::Event::Keyboard(KeyPressed { modifiers, .. }) = &mut paste {
        *modifiers = Modifiers::COMMAND;
    }
    let ctrl = iced::Event::Keyboard(ModifiersChanged(Modifiers::COMMAND));
    let typed = iced_test::simulator::typewrite("\u{2029}\u{5d0}");
    let moved = iced::Event::Mouse(iced::mouse::Event::CursorMoved { position: field });
    let click = std::iter::once(moved).chain(iced_test::simulator::click());
    let events: Vec<_> = click.chain(typed).chain([ctrl, paste]).collect();
    let mut messages = Vec::new();
    let cursor = iced::mouse::Cursor::Available(field);
    let _ = ui.update(&events, cursor, &mut renderer, &mut Copied, &mut messages);
    drop(ui);
    messages.into_iter().for_each(|m| drop(a.update(m)));
    assert_eq!(a.form.name, "zz \u{5d0}b \u{5d1}");
    window_ui(&a)
        .find(a.form.name.as_str())
        .expect("the new name");
}

#[test]
fn each_button_of_the_playlist_dialog_takes_the_keyboard_focus() {
    let mut a = test_app();
    put_mix(&mut a, "c");
    let _ = a.update(open_modal("p", modal::EDIT));
    let mut ui = window_ui(&a);
    for label in ["Make public", "Save"] {
        let at = ui.find(label).expect("a button").bounds().center();
        let layer = iced::widget::Id::from("layer");
        let focus = ui.find(|found: Candidate<'_>| match found {
            Candidate::Focusable { id, bounds, .. } if id == Some(&layer) => {
                bounds.contains(at).then_some(())
            }
            _ => None,
        });
        assert!(focus.is_ok(), "{label}");
    }
}

#[tokio::test]
async fn a_playlist_delete_waits_for_an_earlier_change() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let events = log.clone();
    let url = serve(move |head| {
        let calls = ["updatePlaylist", "deletePlaylist"];
        if let Some(call) = calls.into_iter().find(|call| head.contains(call)) {
            events.lock().expect("a log").push(format!("{call} start"));
            if call == "updatePlaylist" {
                std::thread::sleep(Duration::from_millis(300));
            }
            events.lock().expect("a log").push(format!("{call} end"));
        }
        subsonic(json!({"status": "ok"}))
    });
    let mut a = server_app(url, false);
    put_mix(&mut a, "c");
    a.history.routes = vec!["home".into()];
    let edit = a.edit_info(("p".into(), "New".into(), String::new(), false));
    let delete = a.delete_playlist("p".into());
    let t = Task::batch([edit, delete].into_iter().flatten());
    drain_all(&mut a, t, |a| a.edits.writes == 0).await;
    let order = [
        "updatePlaylist start",
        "updatePlaylist end",
        "deletePlaylist start",
    ];
    assert_eq!(log.lock().expect("a log")[..3], order);
}

#[tokio::test]
async fn the_duplicate_question_for_more_songs_does_not_use_the_text_for_one_song() {
    use iced::advanced::renderer::{Headless, Style};
    let mut renderer = renderer().await;
    let mut shots = Vec::new();
    for added in ["a", "ab"] {
        let mut a = test_app();
        put(&mut a, MIX, (playlist("p", ""), songs("ab")));
        let ids = added.chars().map(|id| id.to_string().into()).collect();
        let _ = a.update(Message::AddToPlaylist("p".into(), ids));
        assert!(matches!(a.modal, Some((_, modal::DUPLICATE))), "{added}");
        let (view, size) = (a.view(window::Id::unique()), a.view_size());
        let mut ui = UserInterface::build(view, size.into(), Cache::default(), &mut renderer);
        let style = Style {
            text_color: iced::Color::WHITE,
        };
        let cursor = iced::mouse::Cursor::Unavailable;
        ui.draw(&mut renderer, &iced::Theme::Dark, &style, cursor);
        let pixels = iced::Size::new(size.0 as u32, size.1 as u32);
        shots.push(renderer.screenshot(pixels, 1.0, iced::Color::BLACK));
    }
    assert!(shots[0] != shots[1]);
}

#[tokio::test]
async fn a_failed_playlist_delete_undoes_a_failed_earlier_change() {
    let url = serve(|_| {
        let error = json!({"code": 0, "message": "No."});
        subsonic(json!({"status": "failed", "error": error}))
    });
    let mut a = server_app(url, false);
    put_mix(&mut a, "c");
    a.history.routes = vec!["home".into()];
    (a.source.page, a.source.name) = (MIX.into(), "Mix".into());
    let edit = a.edit_info(("p".into(), "New".into(), String::new(), false));
    let delete = a.delete_playlist("p".into());
    let t = Task::batch([edit, delete].into_iter().flatten());
    drain_all(&mut a, t, |a| a.edits.writes == 0).await;
    let lists = &a.data::<Lib>("lib").expect("the library").playlists;
    let names: Vec<_> = lists.iter().map(|p| p.name.as_str()).collect();
    assert_eq!((names, a.source.name.as_str()), (vec!["Mix"], "Mix"));
}

#[test]
fn the_filter_shortcut_draws_the_rows_at_the_top_of_a_scrolled_playlist() {
    let mut a = app_at(MIX);
    put(
        &mut a,
        MIX,
        (playlist("p", ""), songs("abcdefghijklmnopqrstuvwxyz")),
    );
    a.at.set(1200.0);
    let _ = a.update(task(|a| a.scrolled(1200.0, 600.0)));
    let _ = a.update(key("C+F"));
    assert_eq!((a.at.get(), a.scroll()), (0.0, (0.0, 600.0)));
}

#[tokio::test]
async fn add_to_queue_adds_all_songs_of_a_filtered_playlist() {
    let mut a = index_app();
    let find = act(|a| (a.search.page, a.playlist_sort) = (Some("a".into()), 17));
    assert_eq!(
        rows(send(&mut a, [Message::Nav(MIX.into()), find]), MIX),
        "bb"
    );
    let _ = a.update(play_page(MIX, 2));
    assert_eq!(queue(&a), "bab");
}

#[tokio::test]
async fn a_read_from_before_a_playlist_delete_does_not_bring_it_back() {
    let mut a = test_app();
    put_mix(&mut a, "c");
    a.history.routes = vec!["home".into()];
    let _ = a.request(MIX, 0);
    let _ = a.delete_playlist("p".into());
    loaded(&mut a, MIX, (playlist("p", "c"), songs("a")));
    assert!(a.playlist("p").is_none() && !a.pages.cache.contains_key(MIX));
    assert!(
        a.data::<Lists>("lists")
            .is_none_or(|l| !l.contains_key("p"))
    );
}

#[tokio::test]
async fn add_to_playlist_asks_about_a_song_in_a_playlist_that_is_not_loaded() {
    let url = serve(move |_| {
        let list = json!({"status": "ok", "playlist": {"id": "p", "entry": [{"id": "a"}]}});
        subsonic(list)
    });
    let mut a = server_app(url, false);
    let p = with(playlist("p", "c"), |v| v.song_count = 1);
    put(&mut a, "lib", lib(vec![p], vec![]));
    let mut lists = Lists::new();
    lists.insert("p".into(), ("c".into(), vec!["a".into()]));
    put(&mut a, "lists", lists);
    let add = || Message::AddToPlaylist("p".into(), vec!["a".into()]);
    let _ = a.update(add());
    assert_eq!(a.modal, Some(("p".into(), modal::DUPLICATE)));
    (a.modal, a.held_message) = (None, None);
    a.pages.cache.remove("lists");
    let _ = a.open_menu(MenuKind::Song(songs("a"), None));
    let t = a.update(add());
    assert!(a.menu.is_none());
    drain(&mut a, t, |a| a.modal.is_some()).await;
    assert_eq!(a.modal, Some(("p".into(), modal::DUPLICATE)));
    assert!(a.edits.playlists.is_empty() && a.edits.writes == 0);
}

#[tokio::test]
async fn a_playlist_rename_keeps_the_selection() {
    let mut a = mix_app("c", "abcd");
    let _ = a.update(act(|a| a.selection.pick(MIX.into(), 1, Modifiers::empty())));
    let rename = task(|a| a.edit_info(("p".into(), "New".into(), String::new(), false)));
    let _ = a.update(rename);
    assert_eq!(a.selection.at, Some((MIX.into(), 1)));
}

#[tokio::test]
async fn a_remove_after_a_playlist_reload_removes_the_chosen_song() {
    let mut a = mix_app("c", "abcd");
    let _ = a.update(row_menu(MIX, 1));
    let menu = a.menu.as_ref().map(|menu| menu.kind.clone());
    let Some(MenuKind::Song(_, Some((_, remove)))) = menu else {
        panic!("no remove item");
    };
    loaded(&mut a, MIX, (playlist("p", "d"), songs("xabcd")));
    assert_eq!(rows(send(&mut a, [remove]), MIX), "xacd");
}

#[tokio::test]
async fn an_add_to_a_sorted_playlist_and_its_undo_keep_the_selected_songs() {
    let mut a = test_app();
    put(&mut a, "lib", lib(vec![playlist("p", "c")], songs("e")));
    put(&mut a, MIX, (playlist("p", "c"), songs("abcd")));
    let _ = a.update(Message::Nav(MIX.into()));
    let _ = a.update(act(|a| a.playlist_sort = 1 | crate::pages::SORT_DOWN));
    let _ = a.update(act(|a| a.selection.pick(MIX.into(), 0, Modifiers::empty())));
    let add = a.update(task(|a| {
        a.change_rows("p".into(), vec!["e".into()], Vec::new())
    }));
    assert_eq!(rows(&a, MIX), "edcba");
    assert_eq!(a.selection.at, Some((MIX.into(), 1)));
    drain(&mut a, add, |a| a.edits.writes == 0).await;
    assert_eq!(rows(&a, MIX), "dcba");
    assert_eq!(a.selection.at, Some((MIX.into(), 0)));
}

#[test]
fn a_playlist_reload_keeps_the_selection_on_the_chosen_copy_of_a_song() {
    let mut a = test_app();
    put_mix(&mut a, "c");
    loaded(&mut a, MIX, (playlist("p", "c"), songs("xax")));
    let _ = a.update(Message::Nav(MIX.into()));
    let _ = a.update(act(|a| a.selection.pick(MIX.into(), 2, Modifiers::empty())));
    loaded(&mut a, MIX, (playlist("p", "d"), songs("xax")));
    assert_eq!(a.selection.at, Some((MIX.into(), 2)));
    loaded(&mut a, MIX, (playlist("p", "e"), songs("bxax")));
    assert_eq!(a.selection.at, Some((MIX.into(), 3)));
    assert_eq!(a.selection.rows, [3].into());
}

#[test]
fn a_remove_after_a_reload_removes_the_chosen_copy_of_a_song() {
    let mut a = mix_app("c", "xax");
    let _ = a.update(row_menu(MIX, 2));
    let menu = a.menu.as_ref().map(|menu| menu.kind.clone());
    let Some(MenuKind::Song(_, Some((_, remove)))) = menu else {
        panic!("no remove item");
    };
    loaded(&mut a, MIX, (playlist("p", "d"), songs("bxax")));
    assert_eq!(rows(send(&mut a, [remove]), MIX), "bxa");
}

#[test]
fn a_changed_playlist_keeps_its_selected_songs_while_it_loads_again() {
    let mut a = test_app();
    let lists = |v| vec![playlist("p", v), playlist("q", v)];
    put(&mut a, "lib", lib(lists("v1"), vec![]));
    put(&mut a, MIX, (playlist("p", "v1"), songs("abc")));
    put(&mut a, "playlist:q", (playlist("q", "v1"), songs("abc")));
    let _ = a.update(Message::Nav(MIX.into()));
    let _ = a.update(row_menu(MIX, 2));
    loaded(&mut a, "lib", lib(lists("v2"), vec![]));
    assert!(a.pages.is_loading("playlist:p") && a.selection.is_in(MIX));
    assert!(!a.pages.cache.contains_key("playlist:q"));
    assert_eq!(rows(&a, MIX), "abc");
    loaded(&mut a, MIX, (playlist("p", "v2"), songs("xcab")));
    assert_eq!(
        (a.selection.at.clone(), a.selection.rows.clone()),
        (Some((MIX.into(), 1)), [1].into())
    );
    assert_eq!(a.menu.map(|m| m.row), Some(format!("{MIX}#1")));
}

#[tokio::test]
async fn an_add_that_loads_the_playlist_keeps_the_selected_songs() {
    let url = serve(|_| {
        let entry = json!([{"id": "c"}, {"id": "a"}, {"id": "b"}]);
        let list = json!({"status": "ok", "playlist": {"id": "p", "entry": entry}});
        subsonic(list)
    });
    let mut a = server_app(url, false);
    let p = with(playlist("p", "v1"), |v| v.song_count = 3);
    put(&mut a, "lib", lib(vec![p.clone()], vec![]));
    let t = a.update(Message::AddToPlaylist("p".into(), vec!["z".into()]));
    let _ = a.update(Message::Nav(MIX.into()));
    loaded(&mut a, MIX, (p, songs("abc")));
    let _ = a.update(row_menu(MIX, 2));
    drain(&mut a, t, |a| a.edits.playlists.contains_key(MIX)).await;
    assert_eq!(rows(&a, MIX), "cab");
    assert_eq!(
        (a.selection.at.clone(), a.selection.rows.clone()),
        (Some((MIX.into(), 0)), [0].into())
    );
}

#[tokio::test]
async fn an_add_to_a_loading_playlist_finds_the_songs_that_it_has() {
    let url = serve(|_| {
        let entry = json!([{"id": "a"}, {"id": "b"}]);
        let list = json!({"status": "ok", "playlist": {"id": "p", "entry": entry}});
        subsonic(list)
    });
    let mut a = server_app(url, false);
    let p = with(playlist("p", "v1"), |v| v.song_count = 2);
    put(&mut a, "lib", lib(vec![p], vec![]));
    let _ = a.update(Message::Nav(MIX.into()));
    let t = a.update(Message::AddToPlaylist("p".into(), vec!["a".into()]));
    drain(&mut a, t, |a| a.modal.is_some()).await;
    assert_eq!(a.modal, Some(("p".into(), modal::DUPLICATE)));
}

fn old_playlist_app() -> App {
    let row = json!({"id": "p", "name": "Mix", "songCount": 2});
    let songs_xy = json!([{"id": "x"}, {"id": "y"}]);
    let entries = with(row.clone(), |p| p["entry"] = songs_xy);
    let reply = json!({"playlist": entries, "playlists": {"playlist": [row]}});
    let url = serve(move |_| subsonic(reply.clone()));
    let mut a = server_app(url, false);
    let p = with(playlist("p", ""), |p| p.song_count = 2);
    put(&mut a, "lib", lib(vec![p], vec![]));
    a.queue = songs("ab").into();
    a
}

#[tokio::test]
async fn an_old_reply_does_not_remove_the_songs_of_an_earlier_add() {
    let mut a = old_playlist_app();
    let add = |id: &str| Message::AddToPlaylist("p".into(), vec![id.into()]);
    let (first, second) = (a.update(add("a")), a.update(add("b")));
    for (task, rows_now) in [(first, "xya"), (second, "xyab")] {
        let done = |a: &App| rows(a, MIX) == rows_now && a.edits.playlists.is_empty();
        drain_all(&mut a, task, |a| done(a) || rows(a, MIX) == "xyb").await;
        assert_eq!(rows(&a, MIX), rows_now);
    }
}

#[tokio::test]
async fn an_old_cover_check_keeps_the_song_count() {
    let mut a = old_playlist_app();
    let check = a.check_cover("p".into(), "".into(), 0);
    let add = a.change_rows("p".into(), vec!["a".into()], Vec::new());
    drain_all(&mut a, add, |a| a.edits.playlists.is_empty()).await;
    drain(&mut a, check, |_| true).await;
    assert_eq!(a.playlist("p").map(|p| p.song_count), Some(3));
}

#[test]
fn a_sort_keeps_the_selected_copy_when_a_song_occurs_twice() {
    let mut a = mix_app("v", "xax");
    let _ = a.update(row_menu(MIX, 2));
    let _ = a.update(act(|a| a.playlist_sort = 1 | crate::pages::SORT_DOWN));
    assert_eq!(a.selection.rows, [0].into());
    assert_eq!(a.menu.as_ref().expect("menu").row, format!("{MIX}#0"));
    let _ = a.delete_selected();
    assert_eq!(ids(&a.data::<PlaylistPage>(MIX).expect("playlist").1), "xa");
}

#[tokio::test]
async fn two_adds_that_load_the_playlist_still_ask_about_duplicates() {
    let mut a = old_playlist_app();
    let add = || Message::AddToPlaylist("p".into(), vec!["a".into()]);
    let (first, second) = (a.update(add()), a.update(add()));
    drain(&mut a, first, |a| a.edits.playlists.contains_key(MIX)).await;
    assert_eq!(rows(&a, MIX), "xya");
    drain(&mut a, second, |_| true).await;
    assert_eq!(a.modal, Some(("p".into(), modal::DUPLICATE)));
    assert_eq!(rows(&a, MIX), "xya");
}

#[tokio::test]
async fn a_late_duplicate_check_does_not_restore_a_deleted_playlist() {
    let mut a = old_playlist_app();
    a.history.routes = vec!["home".into()];
    let pending = a.update(Message::AddToPlaylist("p".into(), vec!["a".into()]));
    let _delete = a.delete_playlist("p".into());
    drain(&mut a, pending, |_| true).await;
    assert!(a.playlist("p").is_none());
    assert!(!a.pages.cache.contains_key(MIX) && a.edits.playlists.is_empty());
}

#[tokio::test]
async fn only_a_successful_delete_discards_the_saved_song_ids() {
    for ok in [true, false] {
        let url = serve(move |_| subsonic(json!({"status": either(ok, "ok", "failed")})));
        let mut a = server_app(url, false);
        a.history.routes = vec!["home".into()];
        put_mix(&mut a, "v1");
        let lists = Lists::from([("p".into(), ("v1".into(), vec!["x".into()]))]);
        put(&mut a, "lists", lists);
        let delete = a.delete_playlist("p".into());
        drain(&mut a, delete, |a| a.edits.writes == 0).await;
        assert_eq!(
            a.data::<Lists>("lists").expect("lists").contains_key("p"),
            !ok
        );
    }
}

#[tokio::test]
async fn an_open_dialog_does_not_skip_confirmation() {
    let mut a = old_playlist_app();
    let add = a.update(Message::AddToPlaylist("p".into(), vec!["x".into()]));
    a.modal = Some(("".into(), modal::SHORTCUTS));
    drain(&mut a, add, |a| {
        matches!(a.modal, Some((_, modal::DUPLICATE)))
    })
    .await;
    assert_eq!(a.modal, Some(("p".into(), modal::DUPLICATE)));
    assert_eq!(rows(&a, MIX), "xy");
    assert!(a.edits.playlists.is_empty());
    let _ = a.update(Message::Confirm);
    assert!(a.modal.is_none() && a.edits.playlists.contains_key(MIX));

    let mut a = player_app();
    let _ = a.update(play(songs("ab")));
    a.cfg.settings.confirm_queue = true;
    a.modal = Some(("".into(), modal::SHORTCUTS));
    let _ = a.update(play(songs("cd")));
    assert_eq!(a.modal, Some(("".into(), modal::REPLACE_QUEUE)));
    assert_eq!(queue(&a), "ab");
    let _ = a.update(Message::Confirm);
    assert!(a.modal.is_none() && queue(&a) == "cd");
}

fn ref_playlist_order(songs: &[Song], find: Option<&str>, sort: u8) -> Vec<u32> {
    let query = crate::api::fold(find.unwrap_or(""));
    let mut rows = range(songs.len());
    if !query.is_empty() {
        let finder = memchr::memmem::Finder::new(query.as_str());
        let mut buf = String::new();
        rows.retain(|&i| {
            let s = &songs[i as usize];
            [&*s.title, &*s.artist, &*s.album].into_iter().any(|t| {
                crate::api::fold_into(&mut buf, t);
                finder.find(buf.as_bytes()).is_some()
            })
        });
    }
    match usize::from(sort & crate::pages::SORT_KEY) {
        1 => rows = catalog::by_text(songs, rows, |s| (&s.title, false)),
        2 => rows = catalog::by_text(songs, rows, |s| (&s.artist, true)),
        3 => rows = catalog::by_text(songs, rows, |s| (&s.album, true)),
        4 => rows.sort_by_key(|&i| &songs[i as usize].created),
        5 => rows.sort_by_key(|&i| songs[i as usize].year),
        6 => rows.sort_by_key(|&i| (songs[i as usize].duration * 1000.0) as u32),
        _ => {}
    }
    if sort & crate::pages::SORT_DOWN != 0 {
        rows.reverse();
    }
    rows
}

fn actual_playlist_order(a: &App, len: usize) -> Vec<u32> {
    a.playlist_rows(MIX)
        .map_or_else(|| range(len), |r| (**r).clone())
}

fn rich_song(
    id: &str,
    title: &str,
    artist: Arc<str>,
    album: Arc<str>,
    created: &str,
    year: u32,
    duration: f32,
) -> Song {
    Song {
        id: id.into(),
        title: title.into(),
        artist,
        album,
        created: created.into(),
        year,
        duration,
        ..Default::default()
    }
}

#[test]
fn playlist_view_matches_reference_order_across_sorts_reverses_and_filters() {
    use crate::pages::SORT_DOWN;
    let artists: [Arc<str>; 4] = [
        "Night".into(),
        "The Alpha".into(),
        "Alpha".into(),
        "Bj\u{f6}rk".into(),
    ];
    let albums: [Arc<str>; 4] = [
        "Sky".into(),
        "Night Sky".into(),
        "Caf\u{e9}".into(),
        "The Sky".into(),
    ];
    let edge_cases: Vec<Vec<Song>> = vec![
        vec![],
        vec![rich_song(
            "s0",
            "Night Sky",
            artists[0].clone(),
            albums[0].clone(),
            "2024-01-01",
            2024,
            180.0,
        )],
        vec![
            rich_song(
                "a",
                "Same",
                artists[0].clone(),
                albums[0].clone(),
                "2024-01-02",
                2020,
                120.0,
            ),
            rich_song(
                "a",
                "Same",
                artists[1].clone(),
                albums[1].clone(),
                "2024-01-02",
                2020,
                120.0,
            ),
            rich_song(
                "b",
                "\u{c9}clair",
                artists[2].clone(),
                albums[2].clone(),
                "2024-01-01",
                2020,
                120.0,
            ),
            rich_song(
                "c",
                "Night Song",
                artists[3].clone(),
                albums[3].clone(),
                "2024-01-03",
                2022,
                240.5,
            ),
            rich_song(
                "a",
                "Stra\u{df}e",
                artists[0].clone(),
                albums[0].clone(),
                "2024-01-01",
                2019,
                90.0,
            ),
            rich_song(
                "d",
                "Night Sky",
                artists[1].clone(),
                albums[2].clone(),
                "2024-01-02",
                2021,
                180.25,
            ),
            rich_song(
                "e",
                "Other",
                artists[0].clone(),
                albums[0].clone(),
                "2024-01-02",
                2021,
                180.25,
            ),
        ],
    ];
    let steps: &[(Option<&str>, u8)] = &[
        (None, 0),
        (None, 1),
        (None, 1 | SORT_DOWN),
        (None, 1),
        (None, 2),
        (None, 2 | SORT_DOWN),
        (None, 3 | SORT_DOWN),
        (None, 3),
        (None, 4 | SORT_DOWN),
        (None, 4),
        (None, 5),
        (None, 5 | SORT_DOWN),
        (None, 6),
        (None, 6 | SORT_DOWN),
        (None, 0),
        (Some(""), 0),
        (Some("n"), 0),
        (Some("ni"), 0),
        (Some("night"), 0),
        (Some("night "), 0),
        (Some("night s"), 0),
        (Some("night sky"), 0),
        (Some("night sky"), 1),
        (Some("night sky"), 1 | SORT_DOWN),
        (Some("night sky"), 2),
        (Some("night sky"), 2 | SORT_DOWN),
        (Some("night"), 2 | SORT_DOWN),
        (Some("night"), 2),
        (Some("n"), 1 | SORT_DOWN),
        (Some("ni"), 1 | SORT_DOWN),
        (Some("ni"), 1),
        (Some("cafe"), 0),
        (Some("bjork"), 3),
        (Some("strasse"), 4 | SORT_DOWN),
        (Some("eclair"), 5),
        (Some("zzz"), 6),
        (Some("zzz"), 6 | SORT_DOWN),
        (Some(""), 0),
        (None, 0),
    ];
    for list in edge_cases {
        let mut a = test_app();
        put_mix(&mut a, "v1");
        put(&mut a, MIX, (playlist("p", "v1"), list.clone()));
        let _ = a.update(Message::Nav(MIX.into()));
        for &(find, sort) in steps {
            let _ = a.update(act(move |a| {
                (a.search.page, a.playlist_sort) = (find.map(str::to_string), sort);
            }));
            let expected = ref_playlist_order(&list, find, sort);
            assert_eq!(
                actual_playlist_order(&a, list.len()),
                expected,
                "len={} find={find:?} sort={sort}",
                list.len()
            );
        }
        let cross = list.iter().position(|s| &*s.id == "e");
        if let Some(idx) = cross {
            let _ = a.update(act(|a| {
                (a.search.page, a.playlist_sort) = (Some("night sky".into()), 0)
            }));
            assert!(!actual_playlist_order(&a, list.len()).contains(&(idx as u32)));
        }
    }
}

#[test]
fn playlist_view_rebuilds_its_search_index_after_a_playlist_reload() {
    let mut a = mix_app("v1", "abc");
    let _ = a.update(act(|a| a.search.page = Some("z".into())));
    assert_eq!(rows(&a, MIX), "");
    loaded(&mut a, MIX, (playlist("p", "v2"), songs("azb")));
    assert_eq!(rows(&a, MIX), "z");
    let _ = a.update(act(|a| a.search.page = Some("a".into())));
    assert_eq!(rows(&a, MIX), "a");
}

#[test]
fn playlist_view_matches_reference_order_on_ten_thousand_songs() {
    use crate::pages::SORT_DOWN;
    let artists: Vec<Arc<str>> = (0..120)
        .map(|i| Arc::from(format!("{}Artist {i:03}", either(i % 4 == 0, "The ", ""))))
        .collect();
    let albums: Vec<Arc<str>> = (0..300)
        .map(|i| {
            Arc::from(format!(
                "Album {:03}{}",
                i,
                either(i % 17 == 0, " Caf\u{e9}", "")
            ))
        })
        .collect();
    let list: Vec<Song> = (0..10_000)
        .map(|i| {
            let tag = match i % 25 {
                0 => "Night Sky",
                1 => "Night Song",
                2 => "Sky Line",
                _ => "Track",
            };
            rich_song(
                &format!("s{}", i % 8_000),
                &format!("{tag} {:05}", i % 2_000),
                artists[i % artists.len()].clone(),
                albums[i % albums.len()].clone(),
                &format!("2024-{:02}-{:02}", (i % 12) + 1, (i % 28) + 1),
                1990 + (i % 35) as u32,
                60.0 + (i % 300) as f32,
            )
        })
        .collect();
    let mut a = test_app();
    put_mix(&mut a, "v1");
    put(&mut a, MIX, (playlist("p", "v1"), list.clone()));
    let _ = a.update(Message::Nav(MIX.into()));
    for (find, sort) in [
        (Some("n"), 0),
        (Some("ni"), 0),
        (Some("night"), 0),
        (Some("night "), 0),
        (Some("night s"), 0),
        (Some("night sky"), 0),
        (Some("night sky"), 1),
        (Some("night sky"), 1 | SORT_DOWN),
        (None, 1),
        (None, 1 | SORT_DOWN),
        (None, 2),
        (None, 2 | SORT_DOWN),
        (None, 6),
        (None, 6 | SORT_DOWN),
        (Some("cafe"), 3),
        (Some("cafe"), 3 | SORT_DOWN),
        (None, 0),
    ] {
        let _ = a.update(act(move |a| {
            (a.search.page, a.playlist_sort) = (find.map(str::to_string), sort);
        }));
        assert_eq!(
            actual_playlist_order(&a, list.len()),
            ref_playlist_order(&list, find, sort),
            "find={find:?} sort={sort}"
        );
    }
}

#[tokio::test]
async fn editing_another_playlist_keeps_cover_refresh_and_pending_add_load() {
    let gets = Arc::new(AtomicU32::new(0));
    let count = gets.clone();
    let url = serve(move |head| {
        if head.contains("getPlaylist?") {
            count.fetch_add(1, Relaxed);
            let entry = json!([{"id": "x"}]);
            let list = json!({"status": "ok", "playlist": {"id": "p", "name": "Mix", "songCount": 1, "entry": entry}});
            subsonic(list)
        } else if head.contains("getPlaylists") {
            let p = json!({"id": "p", "name": "Mix", "songCount": 1, "coverArt": "pl-p#v2"});
            let q = json!({"id": "q", "name": "Other", "songCount": 1, "coverArt": "pl-q#v1"});
            subsonic(json!({"status": "ok", "playlists": {"playlist": [p, q]}}))
        } else {
            subsonic(json!({"status": "ok"}))
        }
    });
    let mut a = server_app(url, false);
    let mut p = playlist("p", "v1");
    (p.song_count, p.cover) = (1, "pl-p#v1".into());
    let mut q = playlist("q", "v1");
    (q.song_count, q.cover) = (0, "pl-q#v1".into());
    put(&mut a, "lib", lib(vec![p, q], vec![]));
    a.queue = songs("ab").into();

    let add_p = a.update(Message::AddToPlaylist("p".into(), vec!["a".into()]));
    let edit_q = a.change_rows("q".into(), vec!["b".into()], Vec::new());
    drain_all(&mut a, edit_q, |a| a.edits.playlists.is_empty()).await;
    drain_all(&mut a, add_p, |a| {
        a.edits.playlists.is_empty() && a.pages.cache.contains_key(MIX)
    })
    .await;
    assert_eq!(gets.load(Relaxed), 1, "should not refetch playlist p");
    assert_eq!(rows(&a, MIX), "xa");

    let check_p = a.check_cover("p".into(), "pl-p#v1".into(), 1);
    let edit_q2 = a.change_rows("q".into(), vec!["a".into()], Vec::new());
    drain_all(&mut a, edit_q2, |a| a.edits.playlists.is_empty()).await;
    drain_all(&mut a, check_p, |a| {
        a.playlist("p").is_some_and(|p| &*p.cover == "pl-p#v2")
    })
    .await;
    assert_eq!(a.playlist("p").map(|p| &*p.cover), Some("pl-p#v2"));
}

#[test]
fn playlist_column_headers_sort_toggle_caret_and_keep_columns_menu() {
    use crate::pages::SORT_DOWN;
    use crate::theme::{fill, icon};
    let mut a = test_app();
    a.cfg.settings.window = (1400.0, 900.0);
    let list = vec![
        rich_song(
            "b",
            "Bravo",
            "Zed".into(),
            "Mint".into(),
            "2024-01-01",
            2020,
            200.0,
        ),
        rich_song(
            "a",
            "Alpha",
            "Art".into(),
            "Zebra".into(),
            "2024-03-01",
            2022,
            100.0,
        ),
    ];
    let mut pl = playlist("p", "v1");
    pl.song_count = list.len() as u32;
    put(&mut a, "lib", lib(vec![pl.clone()], vec![]));
    put(&mut a, MIX, (pl, list));
    let _ = a.update(Message::Nav(MIX.into()));

    let header_pos = |a: &App, label: &str| {
        let mut ui = window_ui(a);
        texts(&mut ui, |t| t == label)
            .into_iter()
            .max_by(|x, y| x.1.y.total_cmp(&y.1.y))
            .expect(label)
            .1
            .center()
    };
    let click_label = |a: &mut App, text: &str| {
        let at = header_pos(a, text);
        let mut ui = window_ui(a);
        click_at(&mut ui, at);
        ui.into_messages().for_each(|m| drop(a.update(m)));
    };
    click_label(&mut a, "Title");
    assert_eq!((a.playlist_sort, rows(&a, MIX).as_str()), (1, "ab"));
    assert!(window_ui(&a).find(fill::CARET_UP.to_string()).is_ok());

    click_label(&mut a, "Title");
    assert_eq!(
        (a.playlist_sort, rows(&a, MIX).as_str()),
        (1 | SORT_DOWN, "ba")
    );
    assert!(window_ui(&a).find(fill::CARET.to_string()).is_ok());

    click_label(&mut a, "Album");
    assert_eq!((a.playlist_sort, rows(&a, MIX).as_str()), (3, "ba"));

    click_label(&mut a, "Date added");
    assert_eq!(
        (a.playlist_sort, rows(&a, MIX).as_str()),
        (4 | SORT_DOWN, "ab")
    );
    click_label(&mut a, "Date added");
    assert_eq!((a.playlist_sort, rows(&a, MIX).as_str()), (4, "ba"));

    click_label(&mut a, &icon::CLOCK.to_string());
    assert_eq!((a.playlist_sort, rows(&a, MIX).as_str()), (6, "ab"));

    a.cfg.settings.compact = true;
    click_label(&mut a, "Artist");
    assert_eq!((a.playlist_sort, rows(&a, MIX).as_str()), (2, "ab"));

    let at = header_pos(&a, "Title");
    let mut ui = window_ui(&a);
    ui.point_at(at);
    let moved = iced::Event::Mouse(CursorMoved { position: at });
    let press = iced::Event::Mouse(iced::mouse::Event::ButtonPressed(
        iced::mouse::Button::Right,
    ));
    ui.simulate([moved, press]);
    ui.into_messages().for_each(|m| drop(a.update(m)));
    assert!(matches!(
        a.menu.as_ref().map(|m| &m.kind),
        Some(MenuKind::Columns)
    ));
}

#[test]
fn native_songs_column_headers_switch_sort_and_show_active_caret() {
    use crate::theme::{fill, icon};
    let mut a = server_app("http://127.0.0.1:9".into(), true);
    a.cfg.settings.window = (1500.0, 900.0);
    (
        a.cfg.settings.compact,
        a.cfg.settings.ratings,
        a.cfg.settings.plays,
    ) = (true, true, true);
    let list = songs("ab");
    for route in [
        "songs:name",
        "songs:artist",
        "songs:album",
        "songs:newest",
        "songs:frequent",
        "songs:rating",
    ] {
        put(&mut a, route, (list.clone(), list.len()));
    }
    let _ = a.update(Message::Nav("songs:name".into()));
    assert!(window_ui(&a).find(fill::CARET_UP.to_string()).is_ok());

    for (label, want, caret) in [
        ("Artist".to_string(), "songs:artist", fill::CARET_UP),
        ("Album".to_string(), "songs:album", fill::CARET_UP),
        ("Date added".to_string(), "songs:newest", fill::CARET),
        ("Plays".to_string(), "songs:frequent", fill::CARET),
        (icon::STAR.to_string(), "songs:rating", fill::CARET),
    ] {
        let mut ui = window_ui(&a);
        let at = ui.find(label.as_str()).expect(&label).bounds().center();
        click_at(&mut ui, at);
        ui.into_messages().for_each(|m| drop(a.update(m)));
        assert_eq!(a.route, want, "{label}");
        assert!(window_ui(&a).find(caret.to_string()).is_ok(), "{want}");
    }

    let mut plain = server_app("http://127.0.0.1:9".into(), false);
    plain.cfg.settings.window = (1500.0, 900.0);
    put(&mut plain, "songs", (list.clone(), list.len()));
    let _ = plain.update(Message::Nav("songs".into()));
    let mut ui = window_ui(&plain);
    assert!(ui.find(fill::CARET_UP.to_string()).is_err());
    let at = ui.find("Album").expect("Album").bounds().center();
    click_at(&mut ui, at);
    ui.into_messages().for_each(|m| drop(plain.update(m)));
    assert_eq!(plain.route, "songs");
}
