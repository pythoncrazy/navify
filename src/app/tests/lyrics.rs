use super::*;

fn sung(lines: impl IntoIterator<Item = (u64, impl Into<String>)>) -> Vec<crate::api::Lyrics> {
    let lines = lines.into_iter().map(|(ms, line)| (Some(ms), line.into()));
    vec![crate::api::Lyrics {
        synced: true,
        offset: 0,
        lines: lines.collect(),
    }]
}

fn lyrics_app(url: String, marks: &str, songs: Vec<Song>) -> App {
    let mut a = server_app(url, true);
    a.cfg.settings.lyrics_search = true;
    a.catalog = index_of(marks, songs);
    a
}

#[test]
fn a_lyrics_line_wraps_into_lines_of_almost_equal_width() {
    let wrap = |s, px| crate::theme::balance(s, px, 32.0, Bold);
    let (word, two) = (wrap("silver", 900.0), wrap("silver silver", 900.0));
    assert!(two > 2.0 * word && two < 2.3 * word, "{word} {two}");
    assert_eq!(wrap("silver silver silver silver", two * 1.6), two);
    assert_eq!(wrap("silver silver", word + 1.0), word);
}

#[test]
fn a_lyrics_line_with_a_line_break_after_accents_has_a_width() {
    let wrap = |s, px| crate::theme::balance(s, px, 32.0, Bold);
    let (one, two) = (wrap("été", 900.0), wrap("été\rab", 900.0));
    assert!(two > one && two <= 901.0, "{one} {two}");
}

#[test]
fn a_title_with_a_paragraph_mark_before_hebrew_has_a_width() {
    let song: Song = item(json!({"id": "1", "title": "a\u{85}\u{5d0}", "album": "b\u{1e}\u{5d1}"}));
    let width = |s: &str| crate::theme::balance(s, 900.0, 32.0, Bold);
    assert!(width(&song.title) > 1.0 && width(&song.album) > 1.0);
}

#[tokio::test]
async fn embedded_lyrics_with_a_paragraph_mark_before_hebrew_have_a_width() {
    let lyrics = r#"[{"line": [{"start": 0, "value": "a\u2029\u05d0"}]}]"#;
    let url = serve(move |_| ("200 OK", json!([{"id": "a", "lyrics": lyrics}]).to_string()));
    let s = server_app(url, true).session.expect("a session");
    let (lines, ..) = s.lyrics_page(0, 500).await.expect("lyrics");
    let line = lines[0].rsplit('\x1e').next().expect("a line");
    assert!(crate::theme::balance(line, 900.0, 32.0, Bold) > 1.0);
}

#[tokio::test]
async fn lyrics_page_streams_rows_and_keeps_total_count() {
    let valid = r#"[{"offset": 500, "line": [{"start": 1500, "value": "Hello\nWorld"}]}]"#;
    let body = json!([
        {
            "id": "a", "title": "Song A", "artist": "Band", "duration": 200,
            "participants": {"artist": [{"id": "r1", "name": "Band"}]},
            "lyrics": valid
        },
        {"id": "b", "lyrics": null, "extra": [1, 2, {"nested": true}]},
        {"id": "c", "title": "No lyrics"},
        {"id": "d", "lyrics": "plain text"},
        {"id": "e", "lyrics": [{"line": [{"value": "raw array"}]}]}
    ])
    .to_string();
    let url = serve_bytes(move |_| {
        (
            "200 OK",
            "application/json\r\nX-Total-Count: 42",
            body.clone().into_bytes(),
        )
    });
    let s = server_app(url, true).session.expect("a session");
    let (lines, count, total) = s.lyrics_page(0, 500).await.expect("lyrics");
    assert_eq!((count, total), (5, 42));
    assert_eq!(lines, ["a\thello world\t1000\x1eHello\x1f1000\x1eWorld"]);
}

#[tokio::test]
async fn the_lyrics_stay_on_disk_after_a_restart() {
    let _disk = DISK.lock().await;
    let mut a = test_app();
    let lines = vec![(Some(9000), "Hold on".to_string()), (None, String::new())];
    let lyrics = crate::api::Lyrics {
        synced: true,
        offset: 500,
        lines,
    };
    put(&mut a, "lyrics:e", vec![lyrics]);
    let save = a.save();
    let saved = |_: &App| super::load_pages("x").filter(|p| p.contains_key("lyrics:e"));
    drain(&mut a, save, |a| saved(a).is_some()).await;
    let pages = saved(&a).expect("saved pages");
    let page = &pages["lyrics:e"].page;
    let saved = page
        .downcast_ref::<Vec<crate::api::Lyrics>>()
        .expect("lyrics");
    assert_eq!((saved[0].synced, saved[0].offset), (true, 500));
    assert_eq!(
        saved[0].lines,
        [(Some(9000), "Hold on".into()), (None, String::new())]
    );
}

#[test]
fn lyrics_follow_the_position() {
    use crate::pages::{lyric_line, lyric_wait};
    let mut a = test_app();
    a.queue = songs("a").into();
    let _ = a.update(Message::Nav("lyrics".into()));
    let lines = [(1000, "a"), (1600, "b"), (4000, "c")];
    loaded(&mut a, "lyrics:a", sung(lines));
    let state = |a: &App| (lyric_line(a), lyric_wait(a));
    assert_eq!(state(&a), (0, Some(1008)));
    a.position = 1.0;
    assert_eq!(state(&a), (0, Some(609)));
    a.lyric = false;
    assert_eq!(lyric_line(&a), usize::MAX - 1);
    let _ = a.update(Message::Seek(1.6));
    assert_eq!(state(&a), (1, Some(2408)));
    let _ = a.update(Message::Nav("home".into()));
    assert_eq!(state(&a), (usize::MAX, Some(2408)));
    let _ = a.update(Message::Nav("lyrics".into()));
    a.position = 5.0;
    assert_eq!(state(&a), (2, None));
}

#[test]
fn invalid_lyric_times_do_not_start_a_timer() {
    let mut a = test_app();
    a.queue = songs("a").into();
    let _ = a.update(Message::Nav("lyrics".into()));
    let mut lyrics = sung([(1000, "Start"), (u64::MAX, "End")]);
    lyrics[0].offset = i64::MIN;
    loaded(&mut a, "lyrics:a", lyrics);
    assert_eq!(crate::pages::lyric_wait(&a), None);
    window_ui(&a).find("End").expect("plain lyrics");
}

#[tokio::test]
async fn the_lyrics_index_keeps_a_large_time_after_the_offset() {
    let lyrics = json!([{"offset": -1, "line": [{"start": i64::MAX, "value": "End"}]}]);
    let body = json!([{"id": "a", "lyrics": lyrics.to_string()}]);
    let url = serve(move |_| ("200 OK", body.to_string()));
    let s = server_app(url, true).session.expect("a session");
    let (lines, ..) = s.lyrics_page(0, 500).await.expect("lyrics");
    assert_eq!(lines, ["a\tend\t9223372036854775808\x1eEnd"]);
}

#[test]
fn a_lyrics_offset_keeps_the_last_line_synced() {
    let mut a = test_app();
    a.queue = songs("a").into();
    let _ = a.update(Message::Nav("lyrics".into()));
    let lines = [(1000, "a"), (59_500, "b")];
    loaded(&mut a, "lyrics:a", sung(lines));
    (a.cfg.settings.lyrics_offset, a.position) = (2.0, 3.5);
    assert_eq!(crate::pages::lyric_line(&a), 0);
}

#[test]
fn the_lyrics_of_a_new_song_start_at_the_top() {
    let mut a = test_app();
    a.queue = songs("ab").into();
    let _ = send(&mut a, [play_queue(0), Message::Nav("lyrics".into())]);
    let plain = crate::api::Lyrics {
        lines: (0..80).map(|n| (None, format!("Line {n}"))).collect(),
        ..Default::default()
    };
    loaded(&mut a, "lyrics:b", vec![plain]);
    a.at.set(3000.0);
    let _ = a.update(Message::Next(true));
    assert_eq!(a.at.get(), 0.0);
}

#[test]
fn lines_with_the_same_time_are_all_current() {
    use crate::pages::{lyric_line, lyric_wait};
    let mut a = test_app();
    (a.queue, a.panel) = (songs("a").into(), panel::PLAYING);
    let _ = a.update(Message::Nav("lyrics".into()));
    let lines = [(1000, "Sung one"), (1000, "Sung two"), (3000, "Next one")];
    loaded(&mut a, "lyrics:a", sung(lines));
    a.position = 1.5;
    assert_eq!((lyric_line(&a), lyric_wait(&a)), (0, Some(1509)));
    let _ = a.update(Message::Nav("home".into()));
    assert!(window_ui(&a).find("Sung one").is_ok());
}

#[test]
fn the_lyrics_follow_starts_again_after_full_screen() {
    use crate::pages::{LYRIC_OFF, lyric_line};
    let mut a = test_app();
    a.queue = songs("a").into();
    let _ = a.update(Message::Nav("lyrics".into()));
    loaded(&mut a, "lyrics:a", sung([(1000, "a"), (2000, "b")]));
    a.position = 2.5;
    assert_eq!(lyric_line(&a), 1);
    let _ = a.set_full(true);
    assert_eq!(lyric_line(&a), LYRIC_OFF);
    let _ = a.set_full(false);
    assert_eq!(lyric_line(&a), 1);
}

#[tokio::test]
async fn lyrics_search_finds_the_songs_with_the_words() {
    let _disk = DISK.lock().await;
    let url = serve(|head| {
        let lyric = |text: &str| {
            let lines = text.split('|').enumerate();
            let lines: Vec<_> = lines
                .map(|(n, line)| json!({"start": n * 1000 + 500, "value": line}))
                .collect();
            json!([{"offset": 500, "line": lines}]).to_string()
        };
        let plain = |text: &str| json!([{"line": [{"value": text}]}]).to_string();
        let pane = [
            (2000, "Wait"),
            (9000, "I told him, hold on and passed my phone to my son"),
        ];
        let pane = pane.map(|(start, value)| json!({"start": start, "value": value}));
        let pane = json!({"structuredLyrics": [{"synced": true, "offset": 500, "line": pane}]});
        let bridge = [
            (1000, "Rainbow bridge"),
            (3000, "Middle"),
            (9000, "Rainbow bridge"),
        ];
        let bridge = bridge.map(|(start, value)| json!({"start": start, "value": value}));
        let bridge = json!({"structuredLyrics": [{"synced": true, "line": bridge}]});
        let rows = match head.contains("_start=0") {
            _ if head.contains("getLyricsBySongId") => {
                let lyrics = either(head.contains("id=e"), pane, bridge);
                json!({"subsonic-response": {"status": "ok", "lyricsList": lyrics}})
            }
            true => json!([
                {"id": "a", "lyrics": lyric("Hello darkness,|my old friend|I've come")},
                {"id": "b", "lyrics": lyric("My dark friend\nLight")},
                {"id": "d", "lyrics": lyric("Friend, you are old|An old friend")},
                {"id": "e", "lyrics": plain("Wait\nI told him, \"Hold on,\" and passed my phone to my son")},
                {"id": "f", "lyrics": plain("Rainbow bridge\nMiddle\nRainbow bridge\nfalls down")},
                {"id": "c"}
            ]),
            false => json!([]),
        };
        ("200 OK", rows.to_string())
    });
    let mut a = server_app(url, true);
    a.cfg.settings.lyrics_search = true;
    let liked = with(song("b"), |v| v.play_count = 5);
    let index = (
        vec![],
        vec![],
        vec![song("a"), liked, song("c"), song("d"), song("e"), song("f")],
    );
    a.catalog = Some(Catalog::new("S\n\n".into(), index));
    let file = crate::api::cache_dir("lyrics");
    let _ = std::fs::remove_file(&file);
    let left = file.with_extension("part9");
    config::write(&left, b"a load that stopped at quit", false).expect("a part file");
    let t = a.load_lyrics();
    drain_all(&mut a, t, |a| a.lyrics.status.contains("ready")).await;
    assert_eq!(a.lyrics.status, "The lyrics of 5 songs are ready.");
    assert!(file.exists() && !left.exists());
    let show = |hit: &LyricHit| {
        let words = hit
            .words
            .iter()
            .map(|(word, hit)| either(*hit, format!("[{word}]"), word.clone()));
        words.collect::<Vec<_>>().join(" ")
    };
    for (words, found, lines) in [
        ("dark", "ba", "My [dark] friend, Hello [darkness,]"),
        (
            "darkness my old",
            "a",
            "Hello [darkness,] / [my] [old] friend",
        ),
        ("ness my", "a", "Hello [darkness,] / [my] old friend"),
        ("old hello", "a", "[Hello] darkness, / my [old] friend"),
        ("old friend", "ad", "my [old] [friend], An [old] [friend]"),
        (
            "hold on",
            "e",
            "I told him, [\"Hold] [on,\"] and passed my phone to my son",
        ),
        ("sun", "", ""),
    ] {
        let key = format!("words:{words}");
        let t = a.request(&key, 0);
        drain(&mut a, t, |a| a.pages.cache.contains_key(&key)).await;
        let (songs, shown) = a.data::<LyricHits>(&key).expect("lyrics hits");
        assert_eq!(ids(songs), found);
        assert_eq!(shown.iter().map(show).collect::<Vec<_>>().join(", "), lines);
    }
    let key = "words:old friend";
    let (found, shown) = a.data::<LyricHits>(key).expect("lyrics hits").clone();
    assert_eq!((&*found[1].id, shown[1].time), ("d", Some(1.0)));
    a.cfg.settings.lyrics_offset = 0.25;
    let _ = a.update(task(move |a| a.play_line(key, 1, true)));
    assert!(playing(&a) == "d" && a.position == 1.25 && a.route == "lyrics");
    let _ = a.update(Message::Nav("home".into()));
    server_mut(&mut a).ext = vec!["songLyrics".into()];
    let t = a.update(task(|a| a.play_line("words:hold on", 0, true)));
    drain(&mut a, Some(t), |a| a.route == "lyrics").await;
    assert!(playing(&a) == "e" && a.position == 8.75, "{}", a.position);
    assert!(a.pages.cache.contains_key("lyrics:e"));
    load(&mut a, "words:bridge falls").await;
    let _ = a.update(Message::Nav("search:bridge".into()));
    let t = a.update(task(|a| a.play_line("words:bridge falls", 0, true)));
    let _ = a.update(play(songs("x")));
    drain(&mut a, Some(t), |a| a.pages.cache.contains_key("lyrics:f")).await;
    assert!(playing(&a) == "x" && a.route == "search:bridge");
    let _ = a.update(task(|a| a.play_line("words:bridge falls", 0, true)));
    assert!(playing(&a) == "f" && a.position == 9.25, "{}", a.position);
    let data = (*a.catalog.as_ref().expect("an index").data).clone();
    a.catalog = Some(Catalog::new("\n\n".into(), data));
    let head = a.lyrics_head().expect("a lyrics head");
    let text = std::fs::read_to_string(&file).expect("the lyrics file");
    let (_, rest) = text.split_once('\n').expect("a head line");
    std::fs::write(&file, format!("{head}\n{rest}")).expect("a new head");
    load(&mut a, "words:light").await;
    let (found, _) = a.data::<LyricHits>("words:light").expect("lyrics hits");
    assert_eq!(ids(found), "b");
    a.catalog = index_of("T\n\n", songs("ab"));
    load(&mut a, "words:my").await;
    assert!(a.data::<LyricHits>("words:my").is_none());
    a.cfg.settings.lyrics_search = false;
    let t = a.load_lyrics();
    drain(&mut a, t, |_| false).await;
    assert!(!file.exists() && a.lyrics.status.is_empty());
}

#[tokio::test]
async fn a_cache_clear_loads_the_lyrics_again() {
    let _disk = DISK.lock().await;
    let url = serve(|head| {
        let lyrics = json!([{"line": [{"value": "Hello"}]}]).to_string();
        let rows = either(
            head.contains("_start=0"),
            json!([{"id": "a", "lyrics": lyrics}]),
            json!([]),
        );
        ("200 OK", rows.to_string())
    });
    let mut a = lyrics_app(url, "S\n\n", songs("a"));
    let t = a.load_lyrics();
    drain_all(&mut a, t, |a| a.lyrics.status.contains("ready")).await;
    let t = a.clear_cache();
    drain_all(&mut a, t, |_| false).await;
    load(&mut a, "words:hello").await;
    let (found, _) = a.data::<LyricHits>("words:hello").expect("lyrics hits");
    assert_eq!(ids(found), "a");
}

#[tokio::test]
async fn an_index_check_during_a_lyrics_load_does_not_start_it_again() {
    let _disk = DISK.lock().await;
    let loads = Arc::new(AtomicU32::new(0));
    let count = loads.clone();
    let url = serve(move |head| {
        let reply = match head {
            _ if head.contains("getScanStatus") => {
                std::thread::sleep(Duration::from_millis(300));
                let status = json!({"scanning": false, "lastScan": "L"});
                json!({"subsonic-response": {"status": "ok", "scanStatus": status}})
            }
            _ if head.contains("_sort=id") => {
                count.fetch_add(1, Relaxed);
                std::thread::sleep(Duration::from_millis(900));
                let lyrics = json!([{"line": [{"value": "Hold on"}]}]).to_string();
                json!([{"id": "a", "lyrics": lyrics}])
            }
            _ => json!([]),
        };
        ("200 OK", reply.to_string())
    });
    let mut a = lyrics_app(url, "L\n\n", songs("a"));
    let _ = std::fs::remove_file(crate::api::cache_dir("lyrics"));
    let t = Task::batch([a.load_lyrics(), a.check_index()].into_iter().flatten());
    drain_all(&mut a, t, |a| a.lyrics.status.contains("ready")).await;
    assert_eq!(loads.load(Relaxed), 1);
}

#[tokio::test]
async fn an_expired_session_during_the_lyrics_load_causes_a_new_login() {
    let _disk = DISK.lock().await;
    let url = serve(|_| ("401 Unauthorized", String::new()));
    let mut a = lyrics_app(url, "L\n\n", songs("a"));
    let _ = std::fs::remove_file(crate::api::cache_dir("lyrics"));
    let t = a.load_lyrics();
    drain_all(&mut a, t, |a| !a.lyrics.status.is_empty()).await;
    assert_eq!(a.renewal.keys, ["lib"]);
    assert!(a.index_due.is_some_and(|due| due <= Instant::now()));
}

#[test]
fn a_long_lyrics_word_wraps_in_the_column() {
    let mut a = test_app();
    a.queue = songs("a").into();
    let _ = a.update(Message::Nav("lyrics".into()));
    let word = "W".repeat(40);
    let line = json!([{"line": [{"value": word}, {"value": "after"}]}]);
    put(&mut a, "lyrics:a", item::<Vec<crate::api::Lyrics>>(line));
    let mut ui = window_ui(&a);
    let at = ui.find(word.as_str()).expect("the lyrics line").bounds();
    let size = a.cfg.settings.lyrics_size * 1.5;
    let lines = (width(&word, size, Bold) / at.width).ceil();
    assert!(at.height >= lines * size * 1.2 - 1.0, "{at:?} {lines}");
}

#[test]
fn a_long_word_wraps_in_the_lyrics_preview() {
    let mut a = test_app();
    (a.queue, a.panel) = (songs("a").into(), panel::PLAYING);
    let word = "W".repeat(40);
    let line = json!([{"line": [{"value": word}]}]);
    put(&mut a, "lyrics:a", item::<Vec<crate::api::Lyrics>>(line));
    let mut ui = window_ui(&a);
    let at = ui.find(word.as_str()).expect("the lyrics line").bounds();
    let full = width(&word, 24.0, Bold);
    let right = 16.0 + a.library_width() + a.pane_w() + 8.0 + a.right_w() - 32.0;
    assert!(
        at.height >= 2.0 * 24.0 * 1.3 - 1.0 && at.x + at.width <= right,
        "{at:?} {full} {right}"
    );
}

#[test]
fn the_lyrics_chip_asks_for_no_lyrics_before_they_are_ready() {
    for (indexed, loading) in [(false, false), (true, true), (true, false)] {
        let mut a = test_app();
        a.cfg.settings.lyrics_search = true;
        a.catalog = catalog(vec![], songs("ab")).filter(|_| indexed);
        a.lyrics.head = either(loading, "a lyrics load", "").into();
        let _ = a.update(Message::Nav("search:x".into()));
        let _ = a.show_tab(LYRICS_TAB);
        let asked = a.pages.is_loading("words:x");
        assert_eq!(asked, indexed && !loading, "{indexed} {loading}");
    }
}

#[tokio::test]
async fn the_current_lyric_line_stays_in_view_when_the_pane_changes() {
    use iced::advanced::widget::operation::Scrollable;
    use iced::{Rectangle, Vector, window::Event::RedrawRequested};
    #[derive(Default)]
    struct Seen(Option<(Rectangle, Rectangle, f32)>, Option<Rectangle>);
    impl Operation for Seen {
        fn traverse(&mut self, f: &mut dyn FnMut(&mut dyn Operation)) {
            f(self);
        }
        fn scrollable(
            &mut self,
            id: Option<&Id>,
            bounds: Rectangle,
            inner: Rectangle,
            at: Vector,
            _: &mut dyn Scrollable,
        ) {
            if id == Some(&Id::from(crate::view::SCROLL)) {
                self.0 = Some((bounds, inner, at.y));
            }
        }
        fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
            if id == Some(&Id::from("lyric")) {
                self.1 = Some(bounds);
            }
        }
    }
    let _input = INPUT.lock().await;
    let mut a = test_app();
    a.cfg.settings.smooth = false;
    a.queue = vec![with(song("a"), |v| v.duration = 600.0)].into();
    let _ = a.update(Message::Nav("lyrics".into()));
    let words = "Words of a long line that wraps in a narrow column of lyrics";
    let lines = (0..60).map(|n| (n * 5000, format!("{words} {n}")));
    loaded(&mut a, "lyrics:a", sung(lines));
    a.position = 200.5;
    let mut renderer = renderer().await;
    let (mut cache, size) = (Cache::default(), a.view_size());
    for panel in [0, panel::PLAYING] {
        if panel > 0 {
            let _ = a.update(Message::Panel(panel));
        }
        let view = a.view(window::Id::unique());
        let mut ui = UserInterface::build(view, size.into(), cache, &mut renderer);
        let redraw = iced::Event::Window(RedrawRequested(Instant::now()));
        let cursor = iced::mouse::Cursor::Unavailable;
        let (mut clipboard, mut messages) = (iced::advanced::clipboard::Null, Vec::new());
        let _ = ui.update(
            &[redraw],
            cursor,
            &mut renderer,
            &mut clipboard,
            &mut messages,
        );
        let mut seen = Seen::default();
        ui.operate(&renderer, &mut seen);
        let ((view, content, offset), line) = seen.0.zip(seen.1).expect("the current line");
        let target = line.y - content.y + line.height * 0.5 - view.height * 0.45;
        assert!((offset - target).abs() < 1.0, "{panel} {offset} {target}");
        cache = ui.into_cache();
    }
}

#[tokio::test]
async fn a_lyric_line_opens_the_lyrics_page_after_the_queue_question() {
    let mut a = player_app();
    let _ = a.update(Message::Play(songs("q"), 0, "t".into(), 0.0));
    a.cfg.settings.confirm_queue = true;
    let _ = a.update(Message::Nav("search:x".into()));
    let words = vec![("x".into(), true)];
    let hit = LyricHit {
        time: Some(2.0),
        copy: 0,
        words,
    };
    put(&mut a, "words:x", (songs("a"), vec![hit]));
    for answer in [Message::MenuClose, Message::Confirm] {
        assert_eq!((queue(&a), a.route.as_str()), ("q".into(), "search:x"));
        let _ = a.update(task(|a| a.play_line("words:x", 0, true)));
        assert!(matches!(a.modal, Some((_, modal::REPLACE_QUEUE))));
        let _ = a.update(answer);
    }
    assert_eq!(
        (playing(&a), a.route.as_str(), a.position),
        ("a", "lyrics", 2.0)
    );
}

#[tokio::test]
async fn an_index_check_after_the_lyrics_load_does_not_read_the_file_again() {
    let _disk = DISK.lock().await;
    let url = serve(|head| {
        let lyrics = json!([{"line": [{"value": "Hello"}]}]).to_string();
        let rows = either(
            head.contains("_start=0"),
            json!([{"id": "a", "lyrics": lyrics}]),
            json!([]),
        );
        ("200 OK", rows.to_string())
    });
    let mut a = lyrics_app(url, "S\n\n", songs("a"));
    let t = a.load_lyrics();
    drain_all(&mut a, t, |a| a.lyrics.status.contains("ready")).await;
    assert!(a.load_lyrics().is_none());
    a.catalog = index_of("T\n\n", songs("a"));
    assert!(a.load_lyrics().is_some());
}

#[tokio::test]
async fn a_click_on_a_lyric_line_plays_from_that_line() {
    let _input = INPUT.lock().await;
    let mut a = player_app();
    let _ = a.update(play(songs("a")));
    let _ = a.update(Message::Toggle);
    let _ = a.update(Message::Nav("lyrics".into()));
    let lines = [(1000, "First line"), (9000, "Second line")];
    loaded(&mut a, "lyrics:a", sung(lines));
    assert!(!a.playing);
    let mut ui = window_ui(&a);
    let (_, line) = text_with(&mut ui, "Second line");
    click_at(&mut ui, line.center());
    ui.into_messages().for_each(|m| drop(a.update(m)));
    assert!(a.playing && a.position == 9.0, "{}", a.position);
}

fn lyric_hits(a: &mut App, count: usize) {
    a.cfg.settings.lyrics_search = true;
    let _ = a.update(Message::Nav("search:x".into()));
    a.search.tab = LYRICS_TAB;
    put(a, "search:x", (vec![], vec![], songs("abc")) as Trio);
    let found: Vec<Song> = (0..count).map(|n| song(&format!("song{n:02}"))).collect();
    let hit = |n: usize| LyricHit {
        time: None,
        copy: 0,
        words: vec![("x ".repeat(1 + n % 4 * 60), true)],
    };
    put(
        a,
        "words:x",
        (found, (0..count).map(hit).collect::<Vec<_>>()),
    );
}

#[test]
fn select_all_on_the_lyrics_chip_selects_the_shown_songs() {
    let mut a = test_app();
    lyric_hits(&mut a, 3);
    let _ = a.update(key("C+A"));
    assert!(a.selection.is_in("words:x") && a.selection.rows == [0, 1, 2].into());
}

#[tokio::test]
async fn the_arrow_keys_keep_the_selected_lyric_result_in_view() {
    use iced::advanced::widget::operation::{Outcome, Scrollable};
    use iced::{Rectangle, Vector};
    struct Seen(String, Option<Rectangle>, Option<(Rectangle, f32)>);
    impl Operation for Seen {
        fn traverse(&mut self, f: &mut dyn FnMut(&mut dyn Operation)) {
            f(self);
        }
        fn scrollable(
            &mut self,
            id: Option<&Id>,
            view: Rectangle,
            _: Rectangle,
            at: Vector,
            _: &mut dyn Scrollable,
        ) {
            if id == Some(&crate::view::SCROLL.into()) {
                self.2 = Some((view, at.y));
            }
        }
        fn text(&mut self, _: Option<&Id>, bounds: Rectangle, text: &str) {
            self.1 = self.1.or((text == self.0).then_some(bounds));
        }
    }
    let mut a = test_app();
    lyric_hits(&mut a, 30);
    a.selection.pick("words:x".into(), 0, Modifiers::empty());
    let mut renderer = renderer().await;
    let (mut cache, size) = (Cache::default(), a.view_size());
    let presses = std::iter::repeat_n("ArrowDown", 29).chain(std::iter::repeat_n("ArrowUp", 29));
    for combo in presses {
        let task = a.update(key(combo));
        let view = a.view(window::Id::unique());
        let mut ui = UserInterface::build(view, size.into(), cache, &mut renderer);
        let mut actions = iced::futures::stream::iter(into_stream(task)).flatten();
        let mut out = Vec::new();
        while let Some(action) = actions.next().await {
            let mut op = match action {
                Action::Widget(op) => Some(op),
                Action::Output(m) => {
                    out.push(m);
                    None
                }
                _ => None,
            };
            while let Some(mut now) = op.take() {
                ui.operate(&renderer, now.as_mut());
                op = match now.finish() {
                    Outcome::Chain(next) => Some(next),
                    _ => None,
                };
            }
        }
        let row = a.selection.at.as_ref().expect("a selection").1;
        let mut seen = Seen(format!("song{row:02}"), None, None);
        ui.operate(&renderer, &mut seen);
        let (row, (view, at)) = (seen.1.expect("the row"), seen.2.expect("the page"));
        let top = row.y - at;
        assert!(
            top >= view.y && top + row.height <= view.y + view.height,
            "{combo} {row:?} {at} {view:?}"
        );
        cache = ui.into_cache();
        out.into_iter().for_each(|m| drop(a.handle(m)));
    }
}

#[tokio::test]
async fn a_lyric_line_plays_its_song_after_the_results_change() {
    let mut a = test_app();
    let hit = LyricHit {
        time: None,
        copy: 0,
        words: vec![],
    };
    let hits = |ids| (songs(ids), vec![hit.clone(); 2]);
    put(&mut a, "words:x", hits("ab"));
    let t = a.update(task(|a| a.play_line("words:x", 0, true)));
    put(&mut a, "words:x", hits("ba"));
    drain(&mut a, Some(t), |a| a.current_song().is_some()).await;
    assert_eq!(playing(&a), "a");
}

#[test]
fn new_lyrics_keep_the_selected_song_of_the_lyrics_chip() {
    let mut a = test_app();
    a.catalog = catalog(vec![], songs("ab"));
    lyric_hits(&mut a, 2);
    let (mut found, hits) = a.data::<LyricHits>("words:x").expect("the hits").clone();
    found.reverse();
    let _ = a.update(row_menu("words:x", 1));
    let _ = a.update(task(|a| a.lyrics_ready(2)));
    assert!(a.pages.is_loading("words:x") && a.selection.is_in("words:x"));
    loaded(&mut a, "words:x", (found, hits));
    assert_eq!(a.selection.at, Some(("words:x".into(), 0)));
}

#[tokio::test]
async fn the_nearest_copy_of_a_lyric_line_includes_the_offset() {
    let mut a = player_app();
    let mut lyrics = sung([(9000, "Again"), (13000, "Again")]);
    lyrics[0].offset = 5000;
    put(&mut a, "lyrics:a", lyrics);
    let hit = LyricHit {
        time: Some(8.0),
        copy: 0,
        words: vec![("Again".into(), true)],
    };
    put(&mut a, "words:again", (songs("a"), vec![hit]));
    let _ = a.update(task(|a| a.play_line("words:again", 0, true)));
    assert_eq!((playing(&a), a.position), ("a", 8.0));
}

#[tokio::test]
async fn a_lyrics_search_keeps_the_best_fifty_in_order() {
    let _disk = DISK.lock().await;
    let mut text = String::from("head\n");
    let songs = (0..54)
        .map(|i| {
            let id = format!("s{i}");
            let words = if i == 0 { "go and go" } else { "go go go" };
            text.push_str(&format!("{id}\t{words}\t1000\x1e{words}\n"));
            with(song(&id), |s| {
                s.play_count = match i {
                    0 => 99,
                    53 => 1,
                    _ => 0,
                }
            })
        })
        .collect();
    config::write(&crate::api::cache_dir("lyrics"), text.as_bytes(), false).expect("lyrics");
    let c = Catalog::new("head".into(), (vec![], vec![], songs));
    let (found, hits) =
        search_lyrics(&c.data, &c.songs_by_id, "head", "go go", || true).expect("hits");
    let expected = std::iter::once(53).chain(1..50).map(|i| format!("s{i}"));
    assert!(found.iter().map(|s| &*s.id).eq(expected));
    assert_eq!(hits.len(), 50);
    assert!(hits.iter().all(|hit| hit.words.iter().all(|w| w.1)));
}

#[tokio::test]
async fn an_old_lyrics_search_cannot_finish_a_new_search_for_the_same_words() {
    let _disk = DISK.lock().await;
    let mut a = lyrics_app("http://127.0.0.1:9".into(), "T\n\n", songs("a"));
    let head = a.lyrics_head().expect("lyrics header");
    let file = format!("{head}\na\thold on\t1000\x1eHold on\n");
    config::write(&crate::api::cache_dir("lyrics"), file.as_bytes(), false).expect("lyrics");
    let first = a.request("words:hold", 0);
    let other = a.request("words:hold on", 0);
    let last = a.request("words:hold", 0);
    drain(&mut a, first, |_| false).await;
    drain(&mut a, other, |_| false).await;
    assert!(a.pages.is_loading("words:hold"));
    assert!(!a.pages.is_loading("words:hold on"));
    assert!(a.data::<LyricHits>("words:hold").is_none());
    assert!(a.data::<LyricHits>("words:hold on").is_none());
    drain(&mut a, last, |_| false).await;
    assert_eq!(rows(&a, "words:hold"), "a");
    assert!(!a.pages.is_loading("words:hold"));
}

#[tokio::test]
async fn a_whole_lyric_line_comes_before_an_earlier_pair() {
    let _disk = DISK.lock().await;
    let file = b"head\na\thold on hold on hold on\t1000\x1eHold\x1f2000\x1eon\x1f3000\x1eHold on\x1f4000\x1eHold on\n";
    config::write(&crate::api::cache_dir("lyrics"), file, false).expect("lyrics");
    let c = Catalog::new("head".into(), (vec![], vec![], songs("a")));
    let (_, shown) =
        search_lyrics(&c.data, &c.songs_by_id, "head", "hold on", || true).expect("hits");
    assert_eq!((shown[0].time, shown[0].copy), (Some(3.0), 0));
}

#[tokio::test]
async fn lyrics_load_fetches_pages_after_the_first_in_parallel() {
    let _disk = DISK.lock().await;
    let starts = Arc::new(Mutex::new(Vec::new()));
    let log = starts.clone();
    let total = 1200usize;
    let url = serve_bytes(move |head| {
        let start: usize = head
            .split("_start=")
            .nth(1)
            .and_then(|s| s.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        let end: usize = head
            .split("_end=")
            .nth(1)
            .and_then(|s| s.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|n| n.parse().ok())
            .unwrap_or(start);
        log.lock().expect("log").push(start);
        let rows: Vec<Value> = (start..end.min(total))
            .map(|i| {
                let lyr = json!([{"line": [{"value": format!("word{i}")}]}]).to_string();
                json!({"id": format!("s{i}"), "lyrics": lyr})
            })
            .collect();
        (
            "200 OK\r\nX-Total-Count: 1200",
            "application/json",
            serde_json::to_vec(&rows).expect("json"),
        )
    });
    let all_songs: Vec<Song> = (0..total).map(|i| song(&format!("s{i}"))).collect();
    let mut a = lyrics_app(url, "P\n\n", all_songs);
    let _ = std::fs::remove_file(crate::api::cache_dir("lyrics"));
    let t = a.load_lyrics();
    drain_all(&mut a, t, |a| a.lyrics.status.contains("ready")).await;
    assert_eq!(a.lyrics.status, "The lyrics of 1200 songs are ready.");
    let mut got = starts.lock().expect("log").clone();
    got.sort_unstable();
    assert_eq!(got, vec![0, 500, 1000]);
}

#[tokio::test]
async fn revealing_the_first_lyric_search_row_clamps_scroll_offset_to_zero() {
    use iced::advanced::widget::operation::Outcome;
    let _input = INPUT.lock().await;
    let mut a = test_app();
    lyric_hits(&mut a, 30);
    a.selection.pick("words:x".into(), 1, Modifiers::empty());
    let task = a.handle(key("ArrowUp")).expect("a lyric reveal");
    let mut renderer = renderer().await;
    let (view, size) = (a.view(window::Id::unique()), a.view_size());
    let mut ui = UserInterface::build(view, size.into(), Cache::default(), &mut renderer);
    let mut op = None;
    let mut actions = into_stream(task).expect("a lyric reveal");
    while let Some(action) = actions.next().await {
        if let Action::Widget(w) = action {
            op = Some(w);
            break;
        }
    }
    let mut first = op.expect("lyric op");
    ui.operate(&renderer, first.as_mut());
    let Outcome::Chain(mut reveal) = first.finish() else {
        panic!("expected reveal chain");
    };
    let mut scrolled = Offset(200.0);
    let viewport = iced::Rectangle::new(iced::Point::new(0.0, 64.0), iced::Size::new(900.0, 600.0));
    let content = iced::Rectangle::new(iced::Point::new(0.0, 64.0), iced::Size::new(900.0, 3000.0));
    reveal.scrollable(
        Some(&crate::view::SCROLL.into()),
        viewport,
        content,
        iced::Vector::new(0.0, scrolled.0),
        &mut scrolled,
    );
    assert!(
        scrolled.0 >= 0.0,
        "scroll offset went negative: {}",
        scrolled.0
    );
}

#[tokio::test]
async fn lyrics_search_matches_naive_scan_across_progressive_queries_and_chunks() {
    use std::cmp::Reverse;
    let _disk = DISK.lock().await;
    let vocab = [
        "night sky glows bright",
        "under the night stars",
        "sky turns dark at night",
        "café lights shine",
        "silver rain falls on the night sky",
        "lonely road through the night",
        "bright morning sun",
    ];
    let mut text = String::from("diff-head\n");
    let mut all_songs = Vec::new();
    for i in 0..1_200usize {
        let id = format!("s{i:04}");
        let base = vocab[i % vocab.len()];
        let pad = "la ".repeat(20 + (i % 17));
        let folded = format!("{base} {pad}word{i}");
        let raw = format!("1000\x1e{base}\x1f2000\x1e{pad}word{i}");
        text.push_str(&format!("{id}\t{folded}\t{raw}\n"));
        all_songs.push(with(song(&id), |s| s.play_count = ((i * 37) % 113) as u32));
    }
    text.push_str("missing-id\tnight sky ghost\t500\x1eNight sky ghost\n");
    text.push_str("s0000\tnight sky duplicate\t900\x1eNight sky duplicate");
    assert!(text.len() > 140_000, "spans multiple 64 KiB chunks");
    config::write(&crate::api::cache_dir("lyrics"), text.as_bytes(), false).expect("lyrics");

    let naive = |songs: &[Song], by_id: &[u32], query: &str| {
        let words: Vec<&str> = query.split(' ').collect();
        let mut by_song: HashMap<usize, (u8, &str)> = HashMap::new();
        for line in text.split('\n').skip(1) {
            if line.is_empty() {
                continue;
            }
            let mut parts = line.splitn(3, '\t');
            let (id, folded) = (parts.next().expect("id"), parts.next().expect("folded"));
            let lines = parts.next().expect("lines");
            if words.iter().all(|w| folded.contains(w))
                && let Some(i) = song_at(songs, by_id, id)
            {
                let rank = u8::from(words.len() > 1 && !folded.contains(query));
                by_song
                    .entry(i)
                    .and_modify(|old| {
                        if rank <= old.0 {
                            *old = (rank, lines);
                        }
                    })
                    .or_insert((rank, lines));
            }
        }
        let mut ranked: Vec<_> = by_song
            .into_iter()
            .map(|(i, (rank, _))| (rank, Reverse(songs[i].play_count), i))
            .collect();
        ranked.sort_unstable();
        ranked.truncate(50);
        ranked
            .into_iter()
            .map(|(_, _, i)| songs[i].id.clone())
            .collect::<Vec<_>>()
    };

    let c = Catalog::new("diff-head".into(), (vec![], vec![], all_songs));
    let queries = [
        "a",
        "sky",
        "n",
        "ni",
        "nig",
        "nigh",
        "night",
        "night s",
        "night sk",
        "night sky",
        "sky night",
        "night",
        "café",
        "zzz",
        "zzzx",
        "word1199",
    ];
    for q in queries {
        let q = crate::api::fold(q);
        let (found, shown) =
            search_lyrics(&c.data, &c.songs_by_id, "diff-head", &q, || true).expect("search");
        let got_ids: Vec<_> = found.iter().map(|s| s.id.clone()).collect();
        assert_eq!(got_ids, naive(&c.data.2, &c.songs_by_id, &q), "query {q}");
        assert_eq!(found.len(), shown.len());
    }
    let checks = std::cell::Cell::new(0usize);
    let cancelled = search_lyrics(&c.data, &c.songs_by_id, "diff-head", "night", || {
        let n = checks.get() + 1;
        checks.set(n);
        n <= 3
    })
    .expect("cancelled");
    assert!(cancelled.0.is_empty());
    let (after, _) =
        search_lyrics(&c.data, &c.songs_by_id, "diff-head", "night sky", || true).expect("after");
    assert_eq!(
        after.iter().map(|s| s.id.clone()).collect::<Vec<_>>(),
        naive(&c.data.2, &c.songs_by_id, "night sky")
    );
    let mut updated = (*c.data).clone();
    updated.2[2].play_count = 99_999;
    let c2 = Catalog::new("diff-head".into(), updated);
    let (reranked, _) = search_lyrics(&c2.data, &c2.songs_by_id, "diff-head", "night sky", || true)
        .expect("reranked");
    assert_eq!(
        reranked.iter().map(|s| s.id.clone()).collect::<Vec<_>>(),
        naive(&c2.data.2, &c2.songs_by_id, "night sky")
    );
}

#[tokio::test]
async fn reset_clears_lyrics_cache_and_cancelled_lyrics_load_removes_part_file() {
    let _disk = DISK.lock().await;
    let file = crate::api::cache_dir("lyrics");
    config::write(&file, b"head\na\thello\t1000\x1eHello\n", false).expect("lyrics");
    let c = Catalog::new("head".into(), (vec![], vec![], songs("a")));
    let _ = search_lyrics(&c.data, &c.songs_by_id, "head", "hello", || true).expect("hits");
    assert!(super::lyrics::has_cache());
    let mut a = test_app();
    let _ = a.reset();
    assert!(!super::lyrics::has_cache());

    let gate = Arc::new(AtomicBool::new(false));
    let seen_second = Arc::new(AtomicBool::new(false));
    let (g, s2) = (gate.clone(), seen_second.clone());
    let url = serve_bytes(move |head| {
        let start: usize = head
            .split("_start=")
            .nth(1)
            .and_then(|s| s.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        if start > 0 {
            s2.store(true, Relaxed);
            while !g.load(Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let end = (start + 500).min(600);
        let rows: Vec<Value> = (start..end)
            .map(|i| {
                let lyr = json!([{"line": [{"value": format!("word{i}")}]}]).to_string();
                json!({"id": format!("s{i}"), "lyrics": lyr})
            })
            .collect();
        (
            "200 OK\r\nX-Total-Count: 600",
            "application/json",
            serde_json::to_vec(&rows).expect("json"),
        )
    });
    let _ = std::fs::remove_file(&file);
    let all: Vec<Song> = (0..600).map(|i| song(&format!("s{i}"))).collect();
    let mut a = lyrics_app(url, "C\n\n", all);
    let has_parts = || {
        std::fs::read_dir(crate::api::cache_dir(""))
            .into_iter()
            .flatten()
            .flatten()
            .any(|f| f.file_name().to_string_lossy().starts_with("lyrics.part"))
    };
    let mut actions = iced::futures::stream::SelectAll::new();
    actions.extend(a.load_lyrics().and_then(into_stream));
    let limit = Instant::now() + Duration::from_secs(5);
    while !seen_second.load(Relaxed) && Instant::now() < limit {
        if let Ok(Some(Action::Output(m))) =
            tokio::time::timeout(Duration::from_millis(20), actions.next()).await
        {
            actions.extend(a.handle(m).and_then(into_stream));
        }
    }
    assert!(seen_second.load(Relaxed) && has_parts());
    let _ = a.update(Message::LogOut);
    gate.store(true, Relaxed);
    while let Ok(Some(Action::Output(m))) =
        tokio::time::timeout(Duration::from_millis(200), actions.next()).await
    {
        let _ = a.handle(m);
    }
    drop(actions);
    assert!(
        !has_parts(),
        "orphan lyrics.part* file remained after logout"
    );
}

#[tokio::test]
async fn leaving_lyrics_tab_or_search_clears_cache_and_skips_catalog_search() {
    let _disk = DISK.lock().await;
    let file = crate::api::cache_dir("lyrics");
    config::write(&file, b"head\na\thello world\t1000\x1eHello world\n", false).expect("lyrics");
    let c = Catalog::new("head".into(), (vec![], vec![], songs("a")));
    let _ = search_lyrics(&c.data, &c.songs_by_id, "head", "hello", || true).expect("hits");
    assert!(super::lyrics::has_cache());

    let mut a = test_app();
    a.cfg.settings.lyrics_search = true;
    a.catalog = Some(Catalog::new("head".into(), (vec![], vec![], songs("a"))));
    let _ = a.update(Message::Nav("search:hello".into()));
    let _ = a.show_tab(LYRICS_TAB);
    assert!(super::lyrics::has_cache());
    let _ = a.show_tab(0);
    assert!(!super::lyrics::has_cache());

    let _ = search_lyrics(&c.data, &c.songs_by_id, "head", "hello", || true).expect("hits");
    let _ = a.show_tab(LYRICS_TAB);
    assert!(super::lyrics::has_cache());
    let _ = a.update(Message::Nav("home".into()));
    assert!(!super::lyrics::has_cache());

    a.pages.cache.clear();
    let _ = a.update(Message::Nav("search:dark".into()));
    let _ = a.show_tab(LYRICS_TAB);
    a.pages.cache.remove("search:moon");
    let _ = a.search("moon".into());
    assert!(!a.pages.cache.contains_key("search:moon"));
    assert!(a.pages.is_loading("words:moon"));
}

#[tokio::test]
async fn broad_lyrics_query_stops_caching_at_cap_and_returns_exact_hits() {
    let _disk = DISK.lock().await;
    let pad = "common ".repeat(40);
    let mut text = String::from("cap-head\n");
    let mut all_songs = Vec::new();
    for i in 0..2_500usize {
        let id = format!("s{i:04}");
        text.push_str(&format!("{id}\t{pad}row{i}\t1000\x1e{pad}row{i}\n"));
        all_songs.push(with(song(&id), |s| s.play_count = i as u32));
    }
    assert!(text.len() > 600_000, "exceeds CACHE_TEXT_CAP");
    config::write(&crate::api::cache_dir("lyrics"), text.as_bytes(), false).expect("lyrics");
    let c = Catalog::new("cap-head".into(), (vec![], vec![], all_songs));
    let (found, hits) =
        search_lyrics(&c.data, &c.songs_by_id, "cap-head", "common", || true).expect("broad hits");
    assert_eq!(found.len(), 50);
    assert_eq!(hits.len(), 50);
    assert_eq!(&*found[0].id, "s2499");
    let (narrow, _) =
        search_lyrics(&c.data, &c.songs_by_id, "cap-head", "row2499", || true).expect("narrow");
    assert_eq!(narrow.len(), 1);
    assert_eq!(&*narrow[0].id, "s2499");
}
