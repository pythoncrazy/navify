use super::*;

#[test]
fn replies_apply_once_and_only_to_the_original_session() {
    let session = Session::new(crate::api::Server::default());
    let mut app = App {
        session: Some(session.clone()),
        ..Default::default()
    };
    let change = |a: &mut App| {
        a.index += 1;
        Task::none()
    };
    let done = reply(session.clone(), change);
    let _ = app.handle(done.clone());
    let _ = app.handle(done);
    assert_eq!(app.index, 1);
    let late = reply(session.clone(), change);
    app.session = Some(Session::new(session.server));
    let _ = app.handle(late);
    assert_eq!(app.index, 1);
}

#[test]
fn compact_rows_and_recent_covers_follow_the_view() {
    let mut app = test_app();
    app.route = "songs".into();
    let song = |cover: &str| Song {
        id: cover.into(),
        cover: cover.into(),
        ..Default::default()
    };
    let songs = vec![song("c0"), song("")];
    put(&mut app, "songs", (songs, 2usize));
    let has = |a: &App, k: &str| {
        a.covers
            .frame
            .borrow()
            .iter()
            .any(|(id, z)| id == k && *z == 128)
    };
    drop(app.view());
    assert!(has(&app, "c0") && !has(&app, ""));
    let _ = app.handle(Message::Covers);
    drop(app.view());
    assert_eq!(*app.covers.frame.borrow(), app.covers.shown);
    app.cfg.settings.compact = true;
    drop(app.view());
    assert!(app.covers.frame.borrow().is_empty());
    app.cfg.settings.compact = false;
    app.route = "settings".into();
    app.panel = 2;
    app.recent_tab = true;
    app.recent.push(song("recent"));
    drop(app.view());
    assert!(has(&app, "recent"));
    app.recent[0].cover = "recent#1".into();
    drop(app.view());
    let _ = app.handle(Message::Covers);
    app.recent[0].cover = "recent#2".into();
    drop(app.view());
    let _ = app.handle(Message::Covers);
    assert!(app.covers.want.contains(&("recent#2".into(), 128)));
    app.recent
        .extend((1..50).map(|n| song(&format!("past{n}"))));
    drop(app.view());
    assert!(!has(&app, "past49"));
    app.queue_y = 2600.0;
    drop(app.view());
    assert!(has(&app, "past49") && !has(&app, "recent#2"));
}

#[test]
fn the_header_color_keeps_white_text_readable() {
    let color = |parts: &[(u32, [u8; 3])]| {
        let img = ::image::RgbImage::from_fn(64, 64, |x, _| {
            let part = parts.iter().find(|p| x < p.0).expect("a part");
            ::image::Rgb(part.1)
        });
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, ::image::ImageFormat::Png).unwrap();
        let file = std::path::Path::new("/dev/null/cover");
        let c = decode(png.into_inner().into(), "x", 64, None, file);
        c.unwrap().0.into_rgba8()
    };
    let (yellow, sky) = ([240, 184, 24], [136, 200, 232]);
    assert_eq!(
        color(&[(48, yellow), (64, [216, 48, 56])]),
        [216, 48, 56, 255]
    );
    assert_eq!(color(&[(36, yellow), (64, sky)]), [136, 200, 232, 255]);
    assert_eq!(color(&[(64, yellow)]), [240, 184, 24, 255]);
    use crate::theme::{DEEP, HEAD, limit, pale};
    let near = |c: Color, want: [u8; 3]| {
        let c = c.into_rgba8();
        let off = (0..3).map(|i| c[i].abs_diff(want[i])).max();
        assert!(off <= Some(2), "{c:?} is not {want:?}");
    };
    for (raw, low) in [
        ([232, 8, 16], [101, 0, 0]),
        ([8, 120, 176], [0, 51, 102]),
        ([40, 160, 72], [0, 61, 0]),
        ([88, 144, 144], [0, 59, 59]),
        ([32, 104, 168], [0, 49, 109]),
        ([83; 3], [53; 3]),
        ([48, 56, 40], [48, 56, 40]),
    ] {
        let c = Color::from_rgb8(raw[0], raw[1], raw[2]);
        near(limit(c, HEAD), raw);
        near(limit(c, DEEP), low);
    }
    near(limit(Color::WHITE, HEAD), [153; 3]);
    near(pale(Color::from_rgb8(8, 120, 176)), [143, 214, 255]);
}

#[test]
fn a_lyrics_line_wraps_into_lines_of_almost_equal_width() {
    let wrap = |s, px| crate::theme::balance(s, px, 32.0, iced::font::Weight::Bold);
    let (word, two) = (wrap("silver", 900.0), wrap("silver silver", 900.0));
    assert!(two > 2.0 * word && two < 2.3 * word, "{word} {two}");
    assert_eq!(wrap("silver silver silver silver", two * 1.6), two);
    assert_eq!(wrap("silver silver", word + 1.0), word);
}

#[test]
fn visible_covers_stay_in_memory_over_the_limit() {
    let mut c = Covers::default();
    let image = || image::Handle::from_rgba(1, 1, vec![0; 4]);
    c.shown = (0..5).map(|n| (format!("c{n}#x"), 300)).collect();
    for n in 0..5 {
        c.insert(format!("c{n}#x"), 300, (Color::BLACK, image(), 3 << 20));
    }
    assert!((0..5).all(|n| c.get(&format!("c{n}"), 300).is_some()));
    c.shown.clear();
    c.insert("next".into(), 300, (Color::BLACK, image(), 1));
    assert!(c.bytes <= COVER_CAP && c.get("next", 300).is_some());
}

fn put(a: &mut App, key: &str, v: impl Any + Send + Sync) {
    a.cache.insert(key.into(), (Instant::now(), Arc::new(v)));
}

fn loaded(a: &mut App, key: &str, v: impl Any + Send + Sync) {
    drop(a.update(Message::Loaded(key.into(), 0, Ok(Arc::new(v)))));
}

fn songs(ids: &str) -> Vec<Song> {
    let song = |id: char| Song {
        id: id.to_string().into(),
        ..Default::default()
    };
    ids.chars().map(song).collect()
}

fn ids<'a>(songs: impl IntoIterator<Item = &'a Song>) -> String {
    songs.into_iter().map(|s| &*s.id).collect()
}

fn playing(a: &App) -> &str {
    &a.current_song().expect("playing").id
}

fn test_app() -> App {
    let server = crate::api::Server {
        url: "http://127.0.0.1:9".into(),
        ..Default::default()
    };
    App {
        session: Some(Session::new(server)),
        ..Default::default()
    }
}

#[test]
fn album_previews_and_top_songs_keep_ties_in_catalog_order() {
    let mut a = test_app();
    let songs = (0..24)
        .map(|i| Song {
            id: i.to_string().into(),
            album_id: if i % 2 == 0 { "z" } else { "a" }.into(),
            artist_id: "x".into(),
            play_count: i % 3,
            disc: 2 - i % 4 / 2,
            track: 1,
            ..Default::default()
        })
        .collect();
    let album = Album {
        id: "z".into(),
        cover: "z#art".into(),
        ..Default::default()
    };
    a.catalog = Some(Catalog::new(String::new(), (vec![], vec![album], songs)));
    assert_eq!(a.cover_key("z"), "z#art");
    let page = a.seed("album:z").expect("preview");
    let (_, tracks) = page.downcast_ref::<(Album, Vec<Song>)>().expect("album");
    assert!(tracks.iter().map(|s| s.id.as_ref()).eq([
        "2", "6", "10", "14", "18", "22", "0", "4", "8", "12", "16", "20"
    ]));
    let top = a.local("top:x").expect("top");
    let top = top.downcast_ref::<Vec<Song>>().expect("tracks");
    assert!(
        top.iter()
            .map(|s| s.id.as_ref())
            .eq(["2", "5", "8", "11", "14", "17", "20", "23", "1", "4"])
    );
}

async fn drain(a: &mut App, t: Task<Message>, done: impl Fn(&App) -> bool) {
    use iced::futures::StreamExt;
    let mut s = iced_test::runtime::task::into_stream(t).expect("a stream");
    while let Some(x) = s.next().await {
        if let iced_test::runtime::Action::Output(m) = x {
            let _ = a.handle(m);
            if done(a) {
                break;
            }
        }
    }
}

#[tokio::test]
async fn a_canceled_edit_releases_the_playlist() {
    let mut a = test_app();
    let edit = |a: &mut App| a.change_rows("p".into(), vec!["s".into()], Vec::new());
    drop(edit(&mut a));
    let t = edit(&mut a);
    let finish = drain(&mut a, t, |a: &App| a.dirty.is_empty());
    tokio::time::timeout(Duration::from_secs(2), finish)
        .await
        .expect("playlist reply");
    assert!(a.dirty.is_empty());
    assert!(
        a.toast
            .is_some_and(|(_, text)| text.contains("earlier playlist change"))
    );
}

#[tokio::test]
async fn a_read_from_before_a_playlist_edit_cannot_replace_it() {
    let mut a = test_app();
    let key = "playlist:p";
    let _ = a.request(key, 0);
    let _ = a.change_rows("p".into(), vec!["s".into()], Vec::new());
    a.dirty.clear();
    loaded(&mut a, key, (Playlist::default(), Vec::<Song>::new()));
    assert!(!a.cache.contains_key(key));
    assert!(a.pending.contains("playlist:p#0"));
}

#[tokio::test]
async fn only_pending_queue_changes_need_a_save_before_playback() {
    let mut a = test_app();
    assert!(iced_test::runtime::task::into_stream(a.save_queue()).is_none());
    a.queue = vec![Song {
        id: "restored".into(),
        duration: 80.,
        ..Default::default()
    }]
    .into();
    let wait = a.update(Message::Seek(35.0));
    assert_eq!(a.position, 35.0);
    let old = a.save_queue();
    assert!(a.saving.timer.is_none());
    tokio::time::timeout(Duration::from_secs(1), drain(&mut a, wait, |_| false))
        .await
        .expect("the old timer stops");
    let _ = a.update(Message::Toggle);
    a.saving.dirty = false;
    let _ = a.update(Message::Next(false));
    assert!(iced_test::runtime::task::into_stream(a.save_queue()).is_some());
    let _ = a.q_clear();
    let clear = a.save_queue();
    *a.save_lock().lock().await = a.saving.seq;
    drain(&mut a, old, |_| false).await;
    assert!(a.toast.is_none() && a.saving.dirty);
    drain(&mut a, clear, |_| false).await;
    assert!(a.toast.is_none() && !a.saving.dirty);
    assert!(iced_test::runtime::task::into_stream(a.save_queue()).is_none());
}

#[tokio::test]
async fn failed_scrobbles_do_not_count() {
    let mut a = test_app();
    let song = Song {
        id: "a".into(),
        duration: 60.0,
        ..Default::default()
    };
    let _ = a.update(Message::Play(vec![song], 0, "t".into()));
    a.listening.heard = 60.0;
    let sent = a.listen(false);
    assert_eq!(a.plays["a"], 1);
    drain(&mut a, sent, |_| false).await;
    assert!(a.toast.is_some() && a.plays["a"] == 0);
}

#[tokio::test]
async fn liked_and_playlist_edits_keep_the_playing_snapshot() {
    let mut a = test_app();
    let song = |id: &str| Song {
        id: id.into(),
        title: id.into(),
        starred: true,
        duration: 15.0,
        ..Default::default()
    };
    let lib = Lib {
        songs: Arc::new(vec![song("b"), song("a")]),
        ..Default::default()
    };
    put(&mut a, "lib", lib);
    let _ = a.update(Message::Nav("liked".into()));
    let _ = a.update(Message::PlayAt("liked".into(), 1));
    assert!(std::ptr::eq(
        &a.queue[1],
        &a.data::<Lib>("lib").expect("library").songs[1]
    ));
    let duration = |a: &App| {
        drop(a.view());
        a.data::<Lib>("lib")
            .expect("library")
            .duration
            .get()
            .copied()
    };
    assert_eq!(duration(&a), Some(30.0));
    let _ = a.update(Message::Star(2, vec!["a".into()], false));
    assert_eq!(a.songs_of("liked").expect("liked").0.len(), 1);
    assert_eq!(duration(&a), Some(15.0));
    let _ = a.update(Message::Star(1, vec!["a".into()], true));
    assert_eq!(a.star_state(1, "a"), Some(true));
    assert_eq!(a.star_state(2, "a"), Some(false));
    assert_eq!(a.star_state(0, "a"), None);
    assert_eq!(playing(&a), "a");
    let key = "playlist:p";
    let p = Playlist {
        id: "p".into(),
        name: "Mix".into(),
        ..Default::default()
    };
    let page = (p, vec![song("b"), song("a"), song("b")]);
    put(&mut a, key, page);
    let _ = a.update(Message::Nav(key.into()));
    a.pl_sort = 1;
    let _ = a.update(Message::Noop);
    let _ = a.update(Message::PlayAt(key.into(), 2));
    let rows = a.songs_of(key).expect("playlist").0;
    assert!(std::ptr::eq(&a.queue[2], rows.at(2)));
    assert!(a.queue.is_row(2, &rows, 2) && !a.queue.is_row(2, &rows, 1));
    assert_eq!((a.index, a.source.as_str()), (2, "Mix"));
    let _ = a.update(Message::PlRemove(vec![(0, "b".into())]));
    assert_eq!(a.songs_of(key).expect("playlist").0.len(), 2);
    assert_eq!(ids(a.queue.iter()), "abb");
    let _ = a.update(Message::Queue(vec![song("x")], false));
    let _ = a.update(Message::QDel(1));
    assert_eq!(ids(a.queue.iter()), "abx");
    assert_eq!(playing(&a), "b");
    let _ = a.update(Message::PlayAt(key.into(), 1));
    let _ = a.update(Message::QDel(0));
    let rows = a.songs_of(key).expect("playlist").0;
    assert!(a.queue.is_row(0, &rows, 1) && !a.queue.is_row(0, &rows, 0));
    let mut q = Queue::from(vec![song("a"), song("b"), song("b")]);
    let saved = q.clone();
    q.insert(1, vec![song("x")]);
    q.remove(2);
    assert!(std::ptr::eq(&saved[2], &q[2]));
    assert_eq!(ids(q.iter()), "axb");
}

#[tokio::test]
async fn catalog_pages_share_tracks_and_keep_display_order() {
    let song = |id: &str, title: &str| Song {
        id: id.into(),
        title: title.into(),
        duration: 60.0,
        ..Default::default()
    };
    let mut a = test_app();
    let pl = Playlist {
        id: "p".into(),
        changed: "v1".into(),
        ..Default::default()
    };
    let lib = Lib {
        playlists: vec![pl],
        ..Default::default()
    };
    put(&mut a, "lib", lib);
    let entries = ["b", "a", "b"].map(Arc::from).into();
    let lists = Lists::from([("p".into(), ("v1".into(), entries))]);
    put(&mut a, "lists", lists);
    let songs = vec![song("a", "Z"), song("b", "A"), song("c", "A")];
    a.catalog = Some(Catalog::new("scan".into(), (vec![], vec![], songs)));
    let _ = a.update(Message::Nav("songs".into()));
    let first = a.songs_of("songs").expect("songs").0.at(0);
    let b = &a.catalog.as_ref().expect("catalog").data.2[1];
    assert!(std::ptr::eq(first, b));
    loaded(&mut a, "songs", (Vec::<Song>::new(), 0usize));
    let _ = a.update(Message::PlayAt("songs".into(), 1));
    assert_eq!(ids(a.queue.iter()), "bca");
    assert_eq!(playing(&a), "c");
    assert!(std::ptr::eq(
        &a.queue[1],
        &a.catalog.as_ref().expect("catalog").data.2[2]
    ));
    let saved = a.queue.clone();
    let _ = a.update(Message::Queue(vec![song("d", "D"), song("e", "E")], true));
    let _ = a.update(Message::QDel(2));
    assert_eq!(ids(a.queue.iter()), "bcea");
    assert_eq!(ids(saved.iter()), "bca");
    a.qmove = Some((3, 2));
    let _ = a.q_drop();
    assert_eq!(a.queue[2].id.as_ref(), "a");
    let _ = a.update(Message::QDel(0));
    assert_eq!(playing(&a), "c");
    a.cfg.settings.queue_skip = "A".into();
    let _ = a.update(Message::PlayAt("songs".into(), 2));
    assert_eq!(a.queue.len(), 1);
    assert_eq!(a.queue[0].id.as_ref(), "a");
    a.cfg.settings.queue_skip.clear();
    let _ = a.update(Message::PlayCtx("songs".into(), 0));
    assert_eq!(a.queue.len(), 3);
    let _ = a.update(Message::Nav("playlist:p".into()));
    let rows = a.songs_of("playlist:p").expect("playlist").0;
    assert_eq!(ids(rows.iter()), "bab");
    let key = "playlist:p";
    let old = a.cache[key].1.clone();
    let lib = a.data::<Lib>("lib").expect("library").clone();
    a.sel = Some((key.into(), 2));
    a.picked.insert(2);
    loaded(&mut a, "lib", lib.clone());
    assert!(Arc::ptr_eq(&old, &a.cache[key].1));
    assert!(a.picked.contains(&2));
    let mut changed = lib.clone();
    changed.playlists[0].changed = "v2".into();
    loaded(&mut a, "lib", changed);
    assert!(!a.cache.contains_key(key) && a.pending.contains("playlist:p#0"));
    assert!(a.picked.is_empty());
    a.pending.remove("playlist:p#0");
    a.asked.remove(key);
    loaded(&mut a, "lib", lib);
    let dest = Playlist {
        id: "dest".into(),
        ..Default::default()
    };
    a.edit::<Lib>("lib", |l| l.playlists.push(dest.clone()));
    let copy = || Message::AddCtx("playlist:p".into(), "dest".into());
    let _ = a.update(copy());
    let p = a.playlist("dest").expect("destination");
    assert_eq!((p.song_count, p.duration), (3, 180.0));
    let key = "playlist:dest";
    assert!(!a.cache.contains_key(key) && !a.dirty[key].reload);
    put(&mut a, key, (dest, Vec::<Song>::new()));
    let _ = a.update(copy());
    let rows = a.songs_of(key).expect("destination").0;
    assert_eq!(ids(rows.iter()), "bab");
    let old = a.cache["playlist:p"].1.clone();
    drop(a.refresh_pages(true));
    assert!(!Arc::ptr_eq(&old, &a.cache["playlist:p"].1));
    let _ = a.type_search("Z".into(), 1, false);
    assert_eq!(
        crate::pages::add_songs(&a)
            .next()
            .expect("local match")
            .id
            .as_ref(),
        "a"
    );
    assert!(!a.pending.contains("search:Z#0"));
    let _ = a.type_search("Z".into(), 0, false);
    assert_eq!(a.route, "search:Z");
    loaded(&mut a, "search:Z", Trio::default());
    let kept = a.data::<Trio>("search:Z").expect("local match kept");
    assert_eq!(kept.2.first().expect("a song").id.as_ref(), "a");
    let current = a.current_song().expect("playing").clone();
    let id = current.id.clone();
    a.starred.insert(id.clone(), false);
    let lib = Lib {
        songs: Arc::new(vec![current]),
        ..Default::default()
    };
    loaded(&mut a, "lib", lib);
    let track = a.current_song().expect("playing");
    assert!(a.is_starred(&id, track.starred));
    assert_eq!(a.star_state(1, &id), Some(false));
    assert!(std::ptr::eq(
        track,
        a.catalog
            .as_ref()
            .expect("catalog")
            .song(&id)
            .expect("song")
    ));
    loaded(&mut a, "lib", Lib::default());
    assert!(!a.is_starred(&id, true));
}

#[tokio::test]
async fn failed_likes_keep_library_order_and_ignore_stale_song_flags() {
    let mut a = test_app();
    let ids = ["a", "b", "c"];
    let liked = ids.map(|id| serde_json::json!({"id": id, "starred": true}));
    let lib: Lib = serde_json::from_value(
        serde_json::json!({"songs": liked, "artists": liked, "albums": liked}),
    )
    .expect("liked items");
    put(&mut a, "lib", lib);
    put(&mut a, "songs", (songs("bd"), 2usize));
    for m in [
        Message::Star(2, ["b", "d", "b"].map(Arc::from).into(), true),
        Message::Star(2, vec!["b".into()], false),
        Message::Star(1, vec!["b".into()], false),
        Message::Star(0, vec!["b".into()], false),
        Message::Star(2, ["a", "c"].map(Arc::from).into(), false),
        Message::Star(2, ids.map(Arc::from).into(), false),
    ] {
        a.toast = None;
        let t = a.update(m);
        drain(&mut a, t, |_| false).await;
        assert!(a.toast.is_some());
        let l = a.data::<Lib>("lib").expect("library");
        assert!(l.songs.iter().map(|x| x.id.as_ref()).eq(ids));
        assert!(l.albums.iter().map(|x| x.id.as_ref()).eq(ids));
        assert!(l.artists.iter().map(|x| &*x.id).eq(ids));
        assert!(a.is_starred("b", true) && !a.is_starred("d", false));
    }
    for (id, on) in [("d", true), ("b", false)] {
        let toggles = [on, !on].map(|on| a.update(Message::Star(2, vec![id.into()], on)));
        let rates = [3, 5].map(|n| a.update(Message::Rate(id.into(), n)));
        drain(
            &mut a,
            Task::batch(toggles.into_iter().chain(rates)),
            |_| false,
        )
        .await;
        assert_eq!(a.is_starred(id, !on), !on);
        assert!(a.ratings.is_empty() && a.busy.is_empty());
    }
}

fn playlist_app(rules: serde_json::Value) -> App {
    let mut a = test_app();
    let p = Playlist {
        id: "p".into(),
        name: "Mix".into(),
        ..Default::default()
    };
    let lib = Lib {
        playlists: vec![Playlist { rules, ..p.clone() }],
        ..Default::default()
    };
    let key = "playlist:p".to_string();
    put(&mut a, "lib", lib);
    put(&mut a, &key, (p, songs("abc")));
    let _ = a.nav(key);
    a
}

fn rows(a: &App) -> String {
    ids(a.songs_of("playlist:p").expect("playlist").0.iter())
}

#[tokio::test]
async fn smart_playlists_keep_their_songs() {
    for (rules, left) in [(serde_json::json!({"all": []}), "abc"), (().into(), "")] {
        let mut a = playlist_app(rules);
        let _ = a.update(Message::RowMenu("playlist:p".into(), 0));
        let kind = &a.menu.as_ref().expect("a menu").kind;
        assert_eq!(matches!(kind, MenuKind::Song(_, Some(_))), left.is_empty());
        let _ = a.update(Message::MenuClose);
        let _ = a.update(Message::SelectAll);
        let _ = a.update(Message::DeleteSel);
        assert_eq!(rows(&a), left);
    }
    let mut a = playlist_app(().into());
    let _ = a.update(Message::RowMenu("playlist:p".into(), 1));
    let menu = a.menu.take().expect("a menu").kind;
    a.edit::<(Playlist, Vec<Song>)>("playlist:p", |p| drop(p.1.remove(0)));
    let MenuKind::Song(_, Some((_, remove))) = menu else {
        panic!("no remove item");
    };
    let _ = a.update(remove);
    assert_eq!(rows(&a), "bc");
}

#[tokio::test]
async fn failed_playlist_changes_keep_the_library() {
    for m in [
        Message::PlDel("p".into()),
        Message::Edit("p".into(), "New".into(), String::new(), true),
        Message::Edit("p".into(), " ".into(), String::new(), true),
        Message::PlRemove(vec![(0, "a".into())]),
        Message::PlAdd("p".into(), vec!["d".into()]),
    ] {
        let mut a = playlist_app(().into());
        let t = a.update(m);
        drain(&mut a, t, |a| a.writes == 0).await;
        let l = a.data::<Lib>("lib").expect("the library");
        assert!(l.playlists.iter().map(|p| p.name.as_str()).eq(["Mix"]));
        assert_eq!(rows(&a), "abc");
    }
}

#[tokio::test]
async fn stations_have_no_restart_and_no_place_in_playlists() {
    let mut a = test_app();
    let mut v = songs("ab");
    v[1].url = "http://127.0.0.1:9/radio".into();
    let _ = a.update(Message::Play(v, 1, String::new()));
    a.position = 9.0;
    let _ = a.update(Message::Prev);
    assert_eq!(playing(&a), "a");
    assert_eq!(ids(crate::pages::add_songs(&a)), "a");
}

#[tokio::test]
async fn a_library_load_keeps_unchanged_playlists_without_an_index() {
    let mut a = test_app();
    let key = "playlist:p";
    let page = |changed: &str| {
        let p = Playlist {
            id: "p".into(),
            changed: changed.into(),
            ..Default::default()
        };
        (p, vec![Song::default()])
    };
    let load = |a: &mut App, changed: &str| {
        let lib = Lib {
            playlists: vec![page(changed).0],
            ..Default::default()
        };
        loaded(a, "lib", lib);
    };
    for (changed, again) in [("v1", false), ("", true)] {
        put(&mut a, key, page(changed));
        let _ = a.update(Message::Nav(key.into()));
        load(&mut a, changed);
        assert!(a.cache.contains_key(key), "{changed}");
        assert_eq!(a.pending.remove("playlist:p#0"), again);
        load(&mut a, "v2");
        assert!(!a.cache.contains_key(key) && a.pending.remove("playlist:p#0"));
    }
}

#[test]
fn blocking_work_at_quit_does_not_panic() {
    use iced::futures::FutureExt;
    let rt = tokio::runtime::Runtime::new().expect("a runtime");
    let handle = rt.handle().clone();
    rt.shutdown_background();
    let _runtime = handle.enter();
    assert!(off(|| ()).now_or_never().is_none());
}

#[tokio::test]
async fn the_sleep_timer_stops_playback() {
    let mut a = test_app();
    let _ = a.update(Message::Play(songs("abc"), 0, String::new()));
    let old = a.sleep(Some(1));
    let stop = a.sleep(Some(2));
    drain(&mut a, old, |_| false).await;
    assert!(a.playing, "The old timer stopped playback.");
    drain(&mut a, stop, |_| false).await;
    assert!(!a.playing && a.loaded && a.sleep.is_none());
    let _ = a.update(Message::Toggle);
    let _ = a.sleep(Some(0));
    let n = a.player.as_ref().map_or(0, |p| p.plays());
    let _ = a.audio_event(n, navify_audio::Event::Ended);
    assert!(!a.playing && a.sleep.is_none());
    assert_eq!((playing(&a), a.position), ("b", 0.0));
    let _ = a.update(Message::Toggle);
    assert!(a.playing);
}

#[tokio::test]
async fn a_removed_song_does_not_play_after_a_late_start_event() {
    let mut a = test_app();
    let _ = a.update(Message::Play(songs("abc"), 0, String::new()));
    let _ = a.update(Message::QDel(1));
    let n = a.player.as_ref().map_or(0, |p| p.plays());
    let _ = a.audio_event(n, navify_audio::Event::Started("b".into()));
    assert_eq!(playing(&a), "c");
}

#[tokio::test]
async fn an_album_from_the_index_stays_after_a_failed_load() {
    let mut a = test_app();
    let album = serde_json::json!([{"id": "x", "name": "X"}]);
    let songs = serde_json::json!([{"id": "s", "albumId": "x"}]);
    let parse = crate::api::parse::<Vec<Song>>(songs);
    let data = (
        Vec::new(),
        crate::api::parse(album).expect("albums"),
        parse.expect("songs"),
    );
    a.catalog = Some(Catalog::new(String::new(), data));
    let _ = a.nav("album:x".into());
    let _ = a.update(Message::Loaded("album:x".into(), 0, Err("down".into())));
    let page = a.data::<(Album, Vec<Song>)>("album:x");
    assert!(page.is_some_and(|p| p.1.len() == 1) && a.toast.is_some());
}

#[tokio::test]
async fn a_restored_queue_waits_for_the_last_save() {
    use std::io::{Read, Write};
    let srv = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let mut a = test_app();
    let url = format!("http://{}", srv.local_addr().expect("address"));
    let server = crate::api::Server {
        id: "x".into(),
        url,
        ..Default::default()
    };
    a.cfg.servers = vec![server.clone()];
    a.session = Some(Session::new(server));
    let saved = Arc::new(AtomicBool::new(false));
    std::thread::spawn(move || {
        for s in srv.incoming() {
            let (mut s, saved) = (s.expect("client"), saved.clone());
            std::thread::spawn(move || {
                let mut buf = [0; 4096];
                let n = s.read(&mut buf).expect("request");
                let head = String::from_utf8_lossy(&buf[..n]);
                if head.contains("savePlayQueue") {
                    std::thread::sleep(Duration::from_millis(300));
                    saved.store(true, Relaxed);
                }
                let id = ["old", "new"][usize::from(saved.load(Relaxed))];
                let body = format!(
                    r#"{{"subsonic-response":{{"status":"ok","playQueue":{{"entry":[{{"id":"{id}"}}],"current":"{id}"}}}}}}"#
                );
                let n = body.len();
                let head = "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json";
                write!(s, "{head}\r\nContent-Length: {n}\r\n\r\n{body}").expect("reply");
            });
        }
    });
    let song = Song {
        id: "new".into(),
        ..Default::default()
    };
    a.queue = vec![song].into();
    a.saving.dirty = true;
    let t = a.update(Message::UseServer("x".into()));
    let work = drain(&mut a, t, |a| !a.queue.is_empty());
    tokio::time::timeout(Duration::from_secs(5), work)
        .await
        .expect("a queue");
    assert_eq!(&*a.queue[0].id, "new");
}

#[tokio::test]
async fn an_expired_session_during_play_causes_a_new_login() {
    use std::io::{Read, Write};
    let srv = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let mut a = test_app();
    a.session = Some(Session::new(crate::api::Server {
        url: format!("http://{}", srv.local_addr().expect("address")),
        native: true,
        ..Default::default()
    }));
    std::thread::spawn(move || {
        for s in srv.incoming() {
            let mut s = s.expect("client");
            let _ = s.read(&mut [0; 4096]).expect("request");
            let head = "HTTP/1.1 401 Unauthorized\r\nConnection: close";
            write!(s, "{head}\r\nContent-Length: 0\r\n\r\n").expect("reply");
        }
    });
    a.route = "songs:frequent".into();
    let then = |_: &mut App, _, _| Task::none();
    let t = a.load_songs(a.route.clone(), true, "", "Could not play.", then);
    let work = drain(&mut a, t, |a| a.toast.is_some());
    tokio::time::timeout(Duration::from_secs(5), work)
        .await
        .expect("a reply");
    assert_eq!(a.renewal.keys, ["songs:frequent"]);
}
