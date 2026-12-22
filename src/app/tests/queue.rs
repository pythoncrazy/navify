use super::*;

fn song_page(head: &str, ids: &str) -> (&'static str, String) {
    let rows = ids.chars().filter(|_| head.contains("songOffset=0"));
    let rows = rows.map(|id| json!({"id": id.to_string(), "title": id.to_string()}));
    let rows: Vec<_> = rows.collect();
    subsonic(json!({"status": "ok", "searchResult3": {"song": rows}}))
}

#[tokio::test]
async fn only_pending_queue_changes_need_a_save_before_playback() {
    let mut a = test_app();
    assert!(is_empty(a.save_queue()));
    a.queue = songs("r").into();
    let wait = a.update(Message::Seek(35.0));
    assert_eq!(a.position, 35.0);
    let old = a.save_queue();
    assert!(a.saving.timer.is_none());
    let stopped = drain(&mut a, wait, |_| false);
    tokio::time::timeout(Duration::from_secs(1), stopped)
        .await
        .expect("the old timer stops");
    let _ = a.update(Message::Toggle);
    a.saving.dirty = false;
    let _ = a.update(Message::Next(false));
    assert!(!is_empty(a.save_queue()));
    let _ = a.clear_queue();
    let clear = a.save_queue();
    *a.save_lock().lock().await = a.saving.seq;
    drain(&mut a, old, |_| false).await;
    assert!(a.toast.is_none() && a.saving.dirty);
    drain(&mut a, clear, |_| false).await;
    assert!(a.toast.is_none() && !a.saving.dirty);
    assert!(is_empty(a.save_queue()));
}

#[tokio::test]
async fn liked_and_playlist_edits_keep_the_playing_snapshot() {
    let mut a = test_app();
    let song = |id: &str| Song {
        starred: true,
        duration: 15.0,
        ..song(id)
    };
    put(&mut a, "lib", lib(vec![], vec![song("b"), song("a")]));
    let open = Message::Nav("liked".into());
    send(&mut a, [open, Message::PlayAt("liked".into(), 1)]);
    let liked = |a: &App| a.data::<Lib>("lib").expect("library").clone();
    assert!(std::ptr::eq(&a.queue[1], &liked(&a).songs[1]));
    let duration = |a: &App| {
        draw_view(a);
        liked(a).duration.get().copied()
    };
    assert_eq!(duration(&a), Some(30.0));
    assert_eq!(
        rows(send(&mut a, [star(SONG, &["a"], false)]), "liked").len(),
        1
    );
    assert_eq!(duration(&a), Some(15.0));
    let _ = a.update(star(ALBUM, &["a"], true));
    assert_eq!(a.star_state(ALBUM, "a"), Some(true));
    assert_eq!(a.star_state(SONG, "a"), Some(false));
    assert_eq!(a.star_state(ARTIST, "a"), None);
    assert_eq!(playing(&a), "a");
    let page = (playlist("p", ""), vec![song("b"), song("a"), song("b")]);
    put(&mut a, MIX, page);
    let _ = a.update(Message::Nav(MIX.into()));
    a.playlist_sort = 1;
    send(&mut a, [Message::Noop, Message::PlayAt(MIX.into(), 2)]);
    let list = a.songs_of(MIX).expect("playlist").0;
    assert!(std::ptr::eq(&a.queue[2], list.at(2)));
    assert!(a.queue.is_row(&list, 2) && !a.queue.is_row(&list, 1));
    assert_eq!((a.queue.index, a.source.name.as_str()), (2, "Mix"));
    assert_eq!(
        rows(send(&mut a, [task(|a| a.remove_rows(vec![0]))]), MIX).len(),
        2
    );
    assert_eq!(queue(&a), "abb");
    let add = queue_message(vec![song("x")], false);
    assert_eq!(
        queue(send(&mut a, [add, Message::RemoveFromQueue(1)])),
        "abx"
    );
    assert_eq!(playing(&a), "b");
    send(
        &mut a,
        [Message::PlayAt(MIX.into(), 1), Message::RemoveFromQueue(0)],
    );
    let list = a.songs_of(MIX).expect("playlist").0;
    assert!(a.queue.is_row(&list, 1) && !a.queue.is_row(&list, 0));
    let mut q = Queue::from(songs("abb"));
    let saved = q.clone();
    q.insert(1, songs("x"));
    q.remove(2);
    assert!(std::ptr::eq(&saved[2], &q[2]));
    assert_eq!(ids(q.iter()), "axb");
}

#[test]
fn queue_changes_keep_the_two_orders() {
    let played = |q: &Queue| -> String {
        let songs = (0..q.len()).map(|i| q.song(i).expect("a song"));
        songs.map(|s| &*s.id).collect()
    };
    for seed in 0..200 {
        fastrand::seed(seed);
        let (mut q, mut normal) = (Queue::from(songs("abc")), String::from("abc"));
        let mut order = normal.clone();
        for new in 'd'..='z' {
            let (at, len) = (q.index, q.len());
            let (i, j) = (fastrand::usize(..len), fastrand::usize(..len));
            let mut current = order.as_bytes()[at] as char;
            let place = |text: &str, c: char| text.find(c).expect("a song of the queue");
            match fastrand::u8(..5) {
                0 => {
                    q.add(songs(&new.to_string()), false);
                    normal.push(new);
                    order.push(new);
                }
                1 => {
                    q.add(songs(&new.to_string()), true);
                    normal.insert(place(&normal, current) + 1, new);
                    order.insert(at + 1, new);
                }
                2 if i != at => {
                    q.remove(i);
                    normal.remove(place(&normal, order.remove(i)));
                }
                3 if i != j && i.min(j) > at => {
                    q.move_song(i, j);
                    let moved = order.remove(i);
                    order.insert(j, moved);
                    normal = either(q.shuffled(), normal, order.clone());
                }
                4 => {
                    q.toggle_shuffle();
                    order = either(q.shuffled(), played(&q), normal.clone());
                }
                _ => (q.index, current) = (i, order.as_bytes()[i] as char),
            }
            assert_eq!((played(&q), ids(q.iter())), (order.clone(), normal.clone()));
            let shown = &q.song(q.index).expect("the current song").id;
            assert_eq!(**shown, current.to_string(), "seed {seed}");
        }
    }
}

#[tokio::test]
async fn a_loaded_list_goes_to_the_queue_without_a_request() {
    let mut a = player_app();
    let found: Trio = (Vec::new(), Vec::new(), songs("abc"));
    loaded_at(&mut a, "search:x", 0, found);
    send(&mut a, [Message::PlayPage("search:x".into(), 2)]);
    assert_eq!(queue(&a), "abc");
    let _ = a.update(task(|a| a.add_page("search:x".into(), "p1".into())));
    assert!(a.edits.playlists.contains_key("playlist:p1"));
    let public = task(|a| a.edit_info("p1".into(), "n".into(), String::new(), true));
    let _ = a.update(public);
    assert_eq!(a.edits.playlists["playlist:p1"].cover_checks, 3);
}

#[tokio::test]
async fn a_queue_restore_that_failed_runs_again_when_the_server_answers() {
    let gone = TcpListener::bind("127.0.0.1:0").expect("bind");
    let away = format!("http://{}", gone.local_addr().expect("address"));
    drop(gone);
    let mut a = server_app(away, false);
    let t = a.restore();
    drain(&mut a, t, |a| a.toast.is_some()).await;
    assert!(a.queue.is_empty());
    let url = serve(|_| {
        let queue = json!({"entry": [{"id": "a"}], "current": "a"});
        subsonic(json!({"status": "ok", "playQueue": queue}))
    });
    server_mut(&mut a).url = url;
    let t = a.update(Message::Loaded(
        "lib".into(),
        0,
        Ok(Arc::new(Lib::default())),
    ));
    drain_all(&mut a, t, |a| !a.queue.is_empty()).await;
    assert_eq!(queue(&a), "a");
}

#[tokio::test]
async fn a_restored_queue_waits_for_the_last_save() {
    let saved = Arc::new(AtomicBool::new(false));
    let url = serve(move |head| {
        if head.contains("savePlayQueue") {
            std::thread::sleep(Duration::from_millis(300));
            saved.store(true, Relaxed);
        }
        let id = if saved.load(Relaxed) { "new" } else { "old" };
        let queue = json!({"entry": [{"id": id}], "current": id});
        subsonic(json!({"status": "ok", "playQueue": queue}))
    });
    let mut a = server_app(url, false);
    a.cfg.servers = vec![server(&a)];
    a.queue = vec![song("new")].into();
    a.saving.dirty = true;
    let t = a.update(Message::UseServer("x".into()));
    drain(&mut a, t, |a| !a.queue.is_empty()).await;
    assert_eq!(&*a.queue[0].id, "new");
}

#[tokio::test]
async fn a_restart_keeps_the_shuffle_order() {
    let url = serve(|_| {
        let entry: Vec<_> = "abcde"
            .chars()
            .map(|id| json!({"id": id.to_string()}))
            .collect();
        let queue = json!({"entry": entry, "current": "c"});
        subsonic(json!({"status": "ok", "playQueue": queue}))
    });
    let mut a = server_app(url, false);
    a.cfg.settings.queue_sync = true;
    (a.queue, a.queue.shuffle) = (songs("abcde").into(), Some(vec![2, 4, 0, 1, 3]));
    let _disk = DISK.lock().await;
    let save = a.save();
    let saved = |_: &App| {
        let order = super::read_snapshot::<SavedQueue>("order", "x", 1);
        order.is_some_and(|o| o.data.order == [2, 4, 0, 1, 3])
    };
    drain(&mut a, save, saved).await;
    (a.queue, a.queue.shuffle) = (Queue::default(), Some(Vec::new()));
    let restore = a.restore();
    drain(&mut a, restore, |a| !a.queue.is_empty()).await;
    assert_eq!(a.queue.shuffle, Some(vec![2, 4, 0, 1, 3]));
    assert_eq!((a.queue.index, playing(&a)), (0, "c"));
}

#[tokio::test]
async fn a_restart_keeps_the_source_of_the_queue() {
    let reply = |queue: &'static str| {
        move |_: &str| {
            let entry: Vec<_> = queue
                .chars()
                .map(|id| json!({"id": id.to_string()}))
                .collect();
            let queue = json!({"entry": entry, "current": "b"});
            subsonic(json!({"status": "ok", "playQueue": queue}))
        }
    };
    let _disk = DISK.lock().await;
    for (queue, source) in [("abc", ("songs", "Songs")), ("abd", ("", ""))] {
        let mut a = server_app(serve(reply(queue)), false);
        a.cfg.settings.queue_sync = true;
        a.queue = songs("abc").into();
        (a.source.page, a.source.name) = ("songs".into(), "Songs".into());
        let save = a.save();
        let saved = |_: &App| {
            let order = super::read_snapshot::<SavedQueue>("order", "x", 1);
            order.is_some_and(|o| o.data.page == "songs")
        };
        drain(&mut a, save, saved).await;
        a.reset_queue();
        let restore = a.restore();
        drain(&mut a, restore, |a| !a.queue.is_empty()).await;
        assert_eq!((a.source.page.as_str(), a.source.name.as_str()), source);
        assert_eq!(
            (a.queue.index, playing(&a), a.queue.shuffle.as_ref()),
            (1, "b", None)
        );
    }
}

#[tokio::test]
async fn a_row_of_an_album_that_loads_plays_from_that_row() {
    let mut a = player_app();
    let track = |id: &str, n| Song {
        album_id: "x".into(),
        track: n,
        ..song(id)
    };
    let tracks = vec![track("a", 1), track("b", 2), track("c", 3)];
    a.catalog = catalog(item(json!([{"id": "x"}])), tracks);
    let _ = a.update(Message::Nav("album:x".into()));
    assert!(a.pages.seed.as_ref().is_some_and(|(k, _)| k == "album:x"));
    assert!(!a.pages.cache.contains_key("album:x"));
    let _ = a.update(Message::PlayAt("album:x".into(), 1));
    assert_eq!(playing(&a), "b");
}

#[test]
fn a_search_queue_shares_the_result_and_survives_a_new_result() {
    let mut a = test_app();
    let key = "search:mix";
    let trio = |ids| (Vec::<Artist>::new(), Vec::<Album>::new(), songs(ids));
    put(&mut a, key, trio("abb"));
    let _ = a.update(Message::PlayAt(key.into(), 2));
    let rows = &a.data::<Trio>(key).expect("search page").2;
    assert!(std::ptr::eq(&a.queue[2], &rows[2]));
    loaded(&mut a, key, trio("cd"));
    assert_eq!(queue(&a), "abb");
    assert_eq!(a.queue.index, 2);
    assert!(a.queue.get(usize::MAX).is_none());
}

#[tokio::test]
async fn shuffle_keeps_the_current_song() {
    let mut a = player_app();
    let play = |ids, i| Message::Play(songs(ids), i, "t".into(), 0.0);
    assert_eq!(playing(send(&mut a, [play("abcdef", 3)])), "d");
    assert_eq!(playing(send(&mut a, [Message::Shuffle])), "d");
    assert_eq!(playing(send(&mut a, [play("abcdef", 2)])), "c");
    let _ = a.update(queue_message(songs("z"), false));
    let order = a.queue.shuffle.clone().expect("shuffle is on");
    let last = *order.last().expect("order") as usize;
    assert_eq!(&*a.queue[last].id, "z");
    let _ = a.update(Message::PlayQueue(2));
    let current = playing(&a).to_owned();
    assert_eq!(
        playing(send(&mut a, [Message::RemoveFromQueue(0)])),
        current
    );
    let _ = a.update(Message::RemoveFromQueue(99));
    assert!(a.queue.real_at(99) == 99 && playing(&a) == current);
    assert!(playing(send(&mut a, [Message::Shuffle])) == current && !a.queue.shuffled());
    assert!(playing(send(&mut a, [play("ab", 0), Message::Prev])) == "a" && a.playing);
    send(&mut a, [Message::Next(true), Message::Next(false)]);
    assert!(playing(&a) == "a" && !a.playing && a.position == 0.0);
    assert_eq!(a.title(), "Navify");
    let _ = a.update(Message::Toggle);
    assert!(a.playing && a.title() == "a");
    let _ = a.update(play("abcd", 0));
    a.queue_drag = Some((1, 3));
    let _ = a.drop_queue_row();
    assert!(queue(&a) == "acdb" && a.queue_drag.is_none());
    a.queue_drag = Some((0, 2));
    let _ = a.drop_queue_row();
    assert_eq!(&*a.queue[0].id, "a");
}

#[tokio::test]
async fn play_button_keeps_shuffle_and_shuffle_starts_anywhere() {
    let mut a = player_app();
    loaded(&mut a, "album:a1", (Album::default(), songs("abcdef")));
    let play = |mode| Message::PlayPage("album:a1".into(), mode);
    let _ = a.update(play(0));
    assert!(!a.queue.shuffled());
    send(&mut a, [Message::Shuffle, play(0)]);
    assert!(a.queue.shuffled());
    let _ = a.update(Message::Shuffle);
    let first = (0..30).map(|_| {
        let _ = a.update(play(1));
        playing(&a).to_owned()
    });
    assert!(first.collect::<HashSet<_>>().len() > 1);
}

#[tokio::test]
async fn queue_filter_skips_songs_and_replace_asks_first() {
    let mut a = player_app();
    let mut songs = songs("abc");
    songs.iter_mut().for_each(|s| s.duration = 0.0);
    songs[1].title = "b (Live)".into();
    a.cfg.settings.queue_skip = " live ,".into();
    let _ = a.update(Message::Play(songs.clone(), 2, "t".into(), 0.0));
    assert_eq!(a.queue.len(), 2);
    assert_eq!(playing(&a), "c");
    a.cfg.settings.confirm_queue = true;
    let _ = a.update(Message::Play(songs, 0, "u".into(), 0.0));
    assert!(matches!(a.modal, Some((_, modal::REPLACE_QUEUE))) && playing(&a) == "c");
    let _ = a.update(Message::Confirm);
    assert!(a.modal.is_none() && playing(&a) == "a");
    a.selection.at = Some(("album:gone".into(), 3));
    let queue = queue_message(Vec::new(), false);
    send(&mut a, [Message::Arrow(false, Modifiers::empty()), queue]);
    assert!(a.toast.is_none());
    let folder = with(song("d1"), |v| v.is_dir = true);
    loaded(
        &mut a,
        "folder:f1",
        ("F".to_string(), vec![folder, song("s1")]),
    );
    a.selection.at = Some(("folder:f1".into(), 1));
    let _ = a.update(Message::Arrow(true, Modifiers::empty()));
    assert_eq!(a.selection.at.as_ref().map(|s| s.1), Some(1));
    let _ = a.update(Message::PlayAt("folder:f1".into(), 0));
    assert!(a.modal.is_none() && a.toast.is_none() && playing(&a) == "a");
    let _ = a.update(Message::Seek(99.0));
    assert_eq!(a.position, 0.0);
}

#[tokio::test]
async fn queue_and_pages_stay_in_order() {
    let mut a = player_app();
    let play = Message::Play(songs("abcdef"), 1, "t".into(), 0.0);
    let next = queue_message(songs("xy"), true);
    assert_eq!(
        queue(send(
            &mut a,
            [play, Message::Shuffle, next, Message::Shuffle]
        )),
        "abxycdef"
    );
    assert_eq!(playing(send(&mut a, [Message::Next(true)])), "x");
    a.cfg.settings.queue_skip = "a,b,c,d,e,f".into();
    let play = Message::Play(songs("abc"), 0, "t".into(), 0.0);
    let last = queue_message(songs("z"), false);
    send(&mut a, [Message::Shuffle, play, last]);
    assert!(queue(&a) == "z" && a.queue.shuffle.as_ref().is_some_and(|o| o.len() == 1));
    let _ = a.update(Message::Nav("albums".into()));
    let page = |rows| (albums(rows), 300usize);
    loaded(&mut a, "albums", page(0..100));
    a.selection.at = Some(("albums".into(), 5));
    let old = a.pages.cache["albums"].page.clone();
    loaded_at(&mut a, "albums", 100, page(100..200));
    loaded_at(&mut a, "albums", 100, page(100..200));
    let rows = |a: &App| a.data::<Page<Album>>("albums").expect("pages").0.clone();
    assert!(rows(&a).len() == 200 && &*rows(&a)[150].id == "150");
    assert_eq!(a.selection.at, Some(("albums".into(), 5)));
    let (old, _) = old.downcast_ref::<Page<Album>>().expect("old page");
    assert_eq!(old.len(), 100);
    let mut first = page(0..100);
    first.0[0].name = "New".into();
    loaded(&mut a, "albums", first);
    let new = rows(&a);
    assert!(new.len() == 200 && &*new[0].name == "New" && &*new[150].id == "150");
    let mut first = page(0..100);
    first.0[0].id = "changed".into();
    loaded(&mut a, "albums", first);
    assert_eq!(rows(&a).len(), 100);
}

#[tokio::test]
async fn the_queue_panel_counts_the_hidden_songs() {
    let mut a = player_app();
    for (count, text) in [(102, "1 more song"), (103, "2 more songs")] {
        a.queue = vec![song("a"); count].into();
        let mut panel = ui(
            window::Settings::default().size,
            crate::pages::queue_panel(&a),
        );
        panel.find(text).expect(text);
    }
}

#[tokio::test]
async fn now_playing_shows_the_first_song_next_with_repeat_all() {
    let mut a = player_app();
    a.queue = vec![song("a"), with(song("b"), |v| v.title = "Last".into())].into();
    (a.queue.index, a.repeat) = (1, 1);
    let mut panel = ui(
        window::Settings::default().size,
        crate::pages::now_playing(&a),
    );
    panel.find("Next in queue").expect("the next song");
}

#[tokio::test]
async fn a_click_in_the_queue_keeps_the_load_of_the_full_list() {
    let asked = Arc::new(AtomicU64::new(0));
    let count = asked.clone();
    let url = serve(move |head| {
        count.fetch_add(1, Relaxed);
        song_page(head, "abcdef")
    });
    let mut a = server_app(url, false);
    a.cfg.settings.scrobble = false;
    let other = play(songs("xy"));
    let clear = task(App::clear_queue);
    let clicks = [
        (Message::PlayQueue(2), "abcdef c"),
        (other, "xy x"),
        (clear, ""),
    ];
    for (click, want) in clicks {
        loaded(&mut a, "songs", (songs("abc"), 6usize));
        let rest = a.update(Message::PlayAt("songs".into(), 1));
        let _ = a.update(click);
        drain(&mut a, rest, |_| false).await;
        let now = a.current_song().map_or("", |s| &s.id);
        assert_eq!(format!("{} {now}", queue(&a)).trim(), want);
        assert_eq!(asked.swap(0, Relaxed) > 0, want.len() > 4, "{want}");
    }
}

#[tokio::test]
async fn a_click_on_a_skipped_last_row_plays_the_next_song_of_the_full_list() {
    let url = serve(|head| song_page(head, "abcdef"));
    let mut a = server_app(url, false);
    (a.cfg.settings.scrobble, a.cfg.settings.queue_skip) = (false, "c".into());
    loaded(&mut a, "songs", (songs("abc"), 6usize));
    let play = a.update(Message::PlayAt("songs".into(), 2));
    drain(&mut a, play, |_| false).await;
    assert_eq!((queue(&a).as_str(), playing(&a)), ("abdef", "d"));
}

#[tokio::test]
async fn a_click_on_a_skipped_last_row_of_a_full_list_keeps_the_queue() {
    let mut a = player_app();
    send(&mut a, [Message::Play(songs("xy"), 1, "t".into(), 0.0)]);
    a.cfg.settings.queue_skip = "c".into();
    loaded(&mut a, "album:a1", (Album::default(), songs("abc")));
    for play in [
        Message::PlayAt("album:a1".into(), 2),
        Message::Play(songs("abc"), 2, "u".into(), 0.0),
    ] {
        a.toast = None;
        send(&mut a, [play]);
        assert_eq!((queue(&a).as_str(), playing(&a)), ("xy", "y"));
        assert!(a.source.page.is_empty() && a.source.name == "t" && a.toast.is_some());
    }
}

#[tokio::test]
async fn a_list_that_loads_again_during_the_queue_question_plays_the_clicked_song() {
    let mut a = player_app();
    let _ = a.update(Message::Play(songs("q"), 0, "t".into(), 0.0));
    a.cfg.settings.confirm_queue = true;
    loaded(&mut a, "lib", lib(vec![], songs("abc")));
    let _ = a.update(Message::PlayAt("liked".into(), 1));
    assert!(matches!(a.modal, Some((_, modal::REPLACE_QUEUE))));
    loaded(&mut a, "lib", lib(vec![], songs("nabc")));
    let _ = a.update(Message::Confirm);
    assert_eq!(playing(&a), "b");
}

#[tokio::test]
async fn the_queue_question_keeps_the_chosen_copy_after_a_playlist_reload() {
    for (after, at) in [("bxax", Some(3)), ("bxxa", Some(2)), ("bxa", None)] {
        let mut a = player_app();
        let _ = a.update(play(songs("q")));
        a.cfg.settings.confirm_queue = true;
        loaded(&mut a, MIX, (playlist("p", "v1"), songs("xax")));
        let _ = a.update(Message::PlayAt(MIX.into(), 2));
        assert!(matches!(a.modal, Some((_, modal::REPLACE_QUEUE))));
        loaded(&mut a, MIX, (playlist("p", "v2"), songs(after)));
        let _ = a.update(Message::Confirm);
        if let Some(at) = at {
            assert_eq!((queue(&a).as_str(), a.queue.index), (after, at));
        } else {
            assert_eq!(queue(&a), "q");
        }
    }
}

#[tokio::test]
async fn the_rest_of_a_list_that_changed_on_the_server_starts_after_the_last_loaded_song() {
    let url = serve(|head| song_page(head, "zabcdef"));
    let mut a = server_app(url, false);
    a.cfg.settings.scrobble = false;
    loaded(&mut a, "songs", (songs("abc"), 6usize));
    let rest = a.update(Message::PlayAt("songs".into(), 1));
    let _ = a.update(queue_message(songs("x"), false));
    drain(&mut a, rest, |_| false).await;
    assert_eq!(format!("{} {}", queue(&a), playing(&a)), "abcdefx b");
}

#[tokio::test]
async fn a_queue_edit_keeps_the_load_of_the_full_list() {
    let url = serve(|head| song_page(head, "abcdef"));
    let mut a = server_app(url, false);
    a.cfg.settings.scrobble = false;
    let add = |next| queue_message(songs("x"), next);
    let drag = task(|a| {
        a.queue_drag = Some((2, 1));
        a.drop_queue_row()
    });
    let edits = [
        (vec![add(false)], "abcdefx b"),
        (vec![add(true)], "abxcdef b"),
        (vec![Message::RemoveFromQueue(2)], "abdef b"),
        (vec![add(false), Message::PlayQueue(3)], "abcdefx x"),
    ];
    for (edit, want) in edits {
        loaded(&mut a, "songs", (songs("abc"), 6usize));
        let rest = a.update(Message::PlayAt("songs".into(), 1));
        edit.into_iter().for_each(|m| drop(a.update(m)));
        drain(&mut a, rest, |_| false).await;
        assert_eq!(format!("{} {}", queue(&a), playing(&a)), want);
    }
    loaded(&mut a, "songs", (songs("abc"), 6usize));
    let rest = a.update(Message::PlayAt("songs".into(), 0));
    let _ = a.update(drag);
    drain(&mut a, rest, |_| false).await;
    assert_eq!(format!("{} {}", queue(&a), playing(&a)), "acbdef a");
    let _ = a.toggle_shuffle();
    loaded(&mut a, "songs", (songs("abc"), 6usize));
    let rest = a.update(Message::PlayAt("songs".into(), 1));
    let _ = a.update(add(false));
    drain(&mut a, rest, |_| false).await;
    let order: String = (0..a.queue.len())
        .map(|i| &*a.queue.song(i).expect("a song").id)
        .collect();
    let mut all: Vec<char> = order.chars().collect();
    all.sort_unstable();
    assert_eq!(
        (&order[..1], String::from_iter(all)),
        ("b", "abcdefx".into())
    );
    assert!(
        order.find('x') > order.find('a').max(order.find('c')),
        "{order}"
    );
}

#[tokio::test]
async fn the_queue_filter_does_not_remove_a_radio_station() {
    let mut a = player_app();
    a.cfg.settings.queue_skip = "live".into();
    let station = Song {
        title: "Live FM".into(),
        url: "http://127.0.0.1:9/live".into(),
        ..song("r")
    };
    send(
        &mut a,
        [Message::Play(vec![station], 0, "Live FM".into(), 0.0)],
    );
    assert_eq!((queue(&a).as_str(), playing(&a)), ("r", "r"));
}

#[test]
fn the_recently_played_tab_does_not_say_that_it_is_empty_while_it_loads() {
    let mut a = server_app("http://127.0.0.1:9".into(), true);
    let _ = a.update(Message::Panel(panel::QUEUE));
    let _ = a.update(task(|a| {
        a.recent_tab = true;
        a.panel_changed()
    }));
    assert!(a.pages.is_loading("songs:recent"));
    assert!(window_ui(&a).find("You did not play a track.").is_err());
    loaded(&mut a, "songs:recent", (Vec::<Song>::new(), 0usize));
    assert!(window_ui(&a).find("You did not play a track.").is_ok());
}

#[tokio::test]
async fn the_first_song_of_the_queue_loads_its_lyrics() {
    let mut a = app_at("lyrics");
    let _ = a.update(queue_message(songs("ab"), false));
    assert!(a.pages.is_loading("lyrics:a"));
}

#[tokio::test]
async fn a_bad_shuffle_order_cannot_skip_or_repeat_songs() {
    let _disk = DISK.lock().await;
    let url = serve(|_| {
        let queue = json!({"entry": [{"id":"a"},{"id":"b"},{"id":"c"}], "current":"b"});
        subsonic(json!({"status":"ok", "playQueue":queue}))
    });
    let mut a = server_app(url, false);
    a.cfg.settings.queue_sync = true;
    for order in [vec![1, 0, 0], vec![1, 2, 9]] {
        let hash = queue_hash(&Queue::from(songs("abc")));
        let save = a.save_snapshot("order", 1, String::new(), move || SavedQueue {
            hash,
            order,
            ..Default::default()
        });
        drain(&mut a, save, |_| false).await;
        a.queue = Queue {
            shuffle: Some(vec![]),
            ..Default::default()
        };
        let restore = a.restore();
        drain(&mut a, restore, |a| !a.queue.is_empty()).await;
        assert_eq!(playing(&a), "b");
        let mut order = a.queue.shuffle.take().expect("shuffle");
        order.sort_unstable();
        assert_eq!(order, [0, 1, 2]);
    }
}

#[test]
fn the_queue_hash_matches_the_saved_format() {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    let expected = BuildHasherDefault::<DefaultHasher>::default().hash_one(vec!["x", "a", "x"]);
    assert_eq!(queue_hash(&Queue::from(songs("xax"))), expected);
}
