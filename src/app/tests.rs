use std::io::{Read, Write};
use std::net::TcpListener;

use serde_json::{Value, json};

use super::*;
use crate::api::{Server, parse};
use crate::pages::banner;

const MIX: &str = "playlist:p";

fn song(id: &str) -> Song {
    Song {
        id: id.into(),
        title: id.into(),
        duration: 60.0,
        ..Default::default()
    }
}

fn item<T: crate::api::Data>(value: serde_json::Value) -> T {
    parse(value).expect("an item")
}

fn songs(ids: &str) -> Vec<Song> {
    ids.chars().map(|id| song(&id.to_string())).collect()
}

fn ids<'a>(songs: impl IntoIterator<Item = &'a Song>) -> String {
    songs.into_iter().map(|s| &*s.id).collect()
}

fn playlist(id: &str, changed: &str) -> Playlist {
    Playlist {
        id: id.into(),
        name: "Mix".into(),
        changed: changed.into(),
        ..Default::default()
    }
}

fn lib(playlists: Vec<Playlist>, songs: Vec<Song>) -> Lib {
    Lib {
        playlists,
        songs: Arc::new(songs),
        ..Default::default()
    }
}

fn albums(ids: std::ops::Range<usize>) -> Vec<Album> {
    item(ids.map(|id| json!({"id": id.to_string()})).collect())
}

fn catalog(albums: Vec<Album>, songs: Vec<Song>) -> Option<Catalog> {
    Some(Catalog::new("scan".into(), (vec![], albums, songs)))
}

static DISK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static INPUT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn test_app() -> App {
    server_app("http://127.0.0.1:9".into(), false)
}

fn player_app() -> App {
    App {
        session: test_app().session,
        cfg: Config::default(),
        shuffle: None,
        repeat: 0,
        ..App::new()
    }
}

fn server_app(url: String, native: bool) -> App {
    let server = Server {
        id: "x".into(),
        url,
        native,
        ..Default::default()
    };
    App {
        session: Some(Session::new(server)),
        ..Default::default()
    }
}

fn put(a: &mut App, key: &str, page: impl Any + Send + Sync) {
    a.cache.insert(key.into(), (Instant::now(), Arc::new(page)));
}

fn loaded(a: &mut App, key: &str, page: impl Any + Send + Sync) {
    loaded_at(a, key, 0, page);
}

fn loaded_at(a: &mut App, key: &str, offset: usize, page: impl Any + Send + Sync) {
    drop(a.update(Message::Loaded(key.into(), offset, Ok(Arc::new(page)))));
}

fn send<const N: usize>(a: &mut App, messages: [Message; N]) -> &App {
    messages.into_iter().for_each(|m| drop(a.update(m)));
    a
}

fn star(kind: usize, ids: &[&str], on: bool) -> Message {
    Message::Star(kind, ids.iter().map(|&id| id.into()).collect(), on)
}

fn key(combo: &str) -> Message {
    Message::Key(combo.into(), false)
}

fn playing(a: &App) -> &str {
    &a.current_song().expect("playing").id
}

fn queue(a: &App) -> String {
    ids(a.queue.iter())
}

fn rows(a: &App, key: &str) -> String {
    ids(a.songs_of(key).expect("a song list").0.iter())
}

fn cover(bytes: usize) -> Decoded {
    let image = image::Handle::from_rgba(1, 1, vec![0; 4]);
    (Some(Color::BLACK), image, bytes)
}

fn is_empty(task: Effect) -> bool {
    task.is_none_or(|task| iced_test::runtime::task::into_stream(task).is_none())
}

async fn drain(a: &mut App, task: impl Into<Effect>, done: impl Fn(&App) -> bool) {
    use iced::futures::StreamExt;
    use iced_test::runtime::{Action, task::into_stream};
    let mut actions = into_stream(task.into().expect("a task")).expect("a stream");
    let run = async {
        while let Some(action) = actions.next().await {
            if let Action::Output(m) = action {
                let _ = a.handle(m);
                if done(a) {
                    break;
                }
            }
        }
    };
    let limit = Duration::from_secs(5);
    tokio::time::timeout(limit, run).await.expect("a reply");
}

async fn drain_all(a: &mut App, task: impl Into<Effect>, done: impl Fn(&App) -> bool) {
    use iced::futures::{StreamExt, stream::SelectAll};
    use iced_test::runtime::{Action, task::into_stream};
    let mut actions = SelectAll::new();
    actions.extend(into_stream(task.into().expect("a task")));
    let run = async {
        while let Some(action) = actions.next().await {
            if let Action::Output(m) = action {
                actions.extend(a.handle(m).and_then(into_stream));
                if done(a) {
                    break;
                }
            }
        }
    };
    let limit = Duration::from_secs(5);
    tokio::time::timeout(limit, run).await.expect("a reply");
}

fn serve(reply: impl Fn(&str) -> (&'static str, String) + Send + Clone + 'static) -> String {
    serve_bytes(move |head| {
        let (status, body) = reply(head);
        (status, "application/json", body.into_bytes())
    })
}

fn serve_bytes(
    reply: impl Fn(&str) -> (&'static str, &'static str, Vec<u8>) + Send + Clone + 'static,
) -> String {
    let server = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", server.local_addr().expect("address"));
    std::thread::spawn(move || {
        for client in server.incoming() {
            let (mut client, reply) = (client.expect("client"), reply.clone());
            std::thread::spawn(move || {
                let mut head = [0; 4096];
                let n = client.read(&mut head).expect("request");
                let (status, kind, body) = reply(&String::from_utf8_lossy(&head[..n]));
                let n = body.len();
                let head = format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {n}");
                write!(client, "{head}\r\nContent-Type: {kind}\r\n\r\n").expect("reply");
                client.write_all(&body).expect("reply");
            });
        }
    });
    url
}

#[test]
fn replies_apply_once_and_only_to_the_original_session() {
    let mut app = test_app();
    let session = app.session.clone().expect("a session");
    let change = |a: &mut App| {
        a.index += 1;
        None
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
fn the_now_playing_panel_asks_for_the_wide_artist_photo() {
    let mut a = test_app();
    a.queue = vec![Song {
        artist_id: "ar".into(),
        ..song("a")
    }]
    .into();
    a.panel = panel::PLAYING;
    drop(a.view(iced::window::Id::unique()));
    let frame = a.covers.frame.borrow();
    assert!(
        frame.iter().any(|(id, _)| id.starts_with("w:")),
        "{frame:?}"
    );
}

#[test]
fn the_cover_prune_keeps_the_thumbnails() {
    use std::time::{Duration, SystemTime};
    let dir = crate::config::dir("cache").join("prune");
    let server = dir.join("x");
    std::fs::create_dir_all(&server).expect("a folder");
    let old = SystemTime::now() - Duration::from_secs(86400);
    for (name, age) in [("al-1-192", old), ("al-2-640", SystemTime::now())] {
        let file = std::fs::File::create(server.join(name)).expect("a file");
        file.set_len(1000)
            .and_then(|()| file.set_modified(age))
            .expect("a size");
    }
    crate::api::prune(crate::api::cache_files(&dir), 1500);
    let left = std::fs::read_dir(&server).expect("files").count();
    let thumb = server.join("al-1-192").exists();
    std::fs::remove_dir_all(&dir).expect("removed");
    assert!(thumb && left == 1);
}

#[test]
fn the_cover_prune_removes_only_covers() {
    use std::time::{Duration, SystemTime};
    let dir = crate::config::dir("cache").join("prune-colors");
    let server = dir.join("x");
    std::fs::create_dir_all(&server).expect("a folder");
    let old = SystemTime::now() - Duration::from_secs(86400);
    for (name, age) in [
        ("colors", old),
        ("notes-x", old),
        ("al-2-640", SystemTime::now()),
    ] {
        let file = std::fs::File::create(server.join(name)).expect("a file");
        file.set_len(1000)
            .and_then(|()| file.set_modified(age))
            .expect("a size");
    }
    crate::api::prune(crate::api::cache_files(&dir), 500);
    let left = ["colors", "notes-x", "al-2-640"].map(|name| server.join(name).exists());
    std::fs::remove_dir_all(&dir).expect("removed");
    assert_eq!(left, [true, true, false]);
}

#[test]
fn compact_rows_and_recent_covers_follow_the_view() {
    let mut app = test_app();
    app.route = "songs".into();
    let song = |cover: &str| Song {
        cover: cover.into(),
        ..song(cover)
    };
    put(&mut app, "songs", (vec![song("c0"), song("")], 2usize));
    let draw = |app: &App| {
        drop(app.view(iced::window::Id::unique()));
        app.covers.frame.borrow().clone()
    };
    let has = |app: &App, id: &str| draw(app).contains(&(id.into(), 128));
    assert!(has(&app, "c0") && !has(&app, ""));
    let _ = app.show_covers();
    assert_eq!(draw(&app), app.covers.shown);
    app.cfg.settings.compact = true;
    assert!(draw(&app).is_empty());
    app.cfg.settings.compact = false;
    app.route = "settings".into();
    (app.panel, app.recent_tab) = (panel::QUEUE, true);
    app.recent.push(song("recent"));
    assert!(has(&app, "recent"));
    for id in ["recent#1", "recent#2"] {
        app.recent[0].cover = id.into();
        drop(app.view(iced::window::Id::unique()));
        let _ = app.show_covers();
    }
    assert!(app.covers.want.contains(&("recent#2".into(), 128)));
    let past = (1..50).map(|n| song(&format!("past{n}")));
    app.recent.extend(past);
    assert!(!has(&app, "past49"));
    app.queue_y[0].set(2600.0);
    assert!(has(&app, "recent#2"));
    app.queue_y[1].set(2600.0);
    assert!(has(&app, "past49") && !has(&app, "recent#2"));
}

#[test]
fn the_header_color_keeps_white_text_readable() {
    use crate::theme::{HEAD, deep, limit, pale};
    use ::image::{ImageFormat, Rgb, RgbImage};
    let paint = |parts: &[(u32, [u8; 3])], size| {
        let part = |x| parts.iter().find(|part| x < part.0).expect("a part").1;
        let img = RgbImage::from_fn(64, 64, |x, _| Rgb(part(x)));
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, ImageFormat::Png).expect("a PNG");
        let file = std::path::Path::new("/dev/null/cover");
        let cover = decode(png.into_inner().into(), "x", size, None, file);
        cover.expect("a cover").0.map(Color::into_rgba8)
    };
    assert_eq!(paint(&[(64, [8, 120, 176])], 300), None);
    let color = |parts: &[_]| paint(parts, 640).expect("a color");
    let (yellow, sky, red) = ([240, 184, 24], [136, 200, 232], [216, 48, 56]);
    assert_eq!(color(&[(48, yellow), (64, red)]), [240, 184, 24, 255]);
    assert_eq!(color(&[(36, yellow), (64, sky)]), [136, 200, 232, 255]);
    assert_eq!(color(&[(64, yellow)]), [240, 184, 24, 255]);
    let (skin, blue, dark) = ([200, 144, 120], [8, 120, 176], [24, 40, 48]);
    assert_eq!(color(&[(60, skin), (64, blue)]), [8, 120, 176, 255]);
    assert_eq!(color(&[(60, dark), (64, red)]), [216, 48, 56, 255]);
    assert_eq!(color(&[(64, [56; 3])]), [83, 83, 83, 255]);
    assert_eq!(color(&[(64, [0; 3])]), [83, 83, 83, 255]);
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
        near(deep(c), low);
    }
    near(limit(Color::WHITE, HEAD), [153; 3]);
    near(pale(Color::from_rgb8(8, 120, 176)), [143, 214, 255]);
}

#[test]
fn a_scaled_cover_keeps_only_its_compressed_bytes() {
    use ::image::{ImageFormat, Rgb, RgbImage};
    let img = RgbImage::from_fn(400, 400, |x, y| Rgb([x as u8, y as u8, 99]));
    let mut png = std::io::Cursor::new(Vec::new());
    img.write_to(&mut png, ImageFormat::Png).expect("a PNG");
    let raw = bytes::Bytes::from(png.into_inner());
    let file = config::dir("cache").join("scaled");
    for _ in 0..2 {
        let _ = std::fs::remove_file(&file);
        let (_, image, bytes) = decode(raw.clone(), "x", 192, None, &file).expect("a cover");
        assert!(matches!(image, image::Handle::Bytes(..)) && bytes < 192 * 192);
        assert_eq!(
            std::fs::metadata(&file).expect("a file").len(),
            bytes as u64
        );
    }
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
fn the_text_width_memo_keeps_at_most_two_generations() {
    let width = |n| crate::theme::width(&format!("song {n}"), 14.0, iced::font::Weight::Normal);
    let first = width(0);
    (1..5000).for_each(|n| _ = width(n));
    assert!(crate::theme::shaped() <= 2048, "{}", crate::theme::shaped());
    assert_eq!(width(0), first);
}

#[test]
fn a_lyrics_line_with_a_line_break_after_accents_has_a_width() {
    let wrap = |s, px| crate::theme::balance(s, px, 32.0, iced::font::Weight::Bold);
    let (one, two) = (wrap("été", 900.0), wrap("été\rab", 900.0));
    assert!(two > one && two <= 901.0, "{one} {two}");
}

#[test]
fn a_title_with_a_paragraph_mark_before_hebrew_has_a_width() {
    let song: Song = item(json!({"id": "1", "title": "a\u{85}\u{5d0}", "album": "b\u{1e}\u{5d1}"}));
    let width = |s: &str| crate::theme::balance(s, 900.0, 32.0, iced::font::Weight::Bold);
    assert!(width(&song.title) > 1.0 && width(&song.album) > 1.0);
}

#[tokio::test]
async fn embedded_lyrics_with_a_paragraph_mark_before_hebrew_have_a_width() {
    let lyrics = r#"[{"line": [{"start": 0, "value": "a\u2029\u05d0"}]}]"#;
    let url = serve(move |_| ("200 OK", json!([{"id": "a", "lyrics": lyrics}]).to_string()));
    let s = server_app(url, true).session.expect("a session");
    let (lines, ..) = s.lyrics_page(0, 500).await.expect("lyrics");
    let line = lines[0].rsplit('\x1e').next().expect("a line");
    assert!(crate::theme::balance(line, 900.0, 32.0, iced::font::Weight::Bold) > 1.0);
}

#[test]
fn visible_covers_stay_in_memory_over_the_limit() {
    let mut c = Covers::default();
    c.shown = (0..5).map(|n| (format!("c{n}#x"), 300)).collect();
    for (id, size) in c.shown.clone() {
        c.insert(id, size, cover(3 << 20));
    }
    assert!((0..5).all(|n| c.get(&format!("c{n}"), 300).is_some()));
    c.shown.clear();
    c.insert("next".into(), 300, cover(1));
    assert!(c.bytes() <= COVER_CAP && c.get("next", 300).is_some());
}

#[test]
fn album_previews_and_top_songs_keep_ties_in_catalog_order() {
    let mut a = test_app();
    let songs = (0..24).map(|i| Song {
        album_id: if i % 2 == 0 { "z" } else { "a" }.into(),
        artist_id: "x".into(),
        play_count: i % 3,
        disc: 2 - i % 4 / 2,
        track: 1,
        ..song(&format!("{i} "))
    });
    let album = json!([{"id": "z", "coverArt": "z#art"}]);
    a.catalog = catalog(item(album), songs.collect());
    assert_eq!(a.cover_key("z"), "z#art");
    let page = a.seed("album:z").expect("preview");
    let (_, tracks) = page.downcast_ref::<AlbumPage>().expect("album");
    assert_eq!(ids(tracks), "2 6 10 14 18 22 0 4 8 12 16 20 ");
    let top = a.local("top:x").expect("top");
    let top = top.downcast_ref::<Vec<Song>>().expect("tracks");
    assert_eq!(ids(top), "2 5 8 11 14 17 20 23 1 4 ");
}

#[tokio::test]
async fn a_canceled_edit_releases_the_playlist() {
    let mut a = test_app();
    let edit = |a: &mut App| a.change_rows("p".into(), vec!["s".into()], Vec::new());
    drop(edit(&mut a));
    let t = edit(&mut a);
    drain(&mut a, t, |a| a.dirty.is_empty()).await;
    assert!(a.dirty.is_empty());
    let (_, note) = a.toast.expect("a note");
    assert!(note.contains("earlier playlist change"));
}

#[tokio::test]
async fn a_partly_known_add_keeps_the_server_rows() {
    let mut a = test_app();
    let p = Playlist {
        song_count: 2,
        ..playlist("p", "v1")
    };
    put(&mut a, "lib", lib(vec![p.clone()], vec![]));
    put(&mut a, MIX, (p, songs("xy")));
    a.queue = songs("ac").into();
    let add = ["a", "b", "c"].map(Id::from).into();
    let _ = a.change_rows("p".into(), add, Vec::new());
    assert_eq!(rows(&a, MIX), "xy");
    let counts = |p: &Playlist| p.song_count;
    assert_eq!(a.data::<PlaylistPage>(MIX).map(|p| counts(&p.0)), Some(5));
    assert_eq!(a.playlist("p").map(counts), Some(5));
}

#[tokio::test]
async fn a_failed_rename_restores_the_queue_name() {
    let mut a = test_app();
    put(&mut a, "lib", lib(vec![playlist("p", "v1")], vec![]));
    (a.queue_page, a.queue_name) = (MIX.into(), "Mix".into());
    let t = a.update(Message::EditPlaylist(
        "p".into(),
        "New".into(),
        String::new(),
        false,
    ));
    assert_eq!(a.queue_name, "New");
    drain(&mut a, t, |a| a.dirty.is_empty()).await;
    assert_eq!(a.playlist("p").map(|p| &*p.name), Some("Mix"));
    assert_eq!(a.queue_name, "Mix");
}

#[tokio::test]
async fn a_failed_change_after_a_rename_keeps_the_new_name() {
    let url = serve(|head| {
        let status = either(head.contains("songIdToAdd"), "failed", "ok");
        let reply = json!({"subsonic-response": {"status": status, "error": {"code": 0}}});
        ("200 OK", reply.to_string())
    });
    let mut a = server_app(url, false);
    put(&mut a, "lib", lib(vec![playlist("p", "v1")], vec![]));
    (a.queue_page, a.queue_name) = (MIX.into(), "Mix".into());
    let rename = Message::EditPlaylist("p".into(), "New".into(), String::new(), false);
    let first = a.update(rename);
    let add = a.change_rows("p".into(), vec!["s".into()], Vec::new());
    let t = batch![first, add];
    drain(&mut a, t, |a| a.dirty.is_empty()).await;
    assert_eq!(a.playlist("p").map(|p| &*p.name), Some("New"));
    assert_eq!(a.queue_name, "New");
}

#[tokio::test]
async fn a_read_from_before_a_playlist_edit_cannot_replace_it() {
    let mut a = test_app();
    let _ = a.request(MIX, 0);
    let _ = a.change_rows("p".into(), vec!["s".into()], Vec::new());
    a.dirty.clear();
    loaded(&mut a, MIX, (Playlist::default(), Vec::<Song>::new()));
    assert!(!a.cache.contains_key(MIX));
    assert!(a.pending.contains("playlist:p#0"));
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
        ("200 OK", json!({"subsonic-response": list}).to_string())
    });
    let mut a = server_app(url, false);
    put(&mut a, "lib", lib(vec![playlist("p", "v1")], vec![]));
    put(&mut a, MIX, (playlist("p", "v1"), songs("abc")));
    let _ = a.update(Message::Nav(MIX.into()));
    let old = Instant::now().checked_sub(STALE + Duration::from_secs(1));
    a.cache.get_mut(MIX).expect("the playlist").0 = old.expect("an old time");
    let t = a.update(task(|a| a.remove_rows(vec![0])));
    drain(&mut a, t, |a| a.dirty.is_empty()).await;
    assert_eq!(*asked.lock().expect("a log"), ["getPlaylist"]);
    assert_eq!(rows(&a, MIX), "abc");
    let (_, note) = a.toast.expect("a note");
    assert!(note.contains("changed on the server"), "{note}");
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
async fn failed_scrobbles_do_not_count() {
    let mut a = test_app();
    let _ = a.update(Message::Play(songs("a"), 0, "t".into(), 0.0));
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
        drop(a.view(iced::window::Id::unique()));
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
    assert!(a.queue.is_row(2, &list, 2) && !a.queue.is_row(2, &list, 1));
    assert_eq!((a.index, a.queue_name.as_str()), (2, "Mix"));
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
    assert!(a.queue.is_row(0, &list, 1) && !a.queue.is_row(0, &list, 0));
    let mut q = Queue::from(songs("abb"));
    let saved = q.clone();
    q.insert(1, songs("x"));
    q.remove(2);
    assert!(std::ptr::eq(&saved[2], &q[2]));
    assert_eq!(ids(q.iter()), "axb");
}

fn index_app() -> App {
    let mut a = test_app();
    put(&mut a, "lib", lib(vec![playlist("p", "v1")], vec![]));
    let entries = ["b", "a", "b"].map(Arc::from).into();
    let lists = Lists::from([("p".into(), ("v1".into(), entries))]);
    put(&mut a, "lists", lists);
    let titled = |(id, title): (&str, &str)| Song {
        title: title.into(),
        ..song(id)
    };
    let songs = [("a", "Z"), ("b", "A"), ("c", "A")].map(titled);
    a.catalog = catalog(vec![], songs.into());
    a
}

#[test]
fn a_whole_songs_page_keeps_the_shown_order() {
    let mut a = index_app();
    let _ = a.update(Message::Nav("songs".into()));
    let got = Arc::new(std::sync::Mutex::new(String::new()));
    let out = got.clone();
    let then = move |_: &mut App, songs: Vec<Song>, _| {
        *out.lock().expect("lock") = songs.iter().map(|s| &*s.id).collect();
        None
    };
    let _ = a.load_songs("songs".into(), false, true, "", then);
    assert_eq!(*got.lock().expect("lock"), "bca");
}

fn indexed_song(a: &App, i: usize) -> *const Song {
    &a.catalog.as_ref().expect("catalog").data.2[i]
}

#[tokio::test]
async fn catalog_pages_share_tracks_and_keep_display_order() {
    let mut a = index_app();
    let _ = a.update(Message::Nav("songs".into()));
    let first = a.songs_of("songs").expect("songs").0.at(0);
    assert!(std::ptr::eq(first, indexed_song(&a, 1)));
    loaded(&mut a, "songs", (Vec::<Song>::new(), 0usize));
    assert_eq!(
        queue(send(&mut a, [Message::PlayAt("songs".into(), 1)])),
        "bca"
    );
    assert_eq!(playing(&a), "c");
    assert!(std::ptr::eq(&a.queue[1], indexed_song(&a, 2)));
    let saved = a.queue.clone();
    let add = queue_message(songs("de"), true);
    assert_eq!(
        queue(send(&mut a, [add, Message::RemoveFromQueue(2)])),
        "bcea"
    );
    assert_eq!(ids(saved.iter()), "bca");
    a.queue_drag = Some((3, 2));
    let _ = a.drop_queue_row();
    assert_eq!(&*a.queue[2].id, "a");
    assert_eq!(playing(send(&mut a, [Message::RemoveFromQueue(0)])), "c");
    a.cfg.settings.queue_skip = "A".into();
    assert_eq!(
        queue(send(&mut a, [Message::PlayAt("songs".into(), 2)])),
        "a"
    );
    a.cfg.settings.queue_skip.clear();
    let _ = a.update(Message::PlayPage("songs".into(), 0));
    assert_eq!(a.queue.len(), 3);
}

#[tokio::test]
async fn a_loaded_list_goes_to_the_queue_without_a_request() {
    let mut a = player_app();
    let found: Trio = (Vec::new(), Vec::new(), songs("abc"));
    loaded_at(&mut a, "search:x", 0, found);
    send(&mut a, [Message::PlayPage("search:x".into(), 2)]);
    assert_eq!(queue(&a), "abc");
    let _ = a.update(task(|a| a.add_page("search:x".into(), "p1".into())));
    assert!(a.dirty.contains_key("playlist:p1"));
    let public = task(|a| a.edit_info("p1".into(), "n".into(), String::new(), true));
    let _ = a.update(public);
    assert_eq!(a.dirty["playlist:p1"].cover_checks, 3);
}

#[tokio::test]
async fn add_to_playlist_adds_all_songs_of_a_filtered_playlist() {
    let mut a = index_app();
    let find = act(|a| (a.playlist_search, a.playlist_sort) = (Some("a".into()), 17));
    assert_eq!(
        rows(send(&mut a, [Message::Nav(MIX.into()), find]), MIX),
        "bb"
    );
    let dest = playlist("dest", "");
    a.edit::<Lib>("lib", |l| l.playlists.push(dest.clone()));
    put(&mut a, "playlist:dest", (dest, Vec::<Song>::new()));
    let _ = a.update(task(|a| a.add_page(MIX.into(), "dest".into())));
    assert_eq!(rows(&a, "playlist:dest"), "bab");
}

#[tokio::test]
async fn library_loads_keep_the_playlists_that_did_not_change() {
    let mut a = index_app();
    assert_eq!(rows(send(&mut a, [Message::Nav(MIX.into())]), MIX), "bab");
    let old = a.cache[MIX].1.clone();
    a.selection = Some((MIX.into(), 2));
    a.picked.insert(2);
    let same = a.data::<Lib>("lib").expect("library").clone();
    loaded(&mut a, "lib", same.clone());
    assert!(Arc::ptr_eq(&old, &a.cache[MIX].1));
    assert!(a.picked.contains(&2));
    loaded(&mut a, "lib", lib(vec![playlist("p", "v2")], vec![]));
    assert!(a.stale.contains(MIX) && a.pending.contains("playlist:p#0"));
    assert!(a.picked.contains(&2));
    a.pending.remove("playlist:p#0");
    a.asked.remove(MIX);
    loaded(&mut a, "lib", same);
    let dest = playlist("dest", "");
    a.edit::<Lib>("lib", |l| l.playlists.push(dest.clone()));
    let copy = || task(|a| a.add_page(MIX.into(), "dest".into()));
    let _ = a.update(copy());
    let p = a.playlist("dest").expect("destination");
    assert_eq!((p.song_count, p.duration), (3, 180.0));
    let key = "playlist:dest";
    assert!(!a.cache.contains_key(key) && !a.dirty[key].reload);
    put(&mut a, key, (dest, Vec::<Song>::new()));
    assert_eq!(rows(send(&mut a, [copy()]), key), "bab");
    let old = a.cache[MIX].1.clone();
    drop(a.refresh_pages(true));
    assert!(!Arc::ptr_eq(&old, &a.cache[MIX].1));
}

#[tokio::test]
async fn the_index_answers_searches_and_keeps_likes() {
    let mut a = index_app();
    let open = Message::Nav("songs".into());
    send(&mut a, [open, Message::PlayAt("songs".into(), 1)]);
    let _ = a.type_search("Z".into(), 1, false);
    let found = crate::pages::add_songs(&a).next().expect("local match");
    assert_eq!(&*found.id, "a");
    assert!(!a.pending.contains("search:Z#0"));
    let _ = a.type_search("Z".into(), 0, false);
    assert_eq!(a.route, "search:Z");
    loaded(&mut a, "search:Z", Trio::default());
    let kept = a.data::<Trio>("search:Z").expect("local match kept");
    assert_eq!(&*kept.2.first().expect("a song").id, "a");
    let _ = a.type_search("z".into(), 2, false);
    drop(a.refresh_pages(true));
    assert!(a.data::<Trio>("search:z").is_some(), "quick search");
    let current = a.current_song().expect("playing").clone();
    let id = current.id.clone();
    a.stars[SONG].insert(id.clone(), false);
    loaded(&mut a, "lib", lib(vec![], vec![current]));
    let track = a.current_song().expect("playing");
    assert!(a.star_state(SONG, &id).unwrap_or(track.starred));
    assert_eq!(a.star_state(ALBUM, &id), Some(false));
    let indexed = a.catalog.as_ref().expect("catalog").song(&id);
    assert!(std::ptr::eq(track, indexed.expect("song")));
    loaded(&mut a, "lib", Lib::default());
    assert!(!a.star_state(SONG, &id).unwrap_or(true));
}

#[tokio::test]
async fn failed_likes_keep_library_order_and_ignore_stale_song_flags() {
    let mut a = test_app();
    let ids = ["a", "b", "c"];
    let liked = ids.map(|id| json!({"id": id, "starred": true}));
    let lib = json!({"songs": liked, "artists": liked, "albums": liked});
    let lib: Lib = serde_json::from_value(lib).expect("liked items");
    put(&mut a, "lib", lib);
    put(&mut a, "songs", (songs("bd"), 2usize));
    for m in [
        star(SONG, &["b", "d", "b"], true),
        star(SONG, &["b"], false),
        star(ALBUM, &["b"], false),
        star(ARTIST, &["b"], false),
        star(SONG, &["a", "c"], false),
        star(SONG, &ids, false),
    ] {
        a.toast = None;
        let t = a.update(m);
        drain(&mut a, t, |_| false).await;
        assert!(a.toast.is_some());
        let l = a.data::<Lib>("lib").expect("library");
        assert!(l.songs.iter().map(|x| &*x.id).eq(ids));
        assert!(l.albums.iter().map(|x| &*x.id).eq(ids));
        assert!(l.artists.iter().map(|x| &*x.id).eq(ids));
        assert!(
            a.star_state(SONG, "b").unwrap_or(true) && !a.star_state(SONG, "d").unwrap_or(false)
        );
    }
    for (id, on) in [("d", true), ("b", false)] {
        let toggles = [on, !on].map(|on| a.update(star(SONG, &[id], on)));
        let rates = [3, 5].map(|n| a.update(task(move |a| a.set_rating(id.into(), n))));
        let all = Task::batch(toggles.into_iter().chain(rates));
        drain(&mut a, all, |_| false).await;
        assert_eq!(a.star_state(SONG, id).unwrap_or(!on), !on);
        assert!(a.ratings.is_empty() && a.busy.is_empty());
    }
}

#[tokio::test]
async fn failed_unlikes_keep_library_order_in_each_undo_order() {
    let liked = ["a", "b", "c", "d"].map(|id| json!({"id": id, "starred": true}));
    let lib = json!({"songs": liked, "artists": liked, "albums": liked});
    let lib: Lib = serde_json::from_value(lib).expect("liked items");
    let shown = |a: &App, kind| -> String {
        let l = a.data::<Lib>("lib").expect("library");
        match kind {
            ARTIST => l.artists.iter().map(|x| &*x.id).collect(),
            ALBUM => l.albums.iter().map(|x| &*x.id).collect(),
            _ => ids(l.songs.iter()),
        }
    };
    let only_b = serve(|head| {
        let status = either(
            head.contains("id=b") || head.contains("Id=b"),
            "ok",
            "failed",
        );
        let reply = json!({"subsonic-response": {"status": status, "error": {"code": 0}}});
        ("200 OK", reply.to_string())
    });
    for (url, saved) in [("http://127.0.0.1:9".into(), ' '), (only_b.clone(), 'b')] {
        for kind in [ARTIST, ALBUM, SONG] {
            for order in ["abc", "acb", "bac", "bca", "cab", "cba"] {
                let mut a = server_app(url.clone(), false);
                put(&mut a, "lib", lib.clone());
                let mut tasks: HashMap<char, _> = "abc"
                    .chars()
                    .map(|id| (id, a.update(star(kind, &[&id.to_string()], false))))
                    .collect();
                let mut back = String::new();
                for id in order.chars() {
                    back.push(id);
                    drain(&mut a, tasks.remove(&id).expect("a task"), |_| false).await;
                    let kept = |c: &char| *c == 'd' || back.contains(*c) && *c != saved;
                    let want: String = "abcd".chars().filter(kept).collect();
                    assert_eq!(
                        shown(&a, kind),
                        want,
                        "kind {kind}, order {order}, saved {saved}"
                    );
                }
            }
        }
    }
    for (kind, want) in [(ARTIST, "acdb"), (ALBUM, "acdb"), (SONG, "bacd")] {
        let mut a = server_app(only_b.clone(), false);
        let all = (lib.artists.clone(), lib.albums.clone(), lib.songs.to_vec());
        a.catalog = Some(Catalog::new("scan".into(), all));
        put(&mut a, "lib", lib.clone());
        let fail = a.update(star(kind, &["a"], false));
        for on in [false, true] {
            let t = a.update(star(kind, &["b"], on));
            drain(&mut a, t, |_| false).await;
        }
        drain(&mut a, fail, |_| false).await;
        assert_eq!(shown(&a, kind), want, "kind {kind}");
    }
}

fn playlist_app(rules: serde_json::Value) -> App {
    let mut a = test_app();
    let p = playlist("p", "");
    let rules = Playlist { rules, ..p.clone() };
    put(&mut a, "lib", lib(vec![rules], vec![]));
    put(&mut a, MIX, (p, songs("abc")));
    let _ = a.nav(MIX.into());
    a
}

#[tokio::test]
async fn the_add_panel_shows_the_play_history_and_a_note_for_no_match() {
    let mut a = server_app("http://127.0.0.1:9".into(), true);
    put(&mut a, "lib", lib(vec![playlist("p", "")], vec![]));
    put(&mut a, MIX, (playlist("p", ""), songs("abc")));
    let _ = a.nav(MIX.into());
    let _ = a.update(Message::Panel(panel::ADD));
    assert!(a.pending.contains("songs:recent#0"));
    loaded(&mut a, "songs:recent", (songs("xy"), 2usize));
    assert_eq!(ids(crate::pages::add_songs(&a)), "xy");
    let mut ui = window_ui(&a);
    assert!(ui.find("Recently played").is_ok() && ui.find("No songs match your search.").is_err());
    drop(ui);
    a.song_finder = Some("zzz".into());
    put(&mut a, "search:zzz", Trio::default());
    let mut ui = window_ui(&a);
    assert!(ui.find("No songs match your search.").is_ok());
}

#[tokio::test]
async fn smart_playlists_keep_their_songs() {
    for (rules, left) in [(json!({"all": []}), "abc"), (().into(), "")] {
        let mut a = playlist_app(rules);
        let _ = a.update(Message::RowMenu(MIX.into(), 0));
        let kind = &a.menu.as_ref().expect("a menu").kind;
        assert_eq!(matches!(kind, MenuKind::Song(_, Some(_))), left.is_empty());
        let remove = [Message::MenuClose, key("C+A"), key("Delete")];
        send(&mut a, remove);
        assert_eq!(rows(&a, MIX), left);
    }
    let mut a = playlist_app(().into());
    let _ = a.update(Message::RowMenu(MIX.into(), 1));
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
        Message::EditPlaylist("p".into(), "New".into(), String::new(), true),
        Message::EditPlaylist("p".into(), " ".into(), String::new(), true),
        task(|a| a.remove_rows(vec![0])),
        Message::AddToPlaylist("p".into(), vec!["d".into()]),
    ] {
        let mut a = playlist_app(().into());
        let t = a.update(m);
        drain(&mut a, t, |a| a.writes == 0).await;
        let l = a.data::<Lib>("lib").expect("the library");
        assert!(l.playlists.iter().map(|p| p.name.as_str()).eq(["Mix"]));
        assert_eq!(rows(&a, MIX), "abc");
    }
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
async fn a_library_load_keeps_unchanged_playlists_without_an_index() {
    let mut a = test_app();
    let load = |a: &mut App, changed| loaded(a, "lib", lib(vec![playlist("p", changed)], vec![]));
    for (changed, again) in [("v1", false), ("", true)] {
        put(&mut a, MIX, (playlist("p", changed), songs("a")));
        let _ = a.update(Message::Nav(MIX.into()));
        load(&mut a, changed);
        assert!(a.cache.contains_key(MIX), "{changed}");
        assert_eq!(a.pending.remove("playlist:p#0"), again);
        load(&mut a, "v2");
        assert!(a.stale.contains(MIX) && a.pending.remove("playlist:p#0"));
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
    let _ = a.update(Message::Play(songs("abc"), 0, String::new(), 0.0));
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
async fn a_resume_after_a_playback_error_keeps_the_listened_time() {
    let mut a = test_app();
    a.cfg.settings.scrobble = true;
    let long = Song {
        duration: 600.0,
        ..song("a")
    };
    let _ = a.update(Message::Play(vec![long], 0, String::new(), 0.0));
    a.listening.heard = 250.0;
    drop(a.listen(true));
    assert!(a.listening.sent);
    a.position = 300.0;
    let n = a.player.as_ref().map_or(0, |p| p.plays());
    let _ = a.audio_event(n, navify_audio::Event::Error("down".into()));
    let _ = a.update(Message::Toggle);
    assert!(a.playing && a.listening.sent && a.listening.heard >= 250.0);
}

#[tokio::test]
async fn a_server_error_in_place_of_audio_shows_the_server_message() {
    let mut a = test_app();
    let _ = a.update(Message::Play(songs("ab"), 0, String::new(), 0.0));
    let body = json!({"subsonic-response": {"status": "failed",
        "error": {"code": 70, "message": "Song not found"}}});
    let _ = a.audio_event(0, navify_audio::Event::Failed("b".into(), body.to_string()));
    let toast = a.toast.map(|(_, text)| text);
    let note = "Playback failed. The server reported error 70: Song not found";
    assert_eq!(toast.as_deref(), Some(note));
}

#[tokio::test]
async fn a_new_song_at_a_saved_position_gets_its_own_scrobble_state() {
    let mut a = test_app();
    a.cfg.settings.scrobble = true;
    let long = |id| Song {
        duration: 600.0,
        ..song(id)
    };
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
    let _ = a.update(Message::Play(vec![long("b")], 0, String::new(), 0.0));
    assert!(a.queue.is_empty() && a.position == 0.0);
    let _ = a.update(Message::Play(
        vec![long("b"), long("c")],
        0,
        String::new(),
        5.0,
    ));
    assert!(playing(&a) == "c" && a.position == 0.0);
    a.queue = vec![Song {
        duration: 0.0,
        ..song("c")
    }]
    .into();
    drop(a.play_index(0, 0.0));
    a.position = 60.0;
    drop(a.seek(80.0));
    assert_eq!(a.position, 60.0);
}

#[tokio::test]
async fn a_removed_song_does_not_play_after_a_late_start_event() {
    let mut a = test_app();
    let play = Message::Play(songs("abc"), 0, String::new(), 0.0);
    send(&mut a, [play, Message::RemoveFromQueue(1)]);
    let n = a.player.as_ref().map_or(0, |p| p.plays());
    let _ = a.audio_event(n, navify_audio::Event::Started("b".into()));
    assert_eq!(playing(&a), "c");
    let play = Message::Play(songs("abcb"), 0, String::new(), 0.0);
    send(&mut a, [play, Message::RemoveFromQueue(1)]);
    let n = a.player.as_ref().map_or(0, |p| p.plays());
    let _ = a.audio_event(n, navify_audio::Event::Started("b".into()));
    assert_eq!((playing(&a), a.index), ("c", 1));
}

#[tokio::test]
async fn a_route_change_or_a_scroll_step_starts_a_heap_trim() {
    let mut a = test_app();
    assert!(a.trim.is_none());
    let _ = a.nav("songs".into());
    assert!(a.trim.take().is_some());
    let _ = a.scrolled(224.0, 800.0);
    assert!(a.trim.is_some());
}

#[tokio::test]
async fn an_album_from_the_index_stays_after_a_failed_load() {
    let mut a = test_app();
    let (album, song) = (json!([{"id": "x"}]), json!([{"id": "s", "albumId": "x"}]));
    a.catalog = catalog(item(album), item(song));
    let _ = a.nav("album:x".into());
    let _ = a.update(Message::Loaded("album:x".into(), 0, Err("down".into())));
    let page = a.data::<AlbumPage>("album:x");
    assert!(page.is_some_and(|p| p.1.len() == 1) && a.toast.is_some());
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
        let reply = json!({"subsonic-response": {"status": "ok", "playQueue": queue}});
        ("200 OK", reply.to_string())
    });
    a.session.as_mut().expect("a session").server.url = url;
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
        let reply = json!({"subsonic-response": {"status": "ok", "playQueue": queue}});
        ("200 OK", reply.to_string())
    });
    let mut a = server_app(url, false);
    a.cfg.servers = vec![a.session.as_ref().expect("a session").server.clone()];
    a.queue = vec![song("new")].into();
    a.saving.dirty = true;
    let t = a.update(Message::UseServer("x".into()));
    drain(&mut a, t, |a| !a.queue.is_empty()).await;
    assert_eq!(&*a.queue[0].id, "new");
}

#[tokio::test]
async fn an_expired_session_during_play_causes_a_new_login() {
    let url = serve(|_| ("401 Unauthorized", String::new()));
    let mut a = server_app(url, true);
    a.route = "songs:frequent".into();
    let then = |_: &mut App, _, _| None;
    let t = a.load_songs(a.route.clone(), true, false, "Could not play.", then);
    drain(&mut a, t, |a| a.toast.is_some()).await;
    assert_eq!(a.renewal.keys, ["songs:frequent"]);
    let toast = a.toast.map(|(_, text)| text);
    assert_eq!(
        toast.as_deref(),
        Some("Could not play. The server session expired.")
    );
}

#[tokio::test]
async fn a_late_expired_reply_after_a_failed_login_causes_no_new_login() {
    let mut a = server_app(serve(|_| ("200 OK", String::new())), false);
    assert!(
        a.renew_session("songs:frequent".into(), Instant::now())
            .is_some()
    );
    assert!(a.renewal.keys.is_empty() && a.pending.contains("songs:frequent#0"));
}

#[tokio::test]
async fn a_late_expired_reply_after_a_new_login_keeps_the_native_api() {
    let mut a = server_app(serve(|_| ("200 OK", String::new())), true);
    let sent = Instant::now() - Duration::from_millis(1);
    a.renewal.last = Some(Instant::now());
    let t = a.renew_session("lib".into(), sent);
    assert!(a.pending.contains("lib#0"), "{:?}", a.pending);
    drop(t);
    assert!(a.session.as_ref().is_some_and(|s| s.server.native) && a.toast.is_none());
}

#[test]
fn an_exact_title_with_the_is_the_top_result() {
    let titled = |title: &str| Song {
        title: title.into(),
        ..song(title)
    };
    let found = [titled("End of the Road"), titled("The End")];
    let (top, _) = crate::pages::search_hits((&[], &[], &found), "the end");
    assert_eq!(top, Some((SONG, 1)));
}

#[test]
fn quick_search_folds_the_playlist_names() {
    let mut a = test_app();
    let cafe = Playlist {
        name: "Café Jazz".into(),
        ..playlist("p", "v1")
    };
    put(&mut a, "lib", lib(vec![cafe], vec![]));
    put(&mut a, "search:cafe", Trio::default());
    a.quick_text = Some("cafe".into());
    let (found, _) = crate::pages::quick(&a);
    assert_eq!(found.first().map(|f| f.name), Some("Café Jazz"));
}

#[test]
fn a_second_open_of_the_search_page_adds_no_history() {
    let mut a = test_app();
    let open = |route: &str| Message::Nav(route.into());
    send(&mut a, [open("home"), open("search")]);
    let history = a.history.clone();
    assert_eq!(&send(&mut a, [open("search")]).history, &history);
}

#[tokio::test]
async fn the_active_server_keeps_its_new_token() {
    let mut a = server_app(String::new(), true);
    let session = a.session.as_mut().expect("a session");
    a.cfg.servers = vec![session.server.clone()];
    session.renew(Server {
        jwt: "new".into(),
        ..session.server.clone()
    });
    let _ = a.update(Message::UseServer("x".into()));
    assert_eq!(a.session.expect("a session").jwt(), "new");
}

#[tokio::test]
async fn a_dropped_task_does_not_start_its_blocking_work() {
    let (tx, rx) = std::sync::mpsc::channel();
    drop(off(move || tx.send(())));
    assert!(rx.recv().is_err());
}

#[tokio::test]
async fn a_restart_keeps_the_shuffle_order() {
    let url = serve(|_| {
        let entry: Vec<_> = "abcde"
            .chars()
            .map(|id| json!({"id": id.to_string()}))
            .collect();
        let queue = json!({"entry": entry, "current": "c"});
        let reply = json!({"subsonic-response": {"status": "ok", "playQueue": queue}});
        ("200 OK", reply.to_string())
    });
    let mut a = server_app(url, false);
    a.cfg.settings.queue_sync = true;
    (a.queue, a.shuffle) = (songs("abcde").into(), Some(vec![2, 4, 0, 1, 3]));
    let _disk = DISK.lock().await;
    let save = a.save();
    let saved = |_: &App| {
        let order = super::cache::read_snapshot::<SavedQueue>("order", "x", 1);
        order.is_some_and(|o| o.data.order == [2, 4, 0, 1, 3])
    };
    drain(&mut a, save, saved).await;
    (a.queue, a.shuffle) = (Queue::default(), Some(Vec::new()));
    let restore = a.restore();
    drain(&mut a, restore, |a| !a.queue.is_empty()).await;
    assert_eq!(a.shuffle, Some(vec![2, 4, 0, 1, 3]));
    assert_eq!((a.index, playing(&a)), (0, "c"));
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
            let reply = json!({"subsonic-response": {"status": "ok", "playQueue": queue}});
            ("200 OK", reply.to_string())
        }
    };
    let _disk = DISK.lock().await;
    for (queue, source) in [("abc", ("songs", "Songs")), ("abd", ("", ""))] {
        let mut a = server_app(serve(reply(queue)), false);
        a.cfg.settings.queue_sync = true;
        a.queue = songs("abc").into();
        (a.queue_page, a.queue_name) = ("songs".into(), "Songs".into());
        let save = a.save();
        let saved = |_: &App| {
            let order = super::cache::read_snapshot::<SavedQueue>("order", "x", 1);
            order.is_some_and(|o| o.data.page == "songs")
        };
        drain(&mut a, save, saved).await;
        a.reset_queue();
        let restore = a.restore();
        drain(&mut a, restore, |a| !a.queue.is_empty()).await;
        assert_eq!((a.queue_page.as_str(), a.queue_name.as_str()), source);
        assert_eq!((a.index, playing(&a), a.shuffle.as_ref()), (1, "b", None));
    }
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
    let saved = |_: &App| super::cache::load_pages("x").filter(|p| p.contains_key("lyrics:e"));
    drain(&mut a, save, |a| saved(a).is_some()).await;
    let pages = saved(&a).expect("saved pages");
    let (_, page) = &pages["lyrics:e"];
    let saved = page
        .downcast_ref::<Vec<crate::api::Lyrics>>()
        .expect("lyrics");
    assert_eq!((saved[0].synced, saved[0].offset), (true, 500));
    assert_eq!(
        saved[0].lines,
        [(Some(9000), "Hold on".into()), (None, String::new())]
    );
}

#[tokio::test]
async fn a_server_change_keeps_shuffle_and_repeat() {
    let mut a = test_app();
    a.cfg.servers = vec![a.session.as_ref().expect("a session").server.clone()];
    (a.queue, a.shuffle, a.repeat) = (songs("ab").into(), Some(vec![1, 0]), 1);
    let _ = a.update(Message::UseServer("x".into()));
    assert!(a.queue.is_empty() && a.shuffle == Some(Vec::new()) && a.repeat == 1);
    assert!(a.cfg.settings.shuffle && a.cfg.settings.repeat == 1);
}

#[tokio::test]
async fn a_new_server_shows_an_error_that_the_old_server_showed() {
    let mut a = test_app();
    a.cfg.servers = vec![a.session.as_ref().expect("a session").server.clone()];
    let error = "Could not connect to the server.".to_string();
    let fail = |a: &mut App| drop(a.update(Message::Loaded("lib".into(), 0, Err(error.clone()))));
    fail(&mut a);
    assert!(a.toast.take().is_some());
    let _ = a.update(Message::UseServer("x".into()));
    a.toast = None;
    fail(&mut a);
    assert!(a.toast.is_some());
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
    assert!(a.seeds.contains_key("album:x") && !a.cache.contains_key("album:x"));
    let _ = a.update(Message::PlayAt("album:x".into(), 1));
    assert_eq!(playing(&a), "b");
}

#[test]
fn quick_search_loads_the_home_data_again_after_a_trim() {
    let mut a = test_app();
    let _ = a.update(key("C+K"));
    assert!(a.quick_text.is_some() && a.pending.contains("home#0"));
}

#[test]
fn a_page_reload_keeps_the_rows_after_it_with_estimated_totals() {
    let mut a = test_app();
    for start in [0, 100, 200] {
        loaded_at(
            &mut a,
            "albums",
            start,
            (albums(start..start + 100), start + 101),
        );
    }
    loaded(&mut a, "albums", (albums(0..100), 101usize));
    let (rows, total) = a.data::<Page<Album>>("albums").expect("merged page");
    assert_eq!((rows.len(), *total), (300, 301));
    loaded_at(&mut a, "albums", 300, (albums(299..399), 400usize));
    let (rows, _) = a.data::<Page<Album>>("albums").expect("merged page");
    let unique: HashSet<_> = rows.iter().map(|a| &a.id).collect();
    assert!(rows.len() == 399 && unique.len() == 399);
}

#[test]
fn a_user_name_in_another_case_owns_its_playlists() {
    let server = Server {
        user: "Admin".into(),
        ..Default::default()
    };
    let a = App {
        session: Some(Session::new(server)),
        ..Default::default()
    };
    let mine = Playlist {
        owner: "admin".into(),
        ..playlist("p", "")
    };
    let other = Playlist {
        owner: "bob".into(),
        ..playlist("q", "")
    };
    assert!(a.owns(&mine) && !a.owns(&other));
}

#[test]
fn page_navigation_keeps_rows_and_artist_data() {
    let mut a = test_app();
    for rows in [0..100, 100..150] {
        loaded_at(&mut a, "albums", rows.start, (albums(rows), 150usize));
    }
    let (rows, _) = a.data::<Page<Album>>("albums").expect("merged page");
    assert!(rows.len() == 150 && &*rows[120].id == "120");
    let _ = a.update(Message::Nav("album:120".into()));
    assert!(a.seeds.contains_key("album:120"));
    let _ = a.update(Message::Nav("search:long".into()));
    assert!(a.seeds.is_empty());
    assert_eq!(a.search_text, "long");
    let _ = a.update(task(|a| a.search(String::new())));
    assert_eq!(a.route, "search");
    let _ = a.update(Message::Back);
    assert!(a.search_text.is_empty());
    let artist = |mbid| item::<Artist>(json!({"id": "ar1", "mbzArtistId": mbid}));
    loaded(&mut a, "artists", (vec![artist("m1")], 1usize));
    let _ = a.update(Message::Nav("artist:ar1".into()));
    assert!(a.pending.contains("banner:mb:m1#0") && banner(&a) == Some(String::new()));
    loaded(&mut a, "artist:ar1", (artist(""), Vec::<Album>::new()));
    let known = a.find_artist("ar1").expect("the artist");
    assert_eq!(known.music_brainz_id, "m1");
    loaded(&mut a, "banner:mb:m1", String::new());
    assert!(banner(&a).is_none());
    send(
        &mut a,
        ["home", "artist:ar1"].map(|route| Message::Nav(route.into())),
    );
    assert!(!a.pending.contains("banner:mb:m1#0"));
}

#[tokio::test]
async fn shuffle_keeps_the_current_song() {
    let mut a = player_app();
    let play = |ids, i| Message::Play(songs(ids), i, "t".into(), 0.0);
    assert_eq!(playing(send(&mut a, [play("abcdef", 3)])), "d");
    assert_eq!(playing(send(&mut a, [Message::Shuffle])), "d");
    assert_eq!(playing(send(&mut a, [play("abcdef", 2)])), "c");
    let _ = a.update(queue_message(songs("z"), false));
    let order = a.shuffle.clone().expect("shuffle is on");
    let last = *order.last().expect("order") as usize;
    assert_eq!(&*a.queue[last].id, "z");
    let _ = a.update(Message::PlayQueue(2));
    let current = playing(&a).to_owned();
    assert_eq!(
        playing(send(&mut a, [Message::RemoveFromQueue(0)])),
        current
    );
    let _ = a.update(Message::RemoveFromQueue(99));
    assert!(a.real_at(99) == 99 && playing(&a) == current);
    assert!(playing(send(&mut a, [Message::Shuffle])) == current && a.shuffle.is_none());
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
    assert!(a.shuffle.is_none());
    send(&mut a, [Message::Shuffle, play(0)]);
    assert!(a.shuffle.is_some());
    let _ = a.update(Message::Shuffle);
    let first = (0..30).map(|_| {
        let _ = a.update(play(1));
        playing(&a).to_owned()
    });
    assert!(first.collect::<HashSet<_>>().len() > 1);
}

#[test]
fn long_durations_show_hours() {
    use crate::view::{fmt_dur, fmt_long};
    assert_eq!(fmt_dur(3725.0), "1:02:05");
    let long = [36.0, 96.0, 3725.0].map(fmt_long);
    assert_eq!(long, ["36 sec", "1 min 36 sec", "1 hr 2 min"]);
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
async fn log_out_clears_the_play_state() {
    let mut a = player_app();
    let mut songs = songs("abc");
    for song in &mut songs {
        (song.duration, song.play_count) = (0.5, 4);
    }
    for _ in 0..2 {
        let _ = a.update(Message::Play(songs.clone(), 1, "t".into(), 0.0));
        tokio::time::sleep(Duration::from_millis(300)).await;
        let _ = a.update(Message::Toggle);
    }
    assert!(!a.pending.contains("lyrics:b#0"));
    let _ = a.update(Message::Panel(panel::PLAYING));
    assert!(a.pending.contains("lyrics:b#0"));
    assert_eq!(a.plays.get("b"), Some(&6));
    (a.queue_page, a.queue_drag) = ("album:a1".into(), Some((1, 2)));
    let _ = a.clear_queue();
    assert!(a.queue_page.is_empty() && a.queue_name.is_empty() && a.queue_drag.is_none());
    let _ = a.update(Message::Shuffle);
    a.stars[SONG].insert("a".into(), true);
    let _ = a.update(Message::LogOut);
    assert!(a.queue.is_empty() && a.shuffle == Some(Vec::new()) && a.stars[SONG].is_empty());
    assert!(a.plays.is_empty());
    assert!(a.current_song().is_none() && a.route == "login");
    let _ = a.update(key("C+,"));
    assert_eq!(a.route, "login");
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
    let play = |row| Message::PlayAt(MIX.into(), row);
    assert_eq!(
        queue(send(&mut a, [act(|a| a.playlist_sort = 1), play(0)])),
        "abc"
    );
    a.cfg.settings.play_mode = 3;
    assert_eq!(queue(send(&mut a, [play(2)])), "acbc");
    let find = act(|a| a.playlist_search = Some("B".into()));
    send(&mut a, [find, key("C+A"), key("Delete")]);
    let (p, left) = a.data::<PlaylistPage>(MIX).expect("playlist");
    assert_eq!(ids(left), "ca");
    assert_eq!((p.song_count, p.duration), (2, 120.0));
    a.library_search = Some("P".into());
    let _ = a.update(Message::MenuClose);
    assert!(a.playlist_search.is_none() && a.library_search.is_none());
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
    a.selection = Some(("album:gone".into(), 3));
    let queue = queue_message(Vec::new(), false);
    send(&mut a, [Message::Arrow(false, Modifiers::empty()), queue]);
    assert!(a.toast.is_none());
    let folder = Song {
        is_dir: true,
        ..song("d1")
    };
    loaded(
        &mut a,
        "folder:f1",
        ("F".to_string(), vec![folder, song("s1")]),
    );
    a.selection = Some(("folder:f1".into(), 1));
    let _ = a.update(Message::Arrow(true, Modifiers::empty()));
    assert_eq!(a.selection.as_ref().map(|s| s.1), Some(1));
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
    assert!(queue(&a) == "z" && a.shuffle.as_ref().is_some_and(|o| o.len() == 1));
    let _ = a.update(Message::Nav("albums".into()));
    let page = |rows| (albums(rows), 300usize);
    loaded(&mut a, "albums", page(0..100));
    a.selection = Some(("albums".into(), 5));
    let old = a.cache["albums"].1.clone();
    loaded_at(&mut a, "albums", 100, page(100..200));
    loaded_at(&mut a, "albums", 100, page(100..200));
    let rows = |a: &App| a.data::<Page<Album>>("albums").expect("pages").0.clone();
    assert!(rows(&a).len() == 200 && &*rows(&a)[150].id == "150");
    assert_eq!(a.selection, Some(("albums".into(), 5)));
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
async fn navigation_clears_page_controls_and_keeps_sidebar_hover() {
    let mut a = player_app();
    let nav = |route: &str| Message::Nav(route.into());
    send(
        &mut a,
        [nav("settings"), Message::LibraryMenu("liked".into())],
    );
    assert!(a.menu.is_none());
    a.song_finder = Some("x".into());
    let _ = a.update(Message::MenuClose);
    assert!(a.song_finder.is_none());
    let _ = a.update(Message::Panel(panel::ADD));
    a.song_finder = Some("y".into());
    let _ = a.update(Message::Panel(panel::ADD));
    assert!(a.panel == 0 && a.song_finder.is_none());
    a.selection = Some(("settings".into(), 1));
    let _ = a.update(star(SONG, &["a"], true));
    assert_eq!(a.selection, Some(("settings".into(), 1)));
    a.full = true;
    let _ = a.update(nav("liked"));
    assert!(!a.full && a.route == "liked");
    a.selection = Some(("liked".into(), 0));
    let _ = a.update(star(SONG, &["a"], false));
    assert!(a.selection.is_none());
    assert!(matches!(crate::view::go("album", ""), Message::Noop));
    put(&mut a, MIX, "Failed".to_string());
    put(&mut a, "lib", lib(vec![playlist("p", "")], vec![]));
    a.hover = Some("lib:playlist:p".into());
    let _ = a.update(nav(MIX));
    assert!(a.seeds.contains_key(MIX));
    assert_eq!(a.hover.as_deref(), Some("lib:playlist:p"));
    a.hover = Some("playlist:p#0".into());
    let _ = a.update(nav("liked"));
    assert!(a.hover.is_none());
    (a.full, a.panel, a.library_search) = (true, panel::QUEUE, Some("a".into()));
    let _ = a.update(Message::LogOut);
    assert!(!a.full && a.panel == 0 && a.library_search.is_none());
}

#[test]
fn cover_cache_drops_large_covers_over_the_limit() {
    let mut covers = Covers::default();
    for k in 0..4 {
        covers.insert(format!("c{k}"), 640, cover(3 << 20));
    }
    assert!(covers.bytes() <= 8 << 20 && covers.get("c3", 640).is_some());
    covers.insert("p#a".into(), 640, cover(100));
    covers.insert("p#a".into(), 128, cover(10));
    let before = covers.bytes();
    covers.insert("p#b".into(), 128, cover(20));
    assert_eq!(covers.bytes(), before - 110 + 20);
}

#[test]
fn a_cover_with_no_hash_does_not_fill_an_entry_with_a_newer_hash() {
    let mut a = test_app();
    a.covers.insert("al#new".into(), 640, cover(100));
    a.covers.insert("al".into(), 128, cover(10));
    assert_eq!(a.covers.bytes(), 100);
    drop(a.want_covers(&[("al".into(), 128)]));
    assert!(a.covers.want.contains(&("al#new".into(), 128)));
}

#[test]
fn a_failed_cover_with_no_hash_in_the_view_is_not_asked_for_again() {
    let mut a = test_app();
    a.covers.insert("al#h".into(), 128, cover(10));
    a.covers.failed.insert("al#h".into());
    drop(a.want_covers(&[("al".into(), 640)]));
    assert!(a.covers.want.is_empty());
}

#[test]
fn a_resized_banner_keeps_the_old_crop_until_the_new_crop_loads() {
    let mut covers = Covers::default();
    let (old, new) = ("b30:https://x/a.jpg", "b31:https://x/a.jpg");
    covers.insert(old.into(), 640, cover(100));
    assert!(covers.get(new, 640).is_some() && covers.color(new) == Some(Color::BLACK));
    assert!(covers.get("b30:https://x/b.jpg", 640).is_none());
    covers.insert(new.into(), 640, cover(100));
    assert!(covers.bytes() == 100 && covers.get(old, 640).is_some());
}

#[test]
fn the_old_crop_of_a_shown_banner_stays_over_the_limit() {
    let mut covers = Covers::default();
    let (old, new) = ("b30:https://x/a.jpg", "b31:https://x/a.jpg");
    covers.insert(old.into(), 640, cover(4 << 20));
    covers.shown = vec![(new.into(), 640)];
    covers.insert("next".into(), 300, cover(5 << 20));
    assert!(covers.get(new, 640).is_some());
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
fn a_saved_library_sort_out_of_range_is_an_error_at_load() {
    let saved = json!({"settings": {"lib_sort": 3}});
    let error = serde_json::from_value::<Config>(saved).expect_err("a load error");
    assert!(error.to_string().contains("out of range"), "{error}");
}

#[test]
fn lyrics_follow_the_position() {
    use crate::pages::{lyric_line, lyric_wait};
    let mut a = test_app();
    a.queue = songs("a").into();
    let _ = a.update(Message::Nav("lyrics".into()));
    let lines = [(1000, "a"), (1600, "b"), (4000, "c")];
    let lyrics = crate::api::Lyrics {
        synced: true,
        offset: 0,
        lines: lines.map(|(ms, text)| (Some(ms), text.into())).into(),
    };
    loaded(&mut a, "lyrics:a", vec![lyrics]);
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
fn a_lyrics_offset_keeps_the_last_line_synced() {
    let mut a = test_app();
    a.queue = songs("a").into();
    let _ = a.update(Message::Nav("lyrics".into()));
    let lines = [(1000, "a"), (59_500, "b")];
    let lyrics = crate::api::Lyrics {
        synced: true,
        offset: 0,
        lines: lines.map(|(ms, text)| (Some(ms), text.into())).into(),
    };
    loaded(&mut a, "lyrics:a", vec![lyrics]);
    (a.cfg.settings.lyrics_offset, a.position) = (2.0, 3.5);
    assert_eq!(crate::pages::lyric_line(&a), 0);
}

#[test]
fn the_lyrics_of_a_new_song_start_at_the_top() {
    let mut a = test_app();
    a.queue = songs("ab").into();
    let _ = send(
        &mut a,
        [Message::PlayQueue(0), Message::Nav("lyrics".into())],
    );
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
fn the_now_playing_panel_loads_the_new_song_after_full_screen() {
    let mut a = test_app();
    let by = |id| Song {
        artist_id: "ar".into(),
        ..song(id)
    };
    (a.queue, a.panel) = (vec![by("a"), by("b")].into(), panel::PLAYING);
    let _ = a.set_full(true);
    let _ = a.update(Message::Next(true));
    assert!(!a.pending.contains("lyrics:b#0"));
    let _ = a.update(Message::MenuClose);
    assert!(!a.full && a.pending.contains("lyrics:b#0") && a.pending.contains("info:ar#0"));
}

#[test]
fn a_panel_from_full_screen_shows_in_the_window() {
    let mut a = test_app();
    (a.queue, a.panel) = (songs("a").into(), panel::PLAYING);
    for shown in [panel::PLAYING, panel::DEVICES] {
        let _ = a.set_full(true);
        let _ = a.update(Message::Panel(shown));
        assert!(!a.full && a.panel == shown, "{shown} {}", a.panel);
    }
}

#[test]
fn a_link_to_the_shown_page_leaves_full_screen() {
    let mut a = test_app();
    a.queue = songs("a").into();
    let _ = a.set_full(true);
    let _ = a.update(Message::Nav(a.route.clone()));
    assert!(!a.full);
}

#[test]
fn the_full_screen_view_names_the_album_of_a_queue_with_no_source() {
    let mut a = test_app();
    let song = Song {
        album: "Album A".into(),
        ..song("a")
    };
    (a.queue, a.index, a.full) = (vec![song].into(), 0, true);
    assert!(window_ui(&a).find("Album A").is_ok());
}

#[test]
fn lines_with_the_same_time_are_all_current() {
    use crate::pages::{lyric_line, lyric_wait};
    let mut a = test_app();
    (a.queue, a.panel) = (songs("a").into(), panel::PLAYING);
    let _ = a.update(Message::Nav("lyrics".into()));
    let lines = [(1000, "Sung one"), (1000, "Sung two"), (3000, "Next one")];
    let lyrics = crate::api::Lyrics {
        synced: true,
        offset: 0,
        lines: lines.map(|(ms, text)| (Some(ms), text.into())).into(),
    };
    loaded(&mut a, "lyrics:a", vec![lyrics]);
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
    let lyrics = crate::api::Lyrics {
        synced: true,
        offset: 0,
        lines: [(Some(1000), "a".into()), (Some(2000), "b".into())].into(),
    };
    loaded(&mut a, "lyrics:a", vec![lyrics]);
    a.position = 2.5;
    assert_eq!(lyric_line(&a), 1);
    let _ = a.set_full(true);
    assert_eq!(lyric_line(&a), LYRIC_OFF);
    let _ = a.set_full(false);
    assert_eq!(lyric_line(&a), 1);
}

#[test]
fn fullscreen_and_transient_sizes_do_not_replace_the_window_size() {
    let mut a = App::default();
    a.cfg.settings.zoom = 1.25;
    let sizes = [(960.0, 640.0), (1.0, 480.0)];
    sizes
        .into_iter()
        .for_each(|(w, h)| drop(a.resized(w, h, false)));
    assert_eq!(a.view_size(), (960.0, 640.0));
    let _ = a.set_full(true);
    let _ = a.resized(1600.0, 900.0, false);
    assert_eq!(a.view_size(), (1600.0, 900.0));
    assert_eq!(a.cfg.settings.window, (1200.0, 800.0));
    let _ = a.set_full(false);
    assert_eq!(a.view_size(), (960.0, 640.0));
}

#[test]
fn a_maximized_window_keeps_the_normal_size() {
    let mut a = App::default();
    let _ = a.resized(960.0, 640.0, false);
    let _ = a.resized(1600.0, 900.0, true);
    assert_eq!(a.view_size(), (1600.0, 900.0));
    assert_eq!(a.cfg.settings.window, (960.0, 640.0));
    assert!(a.cfg.settings.maximized);
    let _ = a.resized(960.0, 640.0, false);
    assert_eq!(a.view_size(), (960.0, 640.0));
    assert!(!a.cfg.settings.maximized);
}

#[tokio::test]
async fn a_maximized_window_keeps_its_size_after_the_tray_hides_it() {
    let mut a = App::default();
    (a.window.id, a.window.stays) = (Some(window::Id::unique()), true);
    let _ = a.resized(960.0, 640.0, false);
    let _ = a.resized(1600.0, 900.0, true);
    let _ = a.hide();
    let _ = a.show_window();
    assert_eq!(a.view_size(), (1600.0, 900.0));
}

#[tokio::test]
async fn the_now_playing_panel_loads_the_new_song_after_the_tray_hides_full_screen() {
    let mut a = test_app();
    (a.window.id, a.window.stays) = (Some(window::Id::unique()), true);
    (a.queue, a.panel) = (songs("ab").into(), panel::PLAYING);
    let _ = a.set_full(true);
    let _ = a.update(Message::Next(true));
    let _ = a.hide();
    assert!(!a.full && a.pending.contains("lyrics:b#0"));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_window_shows_when_the_tray_host_stops() {
    let mut a = App::default();
    (a.cfg.settings.tray, a.tray_host) = (true, true);
    send(&mut a, [Message::ShowWindow, Message::CloseWindow]);
    assert!(a.hidden);
    send(&mut a, [task(|a| a.tray_host_changed(false))]);
    assert!(!a.hidden && !a.tray_host);
}

#[test]
fn a_late_window_event_cannot_change_a_new_window() {
    let mut a = App::default();
    let old = window::Id::unique();
    let _ = a.update(Message::ShowWindow);
    let size = a.view_size();
    let resize = window::Event::Resized(iced::Size::new(900.0, 600.0));
    send(
        &mut a,
        [Message::Window(old, resize), Message::Minimized(old)],
    );
    assert_eq!(a.view_size(), size);
    assert!(!a.hidden);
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
fn page_cache_evicts_old_entries_but_keeps_the_route_and_lib() {
    let mut a = test_app();
    loaded(&mut a, "songs:recent", (songs("a"), 1usize));
    loaded(&mut a, "lib", Lib::default());
    let _ = a.update(Message::Nav("album:a".into()));
    loaded(&mut a, "album:a", AlbumPage::default());
    for n in 0..100 {
        loaded(&mut a, &format!("search:{n:02}"), Trio::default());
    }
    assert_eq!(a.cache.len(), KEEP);
    for key in ["lib", "album:a", "songs:recent", "search:99"] {
        assert!(a.cache.contains_key(key));
    }
    assert!(!a.cache.contains_key("search:00"));
}

#[tokio::test]
async fn playback_does_not_count_a_track_before_it_starts() {
    let mut a = test_app();
    a.cfg.settings.crossfade_secs = 12.0;
    let short = item(json!({"id": "short", "duration": 3}));
    let _ = a.update(Message::Play(vec![short], 0, String::new(), 0.0));
    assert!(!a.plays.contains_key("short"));
    let _ = a.clear_queue();
    assert!(a.plays.is_empty());
}

#[test]
fn batch_likes_keep_order_counts_and_shared_snapshots() {
    let mut a = test_app();
    loaded(&mut a, "songs", (songs("abc"), 3usize));
    loaded(&mut a, "lib", Lib::default());
    assert!(a.cache.contains_key("songs"));
    let _ = a.update(Message::Nav("liked".into()));
    let old = a.cache["lib"].1.clone();
    let likes = [(&["a", "b", "a", "c"][..], true), (&["b"], false)];
    send(&mut a, likes.map(|(ids, on)| star(SONG, ids, on)));
    let old = old.downcast_ref::<Lib>().expect("snapshot");
    assert!(old.songs.is_empty());
    assert_eq!(rows(&a, "liked"), "ca");
}

#[test]
fn a_genre_tile_uses_the_cover_of_an_album_with_several_genres() {
    let mut a = test_app();
    let album = json!({"id": "a", "genre": "Rock", "genres": [{"name": "Rock"}, {"name": "Jazz"}]});
    let lib = Lib {
        albums: vec![item(album)],
        ..Default::default()
    };
    loaded(&mut a, "lib", lib);
    let cover = |name| crate::pages::genre_cover(&a, name);
    assert_eq!((cover("Jazz"), cover("Folk")), (Some("a"), None));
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
    a.queue = vec![
        song("a"),
        Song {
            title: "Last".into(),
            ..song("b")
        },
    ]
    .into();
    (a.index, a.repeat) = (1, 1);
    let mut panel = ui(
        window::Settings::default().size,
        crate::pages::now_playing(&a),
    );
    panel.find("Next in queue").expect("the next song");
}

#[test]
fn a_like_on_liked_songs_clears_the_selection() {
    let mut a = test_app();
    loaded(&mut a, "songs", (songs("abc"), 3usize));
    let liked = Song {
        starred: true,
        ..song("a")
    };
    loaded(&mut a, "lib", lib(vec![], vec![liked]));
    let _ = a.update(Message::Nav("liked".into()));
    a.pick("liked".into(), 0, Modifiers::empty());
    send(&mut a, [star(SONG, &["b"], true)]);
    assert_eq!(rows(&a, "liked"), "ba");
    assert!(a.selection.is_none() && a.picked.is_empty());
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
    assert_eq!(a.picked.len(), 5);
    a.popular_all = true;
    send(&mut a, [key("C+A")]);
    assert_eq!(a.picked.len(), 10);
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
    a.popular_all = true;
    send(&mut a, [key("C+A")]);
    let mut ui = window_ui(&a);
    let (_, less) = text_with(&mut ui, "Show less");
    ui.point_at(less.center());
    let moved = iced::mouse::Event::CursorMoved {
        position: less.center(),
    };
    let moved = std::iter::once(iced::Event::Mouse(moved));
    ui.simulate(moved.chain(iced_test::simulator::click()));
    let messages: Vec<_> = ui.into_messages().collect();
    messages.into_iter().for_each(|m| drop(a.update(m)));
    assert!(!a.popular_all);
    let _ = a.update(Message::RowMenu("artist:x".into(), 0));
    let Some(MenuKind::Song(picked, _)) = a.menu.map(|menu| menu.kind) else {
        panic!("no song menu");
    };
    assert_eq!(ids(&picked), "a");
}

#[test]
fn the_all_tab_of_search_keeps_no_hidden_selection() {
    let mut a = test_app();
    let found: Trio = (vec![], vec![], songs("abcdefghijkl"));
    loaded(&mut a, "search:a", found);
    let _ = a.update(Message::Nav("search:a".into()));
    let _ = a.update(Message::RowMenu("search:a".into(), 8));
    assert!(a.menu.is_some());
    send(&mut a, [Message::MenuClose, key("C+A")]);
    let _ = a.update(Message::Arrow(false, Modifiers::empty()));
    assert!(a.selection.is_none() && a.picked.is_empty());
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
fn index_sorts_ignore_accents_and_articles_as_the_server() {
    let names = |list: &[&str]| -> serde_json::Value {
        let rows = list.iter().enumerate();
        rows.map(|(i, name)| json!({"id": i.to_string(), "name": name, "title": name}))
            .collect()
    };
    let artists = names(&["Zed", "The Beatles", "Édith Piaf", "abba"]);
    let albums = names(&["La Vie", "Help", "Éclair", "Øresund"]);
    let songs = names(&["The Apple", "Éclair", "Dos"]);
    let c = Catalog::new("scan".into(), (item(artists), item(albums), item(songs)));
    let order = |key: &str| {
        c.order(key)
            .expect("an order")
            .iter()
            .map(u32::to_string)
            .collect::<String>()
    };
    assert_eq!(order("artists"), "3120");
    assert_eq!(order("albums:name"), "2130");
    assert_eq!(order("songs:name"), "210");
}

#[test]
fn index_sorts_read_curly_quotes_and_dashes_as_plain_ones_as_the_server() {
    let titles = [
        "Don't Stop",
        "Don\u{2019}t Go",
        "Don't Cry",
        "\u{201c}B\u{201d}",
        "\"A\"",
        "A\u{2013}B",
        "A-C",
    ];
    let order = catalog::by_text(&titles, catalog::range(titles.len()), |title| {
        (title, false)
    });
    assert_eq!(order, [4, 3, 5, 6, 2, 1, 0]);
}

#[test]
fn the_artist_sort_of_the_index_puts_compilations_last_as_the_server() {
    let albums = json!([
        {"id": "0", "name": "Beta", "artist": "Zed", "year": 2001},
        {"id": "1", "name": "Alpha", "artist": "Zed", "year": 2010},
        {"id": "2", "name": "Mix", "artist": "Various Artists", "isCompilation": true},
        {"id": "3", "name": "Omega", "artist": "Abe", "year": 2010},
    ]);
    let c = Catalog::new("scan".into(), (vec![], item(albums), vec![]));
    let order = c.order("albums:artist").expect("an order");
    assert_eq!(order.iter().map(u32::to_string).collect::<String>(), "3102");
}

#[test]
fn the_album_sort_keeps_albums_with_the_same_name_apart() {
    let track = |album: &str, track| Song {
        album: "Hits".into(),
        album_id: album.into(),
        track,
        ..song(&format!("{album}{track}"))
    };
    let songs = vec![track("b", 1), track("a", 2), track("b", 2), track("a", 1)];
    let c = Catalog::new("scan".into(), (vec![], vec![], songs.clone()));
    let order = c.order("songs:album").expect("an order");
    assert_eq!(ids(order.iter().map(|&i| &songs[i as usize])), "a1a2b1b2");
}

#[test]
fn an_album_belongs_to_each_of_its_album_artists() {
    let artists = json!([{"id": "j", "name": "J"}, {"id": "k", "name": "K"}]);
    let album: Album =
        item(json!({"id": "w", "artistId": "j", "artist": "J / K", "artists": artists}));
    assert!(album.by("j") && album.by("k") && !album.by("x"));
}

#[test]
fn a_song_without_an_artist_id_shows_its_artist() {
    let song: Song = item(json!({"id": "s", "title": "T", "artist": "Solo"}));
    assert_eq!(
        song.artists
            .iter()
            .map(|a| (&*a.id, &*a.name))
            .collect::<Vec<_>>(),
        [("", "Solo")]
    );
}

fn param(head: &str, key: &str) -> usize {
    let value = head.split(&format!("{key}=")).nth(1).expect("a parameter");
    let digits = value.split(|c: char| !c.is_ascii_digit()).next();
    digits.and_then(|n| n.parse().ok()).expect("a number")
}

fn rows_in(head: &str, rows: &[Value]) -> Value {
    let end = param(head, "_end").min(rows.len());
    json!(rows[param(head, "_start").min(end)..end])
}

fn scan_status(scan: &str) -> Value {
    let status = json!({"scanning": false, "lastScan": scan});
    json!({"subsonic-response": {"status": "ok", "scanStatus": status}})
}

#[tokio::test]
async fn the_index_takes_new_plays_and_ratings_from_the_server() {
    let url = serve(|head| {
        let plays = [
            json!({"id": "a", "playCount": 7, "playDate": "2"}),
            json!({"id": "b", "playDate": "1"}),
        ];
        let reply = match head {
            _ if head.contains("getScanStatus") => scan_status("S"),
            _ if head.contains("play_date") => rows_in(head, &plays),
            _ => rows_in(head, &[json!({"id": "b", "rating": 4, "ratedAt": "2"})]),
        };
        ("200 OK", reply.to_string())
    });
    let mut a = server_app(url, true);
    a.catalog = Some(Catalog::new(
        "S\n1\n1".into(),
        (vec![], vec![], songs("abc")),
    ));
    let t = a.check_index();
    let scan = |a: &App| a.catalog.as_ref().map(|c| c.marks.clone());
    drain(&mut a, t, |a| scan(a).as_deref() != Some("S\n1\n1")).await;
    assert_eq!(scan(&a).as_deref(), Some("S\n2\n2"));
    let songs = &a.catalog.as_ref().expect("an index").data.2;
    let marks: Vec<_> = songs
        .iter()
        .map(|s| (s.play_count, s.user_rating))
        .collect();
    assert_eq!(marks, [(7, 0), (0, 4), (0, 0)]);
}

#[tokio::test]
async fn the_index_takes_all_new_ratings_after_an_empty_mark() {
    let url = serve(|head| {
        let reply = match head {
            _ if head.contains("getScanStatus") => scan_status("S"),
            _ if head.contains("rated_at") => {
                let rows = [("b", 4, "2"), ("c", 2, "1")]
                    .map(|(id, rating, at)| json!({"id": id, "rating": rating, "ratedAt": at}));
                rows_in(head, &rows)
            }
            _ => json!([]),
        };
        ("200 OK", reply.to_string())
    });
    let mut a = server_app(url, true);
    let index = (vec![], vec![], songs("abc"));
    a.catalog = Some(Catalog::new("S\n\n".into(), index));
    let t = a.check_index();
    let scan = |a: &App| a.catalog.as_ref().map(|c| c.marks.clone());
    drain(&mut a, t, |a| scan(a).as_deref() != Some("S\n\n")).await;
    let songs = &a.catalog.as_ref().expect("an index").data.2;
    let ratings: Vec<_> = songs.iter().map(|s| s.user_rating).collect();
    assert_eq!(ratings, [0, 4, 2]);
    a.session.as_mut().expect("a session").server.native = false;
    assert!(a.check_index().is_none());
}

#[tokio::test]
async fn an_index_check_with_no_new_plays_or_ratings_asks_for_one_row_of_each() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let url = serve(move |head| {
        let line = head.lines().next().unwrap_or_default().to_string();
        let row = json!({"id": "a", "playDate": "2", "ratedAt": "2"});
        let reply = match head {
            _ if head.contains("getScanStatus") => scan_status("S"),
            _ => {
                log.lock().expect("the request log").push(line);
                rows_in(head, &vec![row; 30])
            }
        };
        ("200 OK", reply.to_string())
    });
    let mut a = server_app(url, true);
    a.catalog = Some(Catalog::new(
        "S\n2\n2".into(),
        (vec![], vec![], songs("abc")),
    ));
    let t = a.check_index();
    drain(&mut a, t, |_| false).await;
    let asked = asked.lock().expect("the request log");
    assert_eq!(asked.len(), 2, "{asked:?}");
    let one_row = |line: &String| param(line, "_start") == 0 && param(line, "_end") == 1;
    assert!(asked.iter().all(one_row), "{asked:?}");
    assert_eq!(a.catalog.as_ref().map(|c| &*c.marks), Some("S\n2\n2"));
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
    let liked = Song {
        play_count: 5,
        ..song("b")
    };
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
        drain(&mut a, t, |a| a.cache.contains_key(&key)).await;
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
    let session = a.session.as_mut().expect("a session");
    session.server.ext = vec!["songLyrics".into()];
    let t = a.update(task(|a| a.play_line("words:hold on", 0, true)));
    drain(&mut a, Some(t), |a| a.route == "lyrics").await;
    assert!(playing(&a) == "e" && a.position == 8.75, "{}", a.position);
    assert!(a.cache.contains_key("lyrics:e"));
    let t = a.request("words:bridge falls", 0);
    drain(&mut a, t, |a| a.cache.contains_key("words:bridge falls")).await;
    let _ = a.update(Message::Nav("search:bridge".into()));
    let t = a.update(task(|a| a.play_line("words:bridge falls", 0, true)));
    let _ = a.update(Message::Play(songs("x"), 0, String::new(), 0.0));
    drain(&mut a, Some(t), |a| a.cache.contains_key("lyrics:f")).await;
    assert!(playing(&a) == "x" && a.route == "search:bridge");
    let _ = a.update(task(|a| a.play_line("words:bridge falls", 0, true)));
    assert!(playing(&a) == "f" && a.position == 9.25, "{}", a.position);
    let data = (*a.catalog.as_ref().expect("an index").data).clone();
    a.catalog = Some(Catalog::new("\n\n".into(), data));
    let head = a.lyrics_head().expect("a lyrics head");
    let text = std::fs::read_to_string(&file).expect("the lyrics file");
    let (_, rest) = text.split_once('\n').expect("a head line");
    std::fs::write(&file, format!("{head}\n{rest}")).expect("a new head");
    let t = a.request("words:light", 0);
    drain(&mut a, t, |a| a.cache.contains_key("words:light")).await;
    let (found, _) = a.data::<LyricHits>("words:light").expect("lyrics hits");
    assert_eq!(ids(found), "b");
    a.catalog = Some(Catalog::new("T\n\n".into(), (vec![], vec![], songs("ab"))));
    let t = a.request("words:my", 0);
    drain(&mut a, t, |a| a.cache.contains_key("words:my")).await;
    assert!(a.data::<LyricHits>("words:my").is_none());
    a.cfg.settings.lyrics_search = false;
    let t = a.load_lyrics();
    drain(&mut a, t, |_| false).await;
    assert!(!file.exists() && a.lyrics.status.is_empty());
}

#[test]
fn popular_has_the_songs_of_the_own_albums_of_an_artist() {
    let mut a = test_app();
    let album = json!([{"id": "h", "artistId": "host", "artist": "Host"}]);
    let guest = Song {
        album_id: "h".into(),
        artist_id: "guest".into(),
        ..song("g")
    };
    a.catalog = catalog(item(album), vec![guest, song("x")]);
    let top = a.local("top:host").expect("top");
    assert_eq!(ids(top.downcast_ref::<Vec<Song>>().expect("tracks")), "g");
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
    (a.volume, a.loud, a.muted) = (0.0, 0.3, true);
    drop(crate::pages::apply_settings(
        &mut a,
        Some(r#"{"volume": 0.5}"#.into()),
    ));
    assert_eq!((a.volume, a.loud, a.muted), (0.5, 0.5, false));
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
fn a_shortcut_from_version_0_1_keeps_its_keys() {
    let text = r#"{"settings": {"keys": {"lib_find": "C+Alt+G"}}}"#;
    let cfg: Config = serde_json::from_str(text).expect("a config");
    let old = &cfg.settings;
    assert_eq!(
        old.keys.get("library_search").map(String::as_str),
        Some("C+Alt+G")
    );
    let copy = serde_json::to_string(old).expect("settings are JSON");
    let pasted = crate::pages::parse_settings(&copy, old);
    assert!(pasted.is_ok(), "{pasted:?}");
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

#[test]
fn a_settings_paste_from_version_0_1_keeps_its_keys() {
    let copy = r#"{"zoom": 1.25, "keys": {"lib_find": "C+Alt+G"}}"#;
    let pasted = crate::pages::parse_settings(copy, &config::Settings::default());
    let keys = pasted.expect("settings").keys;
    assert_eq!(keys, [("library_search".into(), "C+Alt+G".into())].into());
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

#[test]
fn a_cache_clear_drops_the_media_art_file() {
    let rt = tokio::runtime::Runtime::new().expect("a runtime");
    let handle = rt.handle().clone();
    rt.shutdown_background();
    let _runtime = handle.enter();
    let mut a = test_app();
    a.os.art = Some("file:///covers/a".into());
    let _ = a.clear_cache();
    assert!(a.os.art.is_none());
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
    let mut a = server_app(url, true);
    a.cfg.settings.lyrics_search = true;
    a.catalog = Some(Catalog::new("S\n\n".into(), (vec![], vec![], songs("a"))));
    let t = a.load_lyrics();
    drain_all(&mut a, t, |a| a.lyrics.status.contains("ready")).await;
    let t = a.clear_cache();
    drain_all(&mut a, t, |_| false).await;
    let t = a.request("words:hello", 0);
    drain(&mut a, t, |a| a.cache.contains_key("words:hello")).await;
    let (found, _) = a.data::<LyricHits>("words:hello").expect("lyrics hits");
    assert_eq!(ids(found), "a");
}

#[tokio::test]
async fn an_expired_session_during_the_index_check_checks_the_index_again() {
    let scan = r#"{"subsonic-response":{"status":"ok","scanStatus":{"lastScan":"1"}}}"#;
    let url = serve(move |head| match head.contains("/api/") {
        true => ("401 Unauthorized", String::new()),
        false => ("200 OK", scan.into()),
    });
    let mut a = server_app(url, true);
    let t = a.check_index();
    drain(&mut a, t, |a| !a.renewal.keys.is_empty()).await;
    assert!(a.toast.is_none() && a.renewal.keys == ["lib"]);
    assert!(a.index_due.is_some_and(|due| due <= Instant::now()));
}

#[tokio::test]
async fn an_index_check_that_the_network_stopped_runs_again_at_the_next_library_load() {
    let gone = TcpListener::bind("127.0.0.1:0").expect("bind");
    let away = format!("http://{}", gone.local_addr().expect("address"));
    drop(gone);
    let mut a = server_app(away, true);
    let t = a.check_index();
    drain(&mut a, t, |a| a.toast.is_some()).await;
    assert!(a.index_due.is_some_and(|due| due <= Instant::now()));
}

#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn forget_with_no_credential_store_is_no_error() {
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent") };
    let forgot = config::forget("x");
    assert!(forgot.is_ok(), "{forgot:?}");
}

#[tokio::test]
async fn a_late_login_reply_after_a_new_submit_is_dropped() {
    let mut a = test_app();
    (a.login.url, a.login.user) = ("http://127.0.0.1:9".into(), "u".into());
    let first = a.submit_login();
    a.login.busy = false;
    let _second = a.submit_login();
    drain(&mut a, first, |_| false).await;
    assert!(
        a.login.busy && a.login.error.is_empty(),
        "{}",
        a.login.error
    );
}

#[tokio::test]
async fn a_login_ignores_the_spaces_around_the_username() {
    let url = serve(|head| {
        let status = either(head.contains("&u=u&"), "ok", "failed");
        let reply = json!({"subsonic-response": {"status": status, "error": {"code": 40}}});
        ("200 OK", reply.to_string())
    });
    let session = Session::login(&url, " u ", "").await.expect("a login");
    assert_eq!(session.server.user, "u");
}

#[test]
fn the_genre_list_shows_a_genre_one_time_in_any_case() {
    let mut a = test_app();
    let albums = [
        ("a", "Rock"),
        ("b", "rock"),
        ("c", "Jazz"),
        ("d", "électro"),
        ("e", "ÉLECTRO"),
    ];
    let albums = albums.map(|(id, genre)| item(json!({"id": id, "genre": genre})));
    a.catalog = Some(Catalog::new(
        "S\n\n".into(),
        (vec![], albums.to_vec(), vec![]),
    ));
    let _ = a.request("genres", 0);
    let genres = a
        .data::<Vec<crate::api::Genre>>("genres")
        .expect("the genres");
    let names: Vec<&str> = genres.iter().map(|g| &*g.name).collect();
    assert_eq!(names.len(), 3, "{names:?}");
    let _ = a.request("genre:Électro", 0);
    let rows = a.data::<Vec<u32>>("genre:Électro").expect("the genre page");
    assert_eq!(rows.len(), 2);
}

#[tokio::test]
async fn a_rename_after_a_failed_change_restores_the_queue_name() {
    let url = serve(|head| {
        let status = either(head.contains("songIdToAdd"), "failed", "ok");
        let reply = json!({"subsonic-response": {"status": status, "error": {"code": 0}}});
        ("200 OK", reply.to_string())
    });
    let mut a = server_app(url, false);
    put(&mut a, "lib", lib(vec![playlist("p", "v1")], vec![]));
    (a.queue_page, a.queue_name) = (MIX.into(), "Mix".into());
    let add = a.change_rows("p".into(), vec!["s".into()], Vec::new());
    let rename = Message::EditPlaylist("p".into(), "New".into(), String::new(), false);
    let second = a.update(rename);
    drain(&mut a, batch![add, second], |a| a.dirty.is_empty()).await;
    assert_eq!(a.playlist("p").map(|p| &*p.name), Some("Mix"));
    assert_eq!(a.queue_name, "Mix");
}

#[test]
fn a_banner_in_a_narrow_pane_keeps_a_crop_with_pixels() {
    use ::image::{ImageFormat, Rgb, RgbImage};
    let mut a = test_app();
    a.route = "artist:ar1".into();
    let artist = item::<Artist>(json!({"id": "ar1", "name": "n"}));
    put(&mut a, "artist:ar1", (artist, Vec::<Album>::new()));
    put(&mut a, "banner:n", String::from("https://x/a.jpg"));
    let st = &mut a.cfg.settings;
    (st.zoom, st.window, st.panels.1) = (1.5, (800.0, 600.0), 420.0);
    a.panel = panel::PLAYING;
    let key = banner(&a).expect("a banner");
    let img = RgbImage::from_fn(1000, 562, |x, y| Rgb([x as u8, y as u8, 99]));
    let mut jpeg = std::io::Cursor::new(Vec::new());
    img.write_to(&mut jpeg, ImageFormat::Jpeg).expect("a JPEG");
    let file = config::dir("cache").join("narrow");
    let raw = bytes::Bytes::from(jpeg.into_inner());
    let (_, image, _) = decode(raw, &key, LARGE, None, &file).expect("a banner");
    let image::Handle::Rgba { width, height, .. } = image else {
        panic!("a cropped banner has pixels")
    };
    assert!(width > 0 && height > 0, "{key} {width}x{height}");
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
async fn a_key_press_closes_an_open_settings_list() {
    let _input = INPUT.lock().await;
    use iced::keyboard::key::Named::Escape;
    let mut a = test_app();
    let _ = a.update(Message::Nav("settings".into()));
    a.playlist_search = Some("zoom".into());
    let size = (1280.0, 800.0);
    a.cfg.settings.window = size;
    for key in [false, true] {
        a.cfg.settings.zoom = 1.0;
        let view = a.view(window::Id::unique());
        let mut ui = ui(size, view);
        let click = |ui: &mut iced_test::Simulator<_>, y| {
            let position = iced::Point::new(1056.0, y);
            ui.point_at(position);
            let moved = iced::Event::Mouse(iced::mouse::Event::CursorMoved { position });
            ui.simulate(std::iter::once(moved).chain(iced_test::simulator::click()));
        };
        click(&mut ui, 221.0);
        if key {
            assert_eq!(ui.tap_key(Escape), iced::event::Status::Captured);
            assert!(PICKED.swap(false, Relaxed));
        }
        click(&mut ui, 253.0);
        ui.into_messages().for_each(|m| drop(a.update(m)));
        assert_eq!(a.cfg.settings.zoom, either(key, 1.0, 0.8));
    }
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
    let mut a = test_app();
    let _ = a.update(Message::Nav("profile".into()));
    let pages = a.history.len();
    let _ = a.update(crate::view::open_menu(MenuKind::User));
    let _ = a.update(Message::Nav("profile".into()));
    assert!(a.menu.is_none() && a.history.len() == pages);
}

#[tokio::test]
async fn back_to_search_does_not_use_the_offset_of_another_tab() {
    let mut a = test_app();
    let _ = a.update(Message::Nav("search:x".into()));
    let _ = a.show_tab(1);
    a.at.set(900.0);
    let _ = a.update(task(|a| a.scrolled(900.0, 600.0)));
    let _ = a.update(Message::Nav("settings".into()));
    let _ = a.update(Message::Back);
    assert_eq!((a.search_tab, a.scrolls.get("search:x")), (0, None));
}

#[tokio::test]
async fn a_submenu_opens_level_with_its_item() {
    let _input = INPUT.lock().await;
    use iced::mouse::Event::CursorMoved;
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
    let mut a = server_app(url, true);
    a.cfg.settings.lyrics_search = true;
    a.catalog = Some(Catalog::new("L\n\n".into(), (vec![], vec![], songs("a"))));
    let _ = std::fs::remove_file(crate::api::cache_dir("lyrics"));
    let t = Task::batch([a.load_lyrics(), a.check_index()].into_iter().flatten());
    drain_all(&mut a, t, |a| a.lyrics.status.contains("ready")).await;
    assert_eq!(loads.load(Relaxed), 1);
}

#[tokio::test]
async fn an_expired_session_during_the_lyrics_load_causes_a_new_login() {
    let _disk = DISK.lock().await;
    let url = serve(|_| ("401 Unauthorized", String::new()));
    let mut a = server_app(url, true);
    a.cfg.settings.lyrics_search = true;
    a.catalog = Some(Catalog::new("L\n\n".into(), (vec![], vec![], songs("a"))));
    let _ = std::fs::remove_file(crate::api::cache_dir("lyrics"));
    let t = a.load_lyrics();
    drain_all(&mut a, t, |a| !a.lyrics.status.is_empty()).await;
    assert_eq!(a.renewal.keys, ["lib"]);
    assert!(a.index_due.is_some_and(|due| due <= Instant::now()));
}

fn ui<'a>(
    size: impl Into<iced::Size>,
    view: impl Into<crate::theme::El<'a>>,
) -> iced_test::Simulator<'a, Message> {
    let fonts = crate::theme::FONTS.map(Into::into).into();
    let default_font = crate::theme::figtree(iced::font::Weight::Normal);
    let settings = iced::Settings {
        fonts,
        default_font,
        ..Default::default()
    };
    iced_test::Simulator::with_size(settings, size, view)
}

fn window_ui(a: &App) -> iced_test::Simulator<'_, Message> {
    ui(a.view_size(), a.view(window::Id::unique()))
}

fn text_with(ui: &mut iced_test::Simulator<'_, Message>, start: &str) -> (String, iced::Rectangle) {
    use iced_test::selector::Candidate;
    let text = ui.find(|found: Candidate<'_>| match found {
        Candidate::Text {
            content, bounds, ..
        } if content.starts_with(start) => Some((content.to_string(), bounds)),
        _ => None,
    });
    text.expect(start)
}

fn pane_right(a: &App) -> f32 {
    16.0 + a.library_width() + a.pane_w()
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
    let full = crate::theme::width(&facts, 14.0, iced::font::Weight::Normal);
    let facts = ui.find(facts.as_str()).expect("the album facts").bounds();
    let right = pane_right(&a);
    assert!(
        facts.width >= full.floor() && facts.x + facts.width <= right,
        "{facts:?} {full}"
    );
}

#[test]
fn the_album_header_keeps_the_artist_in_a_narrow_pane() {
    let mut a = test_app();
    (a.cfg.settings.window, a.cfg.settings.zoom) = ((800.0, 600.0), 1.5);
    let name = "Long artist name ".repeat(4);
    let album = json!({"id": "al", "name": "A", "artist": name, "songCount": 24, "duration": 5000, "year": 2000});
    let _ = a.update(Message::Nav("album:al".into()));
    put(&mut a, "album:al", (item::<Album>(album), songs("ab")));
    let mut ui = window_ui(&a);
    let (facts, at) = text_with(&mut ui, crate::pages::DOT);
    let (artist, by) = text_with(&mut ui, "Long artist");
    let ink = crate::theme::width(&facts, 14.0, iced::font::Weight::Normal);
    assert!(
        by.y == at.y && by.x < at.x,
        "{artist} {by:?} {facts} {at:?}"
    );
    assert!(at.x + ink <= pane_right(&a), "{facts} {at:?}");
}

#[test]
fn the_right_panel_gives_way_to_the_page_in_a_small_window() {
    for (zoom, shown) in [(1.0, true), (1.1, false), (1.5, false)] {
        let mut a = test_app();
        (a.cfg.settings.window, a.cfg.settings.zoom) = ((800.0, 600.0), zoom);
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
    assert!(at.x + crate::theme::width(&title, 24.0, iced::font::Weight::Bold) <= all.x);
}

#[test]
fn the_playlist_header_shows_the_owner_line_with_any_description() {
    let words = "Words of a long description ";
    for (width, comment, repeat) in [(800.0, "", 0), (1280.0, words, 9), (1280.0, "W", 300)] {
        let mut a = test_app();
        a.cfg.settings.window = (width, 800.0);
        let mut list = playlist("p", "c");
        (list.owner, list.song_count, list.duration) = ("Owner".into(), 2, 120.0);
        list.comment = comment.repeat(repeat);
        let _ = a.update(Message::Nav("playlist:p".into()));
        put(&mut a, "playlist:p", (list, songs("ab")));
        let mut ui = window_ui(&a);
        let facts = format!("{}2 songs, 2 min 0 sec", crate::pages::DOT);
        let full = crate::theme::width(&facts, 14.0, iced::font::Weight::Normal);
        let facts = ui.find(facts.as_str()).expect("the facts").bounds();
        let bottom = 64.0 + crate::pages::hero_h(&a);
        let fits = facts.y + facts.height <= bottom && facts.x + facts.width <= pane_right(&a);
        assert!(
            fits && facts.width >= full.floor(),
            "{width} {facts:?} {bottom}"
        );
    }
}

#[test]
fn the_top_search_result_cuts_a_long_artist_name() {
    let mut a = test_app();
    let _ = a.update(Message::Nav("search:x".into()));
    let found: Song = item(json!({"id": "s", "title": "x", "artist": "W".repeat(300)}));
    put(
        &mut a,
        "search:x",
        (Vec::<Artist>::new(), Vec::<Album>::new(), vec![found]),
    );
    let mut ui = window_ui(&a);
    let (line, at) = text_with(&mut ui, &format!("Song{}", crate::pages::DOT));
    let width = crate::theme::width(&line, 14.0, iced::font::Weight::Normal);
    assert!(at.x + width <= pane_right(&a), "{at:?} {width}");
}

#[test]
fn the_kind_tags_of_the_search_results_keep_their_text_in_a_narrow_pane() {
    use iced_test::selector::Candidate;
    let mut a = test_app();
    (a.cfg.settings.window, a.cfg.settings.zoom) = ((800.0, 600.0), 0.9);
    a.panel = panel::QUEUE;
    put(
        &mut a,
        "lib",
        lib(vec![playlist("p", "v1"), playlist("q", "v1")], vec![]),
    );
    let _ = a.update(Message::Nav("search:mix".into()));
    put(&mut a, "search:mix", (vec![], vec![], songs("ab")) as Trio);
    let mut tags = Vec::new();
    let _ = window_ui(&a).find(|found: Candidate<'_>| {
        if let Candidate::Text {
            content, bounds, ..
        } = found
            && ["Playlist", "Song"].contains(&content)
            && bounds.height < 16.0
        {
            tags.push((content.to_owned(), bounds));
        }
        None::<()>
    });
    assert!(tags.iter().any(|(tag, _)| tag == "Playlist"), "{tags:?}");
    for (tag, at) in tags {
        let ink = crate::theme::width(&tag, 12.0, iced::font::Weight::Bold);
        assert!(at.width >= ink, "{tag} {at:?} {ink}");
    }
}

#[test]
fn the_view_button_of_a_playlist_stays_in_a_narrow_pane() {
    let mut a = test_app();
    (a.cfg.settings.window, a.panel) = ((800.0, 600.0), panel::QUEUE);
    put(&mut a, "lib", lib(vec![playlist("p", "v1")], vec![]));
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
        let mut a = test_app();
        (a.cfg.settings.window, a.cfg.settings.zoom) = ((800.0, 600.0), zoom);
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
fn a_long_lyrics_word_wraps_in_the_column() {
    let mut a = test_app();
    (a.queue, a.index) = (songs("a").into(), 0);
    let _ = a.update(Message::Nav("lyrics".into()));
    let word = "W".repeat(40);
    let line = json!([{"line": [{"value": word}, {"value": "after"}]}]);
    put(&mut a, "lyrics:a", item::<Vec<crate::api::Lyrics>>(line));
    let mut ui = window_ui(&a);
    let at = ui.find(word.as_str()).expect("the lyrics line").bounds();
    let size = a.cfg.settings.lyrics_size * 1.5;
    let lines = (crate::theme::width(&word, size, iced::font::Weight::Bold) / at.width).ceil();
    assert!(at.height >= lines * size * 1.2 - 1.0, "{at:?} {lines}");
}
#[tokio::test]
async fn the_settings_labels_do_not_overlap_the_controls_in_a_narrow_pane() {
    use iced::font::Weight::Normal;
    for (width, panel) in [
        (800.0, panel::PLAYING),
        (800.0, 0),
        (1100.0, panel::PLAYING),
    ] {
        let mut a = test_app();
        (a.cfg.settings.window, a.panel) = ((width, 600.0), panel);
        let _ = a.update(Message::Nav("settings".into()));
        let mut ui = window_ui(&a);
        for label in ["ReplayGain", "Gain for tracks without ReplayGain"] {
            let at = ui.find(label).expect("a settings label").bounds();
            let words = label
                .split(' ')
                .map(|word| crate::theme::width(word, 14.0, Normal));
            let lines = (crate::theme::width(label, 14.0, Normal) / at.width).ceil();
            let tall = at.height >= lines * 14.0 * 1.3 - 1.0;
            assert!(
                tall && words.fold(0.0, f32::max) <= at.width,
                "{width} {panel} {label} {at:?}"
            );
        }
    }
}
#[test]
fn a_long_artist_name_wraps_in_the_now_playing_cards() {
    use iced_test::selector::Candidate;
    let mut a = test_app();
    let name = "W".repeat(60);
    let artists = json!([{"id": "ar", "name": name}, {"id": "b", "name": "B"}]);
    let found = json!({"id": "s", "title": "t", "artist": name, "artists": artists});
    (a.queue, a.index, a.panel) = (vec![item(found)].into(), 0, panel::PLAYING);
    let mut ui = window_ui(&a);
    let mut names = Vec::new();
    let _ = ui.find(|found: Candidate<'_>| match found {
        Candidate::Text {
            content, bounds, ..
        } if content == name => {
            names.push(bounds);
            None::<()>
        }
        _ => None,
    });
    let full = crate::theme::width(&name, 16.0, iced::font::Weight::Normal);
    assert_eq!(names.len(), 2);
    for at in names {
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
    (a.queue, a.index, a.panel) = (vec![found].into(), 0, panel::PLAYING);
    let mut ui = window_ui(&a);
    assert!(ui.find("Credits").is_ok() && ui.find("Follow").is_err());
}

#[test]
fn a_quick_search_row_keeps_the_name_left_of_the_kind_at_a_large_zoom() {
    let mut a = test_app();
    (a.cfg.settings.window, a.cfg.settings.zoom) = ((800.0, 600.0), 1.5);
    let name = "Words of a long album name ".repeat(4);
    let album = item::<Album>(json!({"id": "al", "name": name}));
    put(&mut a, "home", [vec![album], vec![], vec![], vec![]]);
    (a.modal, a.quick_text) = (Some(("".into(), modal::QUICK)), Some(String::new()));
    let mut ui = window_ui(&a);
    let (shown, at) = text_with(&mut ui, "Words");
    let right = at.x + crate::theme::width(&shown, 16.0, iced::font::Weight::Medium);
    let kind = ui.find("Album").expect("the kind tag").bounds();
    assert!(right <= kind.x, "{at:?} {right} {kind:?}");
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
        let full = crate::theme::width(length, 14.0, iced::font::Weight::Normal);
        let at = ui.find(length).expect("a song length").bounds();
        assert!(at.width >= full.floor(), "{length} {at:?} {full}");
    }
}

#[test]
fn folder_track_numbers_count_only_the_songs() {
    let mut a = test_app();
    let dir = |id: &str| Song {
        is_dir: true,
        ..song(id)
    };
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
        let full = crate::theme::width(number, 16.0, iced::font::Weight::Normal);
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
    use iced_test::selector::Candidate;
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
fn the_full_screen_cover_stays_square_in_a_small_window() {
    use iced_test::selector::Candidate;
    let mut a = test_app();
    (a.cfg.settings.window, a.cfg.settings.zoom) = ((800.0, 600.0), 1.5);
    (a.queue, a.index, a.full) = (songs("a").into(), 0, true);
    let mut ui = window_ui(&a);
    let glyph = ui.find(crate::theme::icon::MUSIC.to_string());
    let glyph = glyph.expect("the cover glyph").bounds();
    let mut cover: Option<iced::Rectangle> = None;
    let _ = ui.find(|found: Candidate<'_>| {
        if let Candidate::Container { bounds, .. } = found
            && bounds.contains(glyph.center())
            && cover.is_none_or(|c| bounds.width * bounds.height < c.width * c.height)
        {
            cover = Some(bounds);
        }
        None::<()>
    });
    let cover = cover.expect("the cover");
    assert_eq!(cover.width.round(), cover.height.round(), "{cover:?}");
}

#[test]
fn a_long_source_name_stays_on_one_line_in_full_screen() {
    let mut a = test_app();
    (a.queue, a.index, a.full) = (songs("a").into(), 0, true);
    a.queue_name = "Words of a long playlist name ".repeat(12);
    let mut ui = window_ui(&a);
    let (_, at) = text_with(&mut ui, "Words");
    assert!(at.height < 2.0 * 14.0, "{at:?}");
}

#[test]
fn a_long_word_wraps_in_the_lyrics_preview() {
    let mut a = test_app();
    (a.queue, a.index, a.panel) = (songs("a").into(), 0, panel::PLAYING);
    let word = "W".repeat(40);
    let line = json!([{"line": [{"value": word}]}]);
    put(&mut a, "lyrics:a", item::<Vec<crate::api::Lyrics>>(line));
    let mut ui = window_ui(&a);
    let at = ui.find(word.as_str()).expect("the lyrics line").bounds();
    let full = crate::theme::width(&word, 24.0, iced::font::Weight::Bold);
    let right = 16.0 + a.library_width() + a.pane_w() + 8.0 + a.right_w() - 32.0;
    assert!(
        at.height >= 2.0 * 24.0 * 1.3 - 1.0 && at.x + at.width <= right,
        "{at:?} {full} {right}"
    );
}

#[test]
fn a_menu_and_its_submenu_stay_in_a_small_window() {
    use iced_test::selector::Candidate;
    let mut a = test_app();
    (a.cfg.settings.window, a.cfg.settings.zoom) = ((800.0, 600.0), 1.5);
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
        let mut a = test_app();
        (a.cfg.settings.window, a.cfg.settings.zoom) = ((800.0, 600.0), zoom);
        (a.queue, a.index, a.volume) = (songs("a").into(), 0, 0.8);
        let mut ui = window_ui(&a);
        let mut at = |glyph: char| ui.find(glyph.to_string()).expect("a button").bounds();
        let (mute, full) = (at(VOL2), at(FULL));
        let bar = full.x - mute.x - 32.0 - 8.0;
        assert!(bar >= 16.0, "{zoom} {mute:?} {full:?}");
        assert!(full.x + 24.0 <= a.view_size().0 - 8.0, "{zoom} {full:?}");
    }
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
    let position = ui.find("Speakers").expect("a device").bounds().center();
    ui.point_at(position);
    let moved = iced::Event::Mouse(iced::mouse::Event::CursorMoved { position });
    ui.simulate(std::iter::once(moved).chain(iced_test::simulator::click()));
    ui.into_messages().for_each(|m| drop(a.update(m)));
    let settings = a.cfg.settings;
    assert_eq!((settings.device, settings.device_name), speakers);
}

#[test]
fn a_long_device_name_stays_in_the_connect_panel() {
    use iced_test::selector::Candidate;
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
    let mut names = Vec::new();
    let _ = ui.find(|found: Candidate<'_>| match found {
        Candidate::Text {
            content, bounds, ..
        } if content.starts_with('W') => {
            names.push((content.to_string(), bounds));
            None::<()>
        }
        _ => None,
    });
    assert_eq!(names.len(), 3);
    for (name, at) in names {
        let shown = crate::theme::width(&name, 16.0, iced::font::Weight::Medium);
        let lines = at.height / (16.0 * 1.3);
        assert!(
            at.x + shown <= right - 8.0 && lines < 1.5,
            "{name} {at:?} {right}"
        );
    }
}

#[test]
fn the_radio_title_stays_left_with_no_stations() {
    use iced_test::selector::Candidate;
    let mut a = test_app();
    let _ = a.update(Message::Nav("radio".into()));
    let station: Song = item(json!({"id": "r", "name": "Station", "streamUrl": "http://x"}));
    let lefts = [vec![station], vec![]].map(|stations| {
        put(&mut a, "radio", stations);
        let mut ui = window_ui(&a);
        let pane = 16.0 + a.library_width();
        let title = ui.find(|found: Candidate<'_>| match found {
            Candidate::Text {
                content, bounds, ..
            } if content == "Radio stations" && bounds.x > pane => Some(bounds.x),
            _ => None,
        });
        title.expect("the page title").round()
    });
    assert_eq!(lefts[0], lefts[1]);
}

#[test]
fn the_album_sort_chips_wrap_in_a_narrow_pane() {
    use iced::font::Weight::Medium;
    for (width, panel) in [(800.0, 0), (1280.0, panel::PLAYING), (1280.0, 0)] {
        let mut a = test_app();
        (a.cfg.settings.window, a.panel) = ((width, 800.0), panel);
        let _ = a.update(Message::Nav("albums".into()));
        put(
            &mut a,
            "albums",
            (Vec::<Artist>::new(), albums(0..3), Vec::<Song>::new()),
        );
        let mut ui = window_ui(&a);
        let head = 64.0 + crate::pages::grid_y(&a);
        for label in ["Recently added", "Most played", "Random"] {
            let at = ui.find(label).expect("a sort chip").bounds();
            let full = crate::theme::width(label, 14.0, Medium);
            let fits = at.width >= full.floor() && at.x + at.width <= pane_right(&a);
            assert!(
                fits && at.y + at.height <= head,
                "{width} {label} {at:?} {head}"
            );
        }
    }
}

#[test]
fn the_search_chips_wrap_in_a_narrow_pane() {
    use iced::font::Weight::Medium;
    let mut a = test_app();
    (a.cfg.settings.window, a.cfg.settings.zoom) = ((800.0, 600.0), 1.5);
    a.cfg.settings.lyrics_search = true;
    let _ = a.update(Message::Nav("search:x".into()));
    let found: Song = item(json!({"id": "s", "title": "x"}));
    put(
        &mut a,
        "search:x",
        (Vec::<Artist>::new(), Vec::<Album>::new(), vec![found]),
    );
    let mut ui = window_ui(&a);
    let head = 64.0 + crate::pages::grid_y(&a);
    for label in ["All", "Playlists", "Lyrics"] {
        let at = ui.find(label).expect("a search chip").bounds();
        let full = crate::theme::width(label, 14.0, Medium);
        let fits = at.width >= full.floor() && at.x + at.width <= pane_right(&a);
        assert!(fits && at.y + at.height <= head, "{label} {at:?} {head}");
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
    use iced::font::Weight::Medium;
    let mut a = test_app();
    (a.cfg.settings.window, a.cfg.settings.zoom) = ((800.0, 600.0), 1.5);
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
        let full = crate::theme::width(label, 14.0, Medium);
        let fits = at.width >= full.floor() && at.x + at.width <= pane_right(&a);
        assert!(fits, "{label} {at:?}");
    }
}

#[tokio::test]
async fn a_click_in_the_queue_keeps_the_load_of_the_full_list() {
    let asked = Arc::new(AtomicU64::new(0));
    let count = asked.clone();
    let url = serve(move |head| {
        count.fetch_add(1, Relaxed);
        let rows = "abcdef".chars().filter(|_| head.contains("songOffset=0"));
        let rows: Vec<_> = rows.map(|id| json!({"id": id.to_string()})).collect();
        let found = json!({"status": "ok", "searchResult3": {"song": rows}});
        ("200 OK", json!({"subsonic-response": found}).to_string())
    });
    let mut a = server_app(url, false);
    a.cfg.settings.scrobble = false;
    let other = Message::Play(songs("xy"), 0, String::new(), 0.0);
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
async fn a_song_that_fades_into_the_next_song_counts_as_played() {
    for (by_time, part) in [(true, 50.0), (false, 100.0)] {
        let mut a = test_app();
        let settings = &mut a.cfg.settings;
        (settings.scrobble, settings.scrobble_by_time) = (true, by_time);
        (settings.scrobble_pct, settings.crossfade_secs) = (part, 6.0);
        let long = Song {
            duration: 180.0,
            ..song("a")
        };
        let _ = a.update(Message::Play(vec![long, song("b")], 0, String::new(), 0.0));
        a.listening.heard = 173.0;
        drop(a.listen(true));
        assert!(!a.plays.contains_key("a"));
        a.listening.heard = 174.3;
        let _ = a.audio_event(0, navify_audio::Event::Started("b".into()));
        assert_eq!((playing(&a), a.plays.get("a")), ("b", Some(&1)));
    }
}

#[tokio::test]
async fn a_new_play_of_the_last_song_at_a_line_counts_again() {
    let mut a = test_app();
    a.cfg.settings.scrobble = true;
    let long = vec![Song {
        duration: 600.0,
        ..song("a")
    }];
    let _ = a.update(Message::Play(long.clone(), 0, String::new(), 0.0));
    a.listening.heard = 100.0;
    let _ = a.update(Message::Play(songs("b"), 0, String::new(), 0.0));
    assert!(a.plays.is_empty());
    let _ = a.update(Message::Play(long.clone(), 0, String::new(), 0.0));
    a.listening.heard = 300.0;
    drop(a.listen(true));
    let _ = a.audio_event(0, navify_audio::Event::Ended);
    assert!(!a.loaded && a.plays["a"] == 1);
    let _ = a.update(Message::Play(long, 0, String::new(), 60.0));
    a.listening.heard = 300.0;
    drop(a.listen(true));
    assert_eq!((a.position, a.plays["a"]), (60.0, 2));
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
    use navify_audio::Event::Failed;
    let mut a = test_app();
    let _ = a.update(Message::Play(songs("abcd"), 0, String::new(), 0.0));
    a.position = 59.5;
    let _ = a.audio_event(0, Failed("b".into(), "down".into()));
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
    let _ = a.audio_event(0, Failed("c".into(), "down".into()));
    let _ = a.update(Message::Next(true));
    assert_eq!((playing(&a), a.playing), ("d", true));
    let play = Message::Play(songs("abc"), 0, String::new(), 0.0);
    send(&mut a, [play, Message::RemoveFromQueue(1)]);
    let _ = a.audio_event(0, Failed("b".into(), "down".into()));
    assert_eq!((playing(&a), a.playing), ("c", true));
}

#[test]
fn two_crops_of_one_photo_on_screen_keep_their_own_images() {
    let mut a = test_app();
    a.route = "artist:ar".into();
    let artist: Artist = item(json!({"id": "ar", "name": "A", "coverArt": "ar#h"}));
    put(&mut a, "artist:ar", (artist, Vec::<Album>::new()));
    put(
        &mut a,
        "info:ar",
        item::<Info>(json!({"biography": "Text"})),
    );
    a.modal = Some(("ar".into(), modal::ARTIST));
    drop(a.view(iced::window::Id::unique()));
    let _ = a.show_covers();
    let crops = a.covers.shown.iter().filter(|(id, _)| id.starts_with('b'));
    let crops: Vec<(String, u32)> = crops.cloned().collect();
    assert_eq!(crops.len(), 2, "{:?}", a.covers.shown);
    let images: Vec<_> = crops.iter().map(|_| cover(100)).collect();
    for ((id, size), image) in crops.iter().zip(&images) {
        a.covers.insert(id.clone(), *size, image.clone());
    }
    for ((id, size), image) in crops.iter().zip(&images) {
        let shown = a.covers.get(id, *size).map(|handle| handle.id());
        assert_eq!(shown, Some(image.1.id()), "{id}");
    }
}

#[tokio::test]
async fn a_cut_line_in_the_colors_file_gives_no_color() {
    use ::image::{ImageFormat, Rgb, RgbImage};
    let _disk = DISK.lock().await;
    let server = Server {
        id: "cut-colors".into(),
        url: "http://127.0.0.1:9".into(),
        ..Default::default()
    };
    let s = Session::new(server);
    let mut png = std::io::Cursor::new(Vec::new());
    let img = RgbImage::from_pixel(64, 64, Rgb([8, 120, 176]));
    img.write_to(&mut png, ImageFormat::Png).expect("a PNG");
    let colors = s.cover_file("", 0).with_file_name("colors");
    config::write(&s.cover_file("al#h", LARGE), png.get_ref(), false).expect("a cover");
    config::write(&colors, b"al#h 1a2", false).expect("a colors file");
    let mut a = App {
        session: Some(s),
        ..Default::default()
    };
    let load = a.want_covers(&[("al#h".into(), LARGE)]);
    drain(&mut a, load, |a| a.covers.get("al#h", LARGE).is_some()).await;
    let color = a.covers.color("al#h").map(Color::into_rgba8);
    assert_eq!(color, Some([8, 120, 176, 255]));
}

#[test]
fn a_scaled_cover_keeps_the_turn_of_its_exif_orientation() {
    use ::image::{ImageEncoder, Rgb, RgbImage, codecs::jpeg::JpegEncoder};
    let img = RgbImage::from_pixel(400, 200, Rgb([200, 40, 40]));
    let mut jpeg = Vec::new();
    let mut encoder = JpegEncoder::new(&mut jpeg);
    let turn_right = b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
    encoder
        .set_exif_metadata(turn_right.to_vec())
        .expect("EXIF");
    encoder.encode_image(&img).expect("a JPEG");
    let file = config::dir("cache").join("turned");
    let (_, image, _) = decode(jpeg.into(), "x", 192, None, &file).expect("a cover");
    let image::Handle::Bytes(_, scaled) = image else {
        panic!("a compressed cover")
    };
    let scaled = ::image::load_from_memory(&scaled).expect("a scaled cover");
    assert_eq!((scaled.width(), scaled.height()), (96, 192));
}

#[test]
fn a_scaled_cover_from_the_cache_keeps_the_color_of_its_caller() {
    use ::image::{ImageFormat, Rgb, RgbImage};
    let mut png = std::io::Cursor::new(Vec::new());
    let img = RgbImage::from_pixel(400, 400, Rgb([3, 141, 59]));
    img.write_to(&mut png, ImageFormat::Png).expect("a PNG");
    let png = bytes::Bytes::from(png.into_inner());
    let file = config::dir("cache").join("shared-scaled");
    let red = Some(Color::from_rgb8(200, 0, 0));
    for (id, color) in [("a", red), ("b", None), ("c", Some(Color::WHITE))] {
        let (got, ..) = decode(png.clone(), id, 192, color, &file).expect("a cover");
        assert_eq!(got, color, "{id}");
    }
}

#[tokio::test]
async fn covers_that_share_a_file_load_it_with_one_request() {
    use ::image::{ImageFormat, Rgb, RgbImage};
    use std::sync::atomic::AtomicUsize;
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    let _disk = DISK.lock().await;
    let mut png = std::io::Cursor::new(Vec::new());
    let img = RgbImage::from_pixel(64, 64, Rgb([8, 120, 176]));
    img.write_to(&mut png, ImageFormat::Png).expect("a PNG");
    let png = png.into_inner();
    let url = serve_bytes(move |head| {
        assert!(head.contains("getCoverArt"), "{head}");
        ASKED.fetch_add(1, Relaxed);
        std::thread::sleep(Duration::from_millis(100));
        ("200 OK", "image/png", png.clone())
    });
    let mut a = server_app(url, false);
    a.session.as_mut().expect("a session").server.id = "shared-file".into();
    let keys = [("o:ar#h".into(), LARGE), ("b11:o:ar#h".into(), LARGE)];
    let load = a.want_covers(&keys);
    let done = |a: &App| {
        keys.iter()
            .all(|(id, size)| a.covers.get(id, *size).is_some())
    };
    drain_all(&mut a, load, |a| done(a) && a.covers.want.is_empty()).await;
    assert_eq!(ASKED.load(Relaxed), 1);
}

#[tokio::test]
async fn a_cover_that_fails_while_the_server_is_away_loads_when_it_shows_again() {
    let _disk = DISK.lock().await;
    let gone = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", gone.local_addr().expect("address"));
    drop(gone);
    let mut a = server_app(url, false);
    a.session.as_mut().expect("a session").server.id = "away".into();
    let key = [("al#h".into(), 128)];
    let load = a.want_covers(&key);
    drain_all(&mut a, load, |a| a.covers.want.is_empty()).await;
    assert!(a.toast.is_some() && a.covers.failed.is_empty());
    assert!(a.want_covers(&key).is_some());
}

#[tokio::test]
async fn a_damaged_smaller_cover_on_disk_loads_each_size_one_time() {
    use ::image::{ImageFormat, Rgb, RgbImage};
    let _disk = DISK.lock().await;
    let mut png = std::io::Cursor::new(Vec::new());
    let img = RgbImage::from_pixel(64, 64, Rgb([8, 120, 176]));
    img.write_to(&mut png, ImageFormat::Png).expect("a PNG");
    let png = png.into_inner();
    let asked = Arc::new(AtomicU32::new(0));
    let count = asked.clone();
    let url = serve_bytes(move |head| {
        count.fetch_add(u32::from(head.contains("getCoverArt")), Relaxed);
        ("200 OK", "image/png", png.clone())
    });
    let mut a = server_app(url, false);
    a.session.as_mut().expect("a session").server.id = "damaged-small".into();
    let s = a.session.clone().expect("a session");
    for (keys, requests) in [
        (vec![("al#h".to_string(), LARGE)], 1),
        (vec![("al#h".into(), 128), ("al#h".into(), LARGE)], 2),
    ] {
        let _ = std::fs::remove_dir_all(crate::api::cache_dir("covers").join("damaged-small"));
        config::write(&s.cover_file("al#h", 128), b"damaged", false).expect("a file");
        a.covers = Covers::default();
        asked.store(0, Relaxed);
        let load = a.want_covers(&keys);
        drain_all(&mut a, load, |_| false).await;
        assert!(a.covers.want.is_empty());
        assert_eq!(asked.load(Relaxed), requests, "{keys:?}");
    }
}

#[test]
fn a_cover_bucket_follows_the_scale_of_the_screen() {
    let mut a = test_app();
    let id = iced::window::Id::unique();
    a.window.id = Some(id);
    assert_eq!(a.bucket(192.0), 192);
    drop(a.update(Message::Window(id, iced::window::Event::Rescaled(2.0))));
    assert_eq!((a.bucket(56.0), a.bucket(192.0)), (128, LARGE));
    a.cfg.settings.zoom = 1.25;
    drop(a.update(Message::Window(id, iced::window::Event::Rescaled(1.5))));
    assert_eq!((a.bucket(56.0), a.bucket(192.0)), (128, LARGE));
}

#[test]
fn an_opaque_png_becomes_a_jpeg_also_when_its_color_is_known() {
    use ::image::{ImageFormat, Rgb, RgbImage};
    let noise = |x: u32, y: u32| (x.wrapping_mul(7919) ^ y.wrapping_mul(104_729)) as u8;
    let img = RgbImage::from_fn(192, 192, |x, y| Rgb([noise(x, y), noise(y, x), 99]));
    let mut png = std::io::Cursor::new(Vec::new());
    img.write_to(&mut png, ImageFormat::Png).expect("a PNG");
    let raw = bytes::Bytes::from(png.into_inner());
    let file = config::dir("cache").join("known-color");
    for color in [None, Some(Color::BLACK)] {
        config::write(&file, &raw, false).expect("a cover");
        let (_, image, bytes) = decode(raw.clone(), "x", 192, color, &file).expect("a cover");
        let image::Handle::Bytes(_, jpeg) = image else {
            panic!("a compressed cover")
        };
        assert!(
            jpeg.starts_with(b"\xff\xd8") && bytes < raw.len(),
            "{color:?}"
        );
        assert_eq!(std::fs::read(&file).expect("a file"), *jpeg);
    }
}

#[tokio::test]
async fn a_click_on_a_skipped_last_row_plays_the_next_song_of_the_full_list() {
    let url = serve(|head| {
        let rows = "abcdef".chars().filter(|_| head.contains("songOffset=0"));
        let rows: Vec<_> = rows
            .map(|id| json!({"id": id.to_string(), "title": id.to_string()}))
            .collect();
        let found = json!({"status": "ok", "searchResult3": {"song": rows}});
        ("200 OK", json!({"subsonic-response": found}).to_string())
    });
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
        assert!(a.queue_page.is_empty() && a.queue_name == "t" && a.toast.is_some());
    }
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

#[test]
fn all_library_rows_show_in_a_tall_window() {
    let mut a = test_app();
    a.cfg.settings.window = (1280.0, 1600.0);
    let names = (0..14).map(|n| format!("List {n:02}"));
    let lists = names.map(|name| Playlist {
        name: name.as_str().into(),
        ..playlist(&name, "v1")
    });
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
    let position = iced::Point::new(name.x - 36.0, name.center_y());
    ui.point_at(position);
    let moved = iced::Event::Mouse(iced::mouse::Event::CursorMoved { position });
    ui.simulate(std::iter::once(moved).chain(iced_test::simulator::click()));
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
    put(&mut a, "lib", lib(vec![playlist("p", "")], vec![]));
    put(&mut a, "home", Home::default());
    (a.queue, a.queue_page, a.playing) = (songs("a").into(), "playlist:p".into(), false);
    a.hover = Some("lib:playlist:p".into());
    let mut ui = window_ui(&a);
    let (_, name) = text_with(&mut ui, "Mix");
    let position = iced::Point::new(name.x - 36.0, name.center_y());
    ui.point_at(position);
    let moved = iced::Event::Mouse(iced::mouse::Event::CursorMoved { position });
    ui.simulate(std::iter::once(moved).chain(iced_test::simulator::click()));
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
async fn the_genres_from_the_server_are_in_name_order_as_from_the_index() {
    let url = serve(|_| {
        let genres = json!([{"value": "Pop"}, {"value": "rock"}, {"value": "Jazz"}]);
        let reply = json!({"subsonic-response": {"status": "ok", "genres": {"genre": genres}}});
        ("200 OK", reply.to_string())
    });
    let mut a = server_app(url, false);
    let t = a.request("genres", 0);
    drain(&mut a, t, |a| a.cache.contains_key("genres")).await;
    let genres: &Vec<crate::api::Genre> = a.data("genres").expect("the genres");
    let names: Vec<_> = genres.iter().map(|g| g.name.as_str()).collect();
    assert_eq!(names, ["Jazz", "Pop", "rock"]);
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
        ("200 OK", json!({"subsonic-response": list}).to_string())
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
        assert_eq!(a.pending.contains("songs#100"), more, "{height}");
    }
}

#[test]
fn the_search_song_rows_start_at_the_list_top_when_the_chips_wrap() {
    let row_at = |window, lyrics_search| {
        let mut a = test_app();
        (a.cfg.settings.window, a.cfg.settings.zoom) = (window, 1.5);
        a.cfg.settings.lyrics_search = lyrics_search;
        let _ = a.update(Message::Nav("search:x".into()));
        let found: Vec<Song> = item(json!([{"id": "s", "title": "Found"}]));
        put(
            &mut a,
            "search:x",
            (Vec::<Artist>::new(), Vec::<Album>::new(), found),
        );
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
        assert!(a.selection.is_none() && a.picked.is_empty(), "{tab}");
        assert!(a.queue.is_empty(), "{tab}");
    }
}

struct Offset(f32);

impl iced::advanced::widget::operation::Scrollable for Offset {
    fn snap_to(&mut self, _: iced::widget::operation::RelativeOffset<Option<f32>>) {}
    fn scroll_to(&mut self, offset: AbsoluteOffset<Option<f32>>) {
        self.0 = offset.y.unwrap_or(self.0);
    }
    fn scroll_by(&mut self, _: AbsoluteOffset, _: iced::Rectangle, _: iced::Rectangle) {}
}

#[tokio::test]
async fn the_quick_search_keeps_the_chosen_row_in_view_in_a_small_window() {
    use iced::futures::StreamExt;
    use iced_test::{runtime::Action, selector::Candidate};
    let mut a = test_app();
    (a.cfg.settings.window, a.cfg.settings.zoom) = ((800.0, 600.0), 1.5);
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
        let mut actions = iced_test::runtime::task::into_stream(task).expect("a scroll");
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
    use iced::futures::StreamExt;
    use iced_test::{runtime::Action, selector::Candidate};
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
            let mut actions = iced_test::runtime::task::into_stream(task).expect("a focus");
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
    use iced::font::Weight::Bold;
    let found = |title: &str| item::<Song>(json!({"id": "s", "title": title, "artist": "A"}));
    for (title, cut) in [("Hit", false), (&*"Words of a long name ".repeat(4), true)] {
        let mut a = test_app();
        (a.cfg.settings.window, a.cfg.settings.zoom) = ((800.0, 600.0), 1.5);
        let _ = a.update(Message::Nav("search:x".into()));
        let page = (
            Vec::<Artist>::new(),
            Vec::<Album>::new(),
            vec![found(title)],
        );
        put(&mut a, "search:x", page);
        let mut ui = window_ui(&a);
        let (shown, at) = text_with(&mut ui, &title[..1]);
        assert_eq!(shown.ends_with('\u{2026}'), cut, "{shown}");
        let heart = ui.find(crate::theme::icon::SAVE.to_string());
        let heart = heart.expect("the heart button").bounds();
        let right = at.x + crate::theme::width(&shown, 24.0, Bold);
        assert!(
            right.round() <= heart.x.round(),
            "{shown} {right} {heart:?}"
        );
    }
}

#[test]
fn the_top_search_result_keeps_a_long_artist_name_left_of_the_follow_button() {
    use iced::font::Weight::Bold;
    let mut a = test_app();
    (a.cfg.settings.window, a.cfg.settings.zoom) = ((1280.0, 800.0), 1.0);
    let _ = a.update(Message::Nav("search:x".into()));
    let name = "Words of a long name ".repeat(4);
    let artists = item::<Vec<Artist>>(json!([{"id": "ar", "name": name}]));
    put(
        &mut a,
        "search:x",
        (artists, Vec::<Album>::new(), Vec::<Song>::new()),
    );
    let mut ui = window_ui(&a);
    let (shown, at) = text_with(&mut ui, "Words");
    let follow = ui.find("Follow").expect("the follow button").bounds();
    let right = at.x + crate::theme::width(&shown, 24.0, Bold);
    assert!(
        right.round() <= follow.x.round(),
        "{shown} {right} {follow:?}"
    );
}

#[test]
fn a_playlist_with_the_search_name_is_the_top_result_of_all() {
    let mut a = test_app();
    let trip = Playlist {
        name: "Road Trip".into(),
        ..playlist("p", "v1")
    };
    put(&mut a, "lib", lib(vec![trip], vec![]));
    let _ = a.update(Message::Nav("search:road trip".into()));
    let found: Vec<Song> = item(json!([{"id": "s", "title": "Trip on the road"}]));
    put(
        &mut a,
        "search:road trip",
        (Vec::<Artist>::new(), Vec::<Album>::new(), found),
    );
    let left = 16.0 + a.library_width();
    let list = window_ui(&a).find(|found: iced_test::selector::Candidate<'_>| match found {
        iced_test::selector::Candidate::Text {
            content, bounds, ..
        } if content == "Road Trip" && bounds.x > left => Some(bounds),
        _ => None,
    });
    let list = list.expect("the playlist in the results");
    let (_, song) = text_with(&mut window_ui(&a), "Trip on the road");
    assert!(list.y < song.y, "{list:?} {song:?}");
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
        let asked = a.pending.contains("words:x#0");
        assert_eq!(asked, indexed && !loading, "{indexed} {loading}");
    }
}

#[tokio::test]
async fn a_paragraph_mark_before_hebrew_in_a_playlist_name_keeps_the_app_running() {
    use iced::advanced::{Clipboard, clipboard::Kind, renderer::Headless};
    use iced::keyboard::Event::{KeyPressed, ModifiersChanged};
    use iced_test::runtime::user_interface::{Cache, UserInterface};
    struct Copied;
    impl Clipboard for Copied {
        fn read(&self, _: Kind) -> Option<String> {
            Some("b\u{2029}\u{5d1}".into())
        }
        fn write(&mut self, _: Kind, _: String) {}
    }
    let _input = INPUT.lock().await;
    let mut a = test_app();
    put(&mut a, "lib", lib(vec![playlist("p", "c")], vec![]));
    let _ = a.update(Message::Modal("p".into(), modal::EDIT));
    a.playlist_name = "zz".into();
    let field = window_ui(&a)
        .find("zz")
        .expect("the name field")
        .bounds()
        .center();
    let renderer = iced::Renderer::new(Default::default(), 16.into(), Some("tiny-skia"));
    let mut renderer = renderer.await.expect("a renderer");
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
    assert_eq!(a.playlist_name, "zz \u{5d0}b \u{5d1}");
    window_ui(&a)
        .find(a.playlist_name.as_str())
        .expect("the new name");
}

#[tokio::test]
async fn the_current_lyric_line_stays_in_view_when_the_pane_changes() {
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::operation::Scrollable;
    use iced::advanced::widget::{Id, Operation};
    use iced::{Rectangle, Vector, window::Event::RedrawRequested};
    use iced_test::runtime::user_interface::{Cache, UserInterface};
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
    a.queue = vec![Song {
        duration: 600.0,
        ..song("a")
    }]
    .into();
    let _ = a.update(Message::Nav("lyrics".into()));
    let words = "Words of a long line that wraps in a narrow column of lyrics";
    let lines = (0..60).map(|n| (Some(n * 5000), format!("{words} {n}")));
    let lyrics = crate::api::Lyrics {
        synced: true,
        offset: 0,
        lines: lines.collect(),
    };
    loaded(&mut a, "lyrics:a", vec![lyrics]);
    a.position = 200.5;
    let renderer = iced::Renderer::new(Default::default(), 16.into(), Some("tiny-skia"));
    let mut renderer = renderer.await.expect("a renderer");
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

#[test]
fn a_shortcut_closes_the_open_menu() {
    let mut a = test_app();
    loaded(&mut a, "songs", (songs("abc"), 3usize));
    let _ = a.update(Message::Nav("songs".into()));
    for combo in ["C+/", "C+A"] {
        a.modal = None;
        let _ = a.update(Message::RowMenu("songs".into(), 1));
        assert!(a.menu.is_some(), "{combo}");
        let _ = a.update(key(combo));
        assert!(a.menu.is_none(), "{combo}");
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

#[test]
fn each_button_of_the_playlist_dialog_takes_the_keyboard_focus() {
    use iced_test::selector::Candidate;
    let mut a = test_app();
    put(&mut a, "lib", lib(vec![playlist("p", "c")], vec![]));
    let _ = a.update(Message::Modal("p".into(), modal::EDIT));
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

#[test]
fn each_view_of_the_library_sort_menu_takes_the_keyboard_focus() {
    use iced_test::selector::Candidate;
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
    use iced_test::selector::Candidate;
    let mut a = test_app();
    let other = Server {
        id: "y".into(),
        name: "navidrome.music-library.home-server.example.org".into(),
        ..Default::default()
    };
    a.cfg.servers = vec![a.session.as_ref().expect("a session").server.clone(), other];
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
async fn song_radio_asks_before_it_loads_and_replaces_the_queue() {
    let similar = json!({"status": "ok", "similarSongs2": {"song": [{"id": "r"}, {"id": "s"}]}});
    let body = json!({ "subsonic-response": similar }).to_string();
    let url = serve(move |_| ("200 OK", body.clone()));
    let mut a = player_app();
    a.session = server_app(url, false).session;
    let _ = a.update(Message::Play(songs("q"), 0, "t".into(), 0.0));
    a.cfg.settings.confirm_queue = true;
    let _ = a.update(Message::Radio("q".into()));
    assert!(matches!(a.modal, Some((_, modal::REPLACE_QUEUE))));
    let _ = a.update(Message::MenuClose);
    let _ = a.update(Message::Radio("q".into()));
    let t = a.update(Message::Confirm);
    drain_all(&mut a, t, |a| queue(a) == "rs").await;
    assert!(a.modal.is_none() && playing(&a) == "r");
}

#[tokio::test]
async fn a_new_index_check_keeps_the_running_cover_prefetch() {
    let url = serve_bytes(|_| ("200 OK", "image/jpeg", vec![1]));
    let mut a = server_app(url, true);
    let covers = (0..3).map(|id| json!({"id": id.to_string(), "coverArt": format!("k{id}")}));
    a.catalog = catalog(item(covers.collect()), vec![]);
    let first = a.prefetch();
    assert!(first.is_some() && a.prefetch().is_none());
    let t = first.expect("a prefetch");
    drain_all(&mut a, t, |a| a.prefetch.is_none()).await;
    assert!(a.prefetch().is_some());
}

#[tokio::test]
async fn a_log_out_stops_the_cover_prefetch() {
    use iced::futures::StreamExt;
    let (asked, open) = (
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicBool::new(false)),
    );
    let (count, gate) = (asked.clone(), open.clone());
    let url = serve_bytes(move |head| {
        count.fetch_add(u32::from(head.contains("getCoverArt")), Relaxed);
        while !gate.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(10));
        }
        ("200 OK", "image/jpeg", vec![1])
    });
    let mut a = server_app(url, true);
    a.session.as_mut().expect("a session").server.id = "prefetch".into();
    let _ = std::fs::remove_dir_all(crate::api::cache_dir("covers").join("prefetch"));
    let covers = (0..30).map(|id| json!({"id": id.to_string(), "coverArt": format!("c{id}")}));
    a.catalog = catalog(item(covers.collect()), vec![]);
    let mut load = iced_test::runtime::task::into_stream(a.prefetch().expect("a prefetch"));
    let load =
        tokio::spawn(
            async move { while load.as_mut().expect("a stream").next().await.is_some() {} },
        );
    let limit = Instant::now() + Duration::from_secs(5);
    while asked.load(Relaxed) < 6 && Instant::now() < limit {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    drop(a.update(Message::LogOut));
    open.store(true, Relaxed);
    tokio::time::timeout(Duration::from_secs(5), load)
        .await
        .expect("an end")
        .expect("no panic");
    assert_eq!(asked.load(Relaxed), 6);
}

#[tokio::test]
async fn a_saved_server_clears_the_login_form() {
    let mut a = test_app();
    a.cfg.servers = vec![a.session.take().expect("a session").server];
    a.login = Login {
        pass: "secret".into(),
        error: "The server reported error 40: Wrong username or password.".into(),
        ..Default::default()
    };
    send(&mut a, [Message::UseServer("x".into()), Message::LogOut]);
    assert!(a.login.pass.is_empty() && a.login.error.is_empty());
}

#[tokio::test]
async fn a_new_server_shows_the_top_of_the_library() {
    let mut a = test_app();
    a.cfg.servers = vec![a.session.as_ref().expect("a session").server.clone()];
    a.lib_scroll.set(5000.0);
    let _ = a.update(Message::UseServer("x".into()));
    assert_eq!(a.lib_scroll.get(), 0.0);
}

#[tokio::test]
async fn a_song_on_a_new_server_gets_its_own_scrobble_state() {
    let mut a = test_app();
    a.cfg.settings.scrobble = true;
    let long = Song {
        duration: 600.0,
        ..song("a")
    };
    let _ = a.update(Message::Play(vec![long.clone()], 0, String::new(), 0.0));
    a.listening.heard = 250.0;
    drop(a.listen(true));
    assert!(a.listening.sent);
    let server = a.session.as_ref().expect("a session").server.clone();
    let other = Server {
        id: "y".into(),
        user: "other".into(),
        ..server.clone()
    };
    a.cfg.servers = vec![server, other];
    let _ = a.update(Message::UseServer("y".into()));
    (a.queue, a.position) = (vec![long].into(), 100.0);
    let _ = a.update(Message::Toggle);
    assert!(a.playing && !a.listening.sent && a.listening.heard < 1.0);
}

#[tokio::test]
async fn the_user_menu_names_the_user_of_each_other_server() {
    let mut a = test_app();
    let server = |id: &str, user: &str| Server {
        id: id.into(),
        name: "m".into(),
        user: user.into(),
        ..Default::default()
    };
    a.cfg.servers = vec![server("x", "me"), server("a", "al"), server("b", "bo")];
    a.cfg.active = Some("x".into());
    let menu = Menu::default();
    let mut ui = ui(
        window::Settings::default().size,
        crate::pages::menu(&a, &menu, 0, f32::INFINITY).0,
    );
    for user in ["al", "bo"] {
        let label = format!("Switch to {user} on m");
        ui.find(label.as_str())
            .expect("a menu item for each server");
    }
}

#[tokio::test]
async fn a_maximized_window_keeps_its_size_after_a_server_change() {
    let mut a = test_app();
    a.cfg.servers = vec![a.session.as_ref().expect("a session").server.clone()];
    (a.cfg.settings.window, a.cfg.settings.maximized) = ((1280.0, 800.0), true);
    a.window.size = Some((2560.0, 1400.0));
    let _ = a.update(Message::UseServer("x".into()));
    assert_eq!(a.window.size, Some((2560.0, 1400.0)));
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
    let mut a = server_app(url, true);
    a.cfg.settings.lyrics_search = true;
    a.catalog = Some(Catalog::new("S\n\n".into(), (vec![], vec![], songs("a"))));
    let t = a.load_lyrics();
    drain_all(&mut a, t, |a| a.lyrics.status.contains("ready")).await;
    assert!(a.load_lyrics().is_none());
    a.catalog = Some(Catalog::new("T\n\n".into(), (vec![], vec![], songs("a"))));
    assert!(a.load_lyrics().is_some());
}

#[tokio::test]
async fn an_empty_queue_save_on_a_server_that_needs_a_song_shows_no_error() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let url = serve(move |head| {
        let line = head.lines().next().unwrap_or_default().to_string();
        let refused = !line.contains("&id=");
        log.lock().expect("a log").push(line);
        let error = json!({"code": 10, "message": "please provide some `id` parameters"});
        let reply = match refused {
            true => json!({"subsonic-response": {"status": "failed", "error": error}}),
            false => json!({"subsonic-response": {"status": "ok"}}),
        };
        ("200 OK", reply.to_string())
    });
    let mut a = server_app(url, false);
    (a.cfg.settings.queue_sync, a.saving.dirty) = (true, true);
    let t = a.save_queue();
    drain(&mut a, t, |_| false).await;
    assert!(a.toast.is_none() && !a.saving.dirty, "{:?}", a.toast);
    let asked = asked.lock().expect("a log");
    assert!(
        asked.len() == 1 && !asked[0].contains("current"),
        "{asked:?}"
    );
}

#[tokio::test]
async fn a_login_with_the_api_path_in_the_address_reaches_the_server() {
    let url = serve(|head| match head.starts_with("GET /rest/ping?") {
        true => (
            "200 OK",
            json!({"subsonic-response": {"status": "ok"}}).to_string(),
        ),
        false => ("404 Not Found", String::new()),
    });
    for path in ["/rest", "/rest/", "/rest/ping.view?u=me"] {
        let address = format!("{url}{path}");
        let s = Session::login(&address, "me", "pw").await.expect("a login");
        assert_eq!(s.server.url, url, "{address}");
    }
}

#[tokio::test]
async fn an_unknown_server_keeps_the_active_server() {
    let mut a = test_app();
    a.cfg.servers = vec![a.session.as_ref().expect("a session").server.clone()];
    a.cfg.active = Some("x".into());
    let _ = a.update(Message::UseServer("gone".into()));
    assert_eq!(a.cfg.active.as_deref(), Some("x"));
}

#[tokio::test]
async fn a_server_change_stops_the_cover_downloads_that_wait() {
    use iced::futures::StreamExt;
    use iced_test::runtime::{Action, task::into_stream};
    let _disk = DISK.lock().await;
    let asked = Arc::new(AtomicU32::new(0));
    let count = asked.clone();
    let url = serve_bytes(move |head| {
        count.fetch_add(u32::from(head.contains("getCoverArt")), Relaxed);
        ("200 OK", "image/jpeg", vec![1])
    });
    let mut a = server_app(url, false);
    a.session.as_mut().expect("a session").server.id = "old-covers".into();
    let _ = std::fs::remove_dir_all(crate::api::cache_dir("covers").join("old-covers"));
    a.cfg.servers = vec![Server {
        id: "y".into(),
        ..Default::default()
    }];
    a.covers.frame.borrow_mut().push(("c1".into(), 128));
    let read = a.show_covers().expect("a disk read");
    let mut read = into_stream(read).expect("a stream");
    let reply = loop {
        if let Some(Action::Output(m)) = read.next().await {
            break m;
        }
    };
    let downloads = a.handle(reply);
    let _ = a.update(Message::UseServer("y".into()));
    drain_all(&mut a, downloads, |_| false).await;
    assert_eq!(asked.load(Relaxed), 0);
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
        (
            "200 OK",
            json!({"subsonic-response": {"status": "ok"}}).to_string(),
        )
    });
    let mut a = server_app(url, false);
    put(&mut a, "lib", lib(vec![playlist("p", "c")], vec![]));
    a.history = vec!["home".into()];
    let edit = a.edit_info("p".into(), "New".into(), String::new(), false);
    let delete = a.delete_playlist("p".into());
    let t = Task::batch([edit, delete].into_iter().flatten());
    drain_all(&mut a, t, |a| a.writes == 0).await;
    let order = [
        "updatePlaylist start",
        "updatePlaylist end",
        "deletePlaylist start",
    ];
    assert_eq!(log.lock().expect("a log")[..3], order);
}

#[tokio::test]
async fn the_arrow_keys_keep_the_focused_menu_item_in_view() {
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::operation::{Focusable, Outcome, Scrollable};
    use iced::advanced::widget::{Id, Operation};
    use iced::futures::StreamExt;
    use iced::{Rectangle, Vector};
    use iced_test::runtime::user_interface::{Cache, UserInterface};
    use iced_test::runtime::{Action, task::into_stream};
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
    let mut a = test_app();
    (a.cfg.settings.window, a.cfg.settings.zoom) = ((800.0, 600.0), 1.5);
    let found = item(json!({"id": "a", "title": "t", "artistId": "ar", "albumId": "al"}));
    let remove = Some(("Remove from queue", Message::Noop));
    a.menu = Some(Menu {
        x: 300.0,
        y: 200.0,
        kind: MenuKind::Song(vec![found], remove),
        ..Default::default()
    });
    let renderer = iced::Renderer::new(Default::default(), 16.into(), Some("tiny-skia"));
    let mut renderer = renderer.await.expect("a renderer");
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
fn the_settings_search_shows_the_text_as_typed_when_no_setting_matches() {
    let mut a = test_app();
    let _ = a.update(Message::Nav("settings".into()));
    a.playlist_search = Some("Zqx".into());
    window_ui(&a)
        .find("No settings match \"Zqx\"")
        .expect("the text as typed");
}

#[tokio::test]
async fn the_duplicate_question_for_more_songs_does_not_use_the_text_for_one_song() {
    use iced::advanced::renderer::{Headless, Style};
    use iced_test::runtime::user_interface::{Cache, UserInterface};
    let renderer = iced::Renderer::new(Default::default(), 16.into(), Some("tiny-skia"));
    let mut renderer = renderer.await.expect("a renderer");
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
        let reply = json!({"subsonic-response": {"status": "failed", "error": error}});
        ("200 OK", reply.to_string())
    });
    let mut a = server_app(url, false);
    put(&mut a, "lib", lib(vec![playlist("p", "c")], vec![]));
    a.history = vec!["home".into()];
    (a.queue_page, a.queue_name) = (MIX.into(), "Mix".into());
    let edit = a.edit_info("p".into(), "New".into(), String::new(), false);
    let delete = a.delete_playlist("p".into());
    let t = Task::batch([edit, delete].into_iter().flatten());
    drain_all(&mut a, t, |a| a.writes == 0).await;
    let lists = &a.data::<Lib>("lib").expect("the library").playlists;
    let names: Vec<_> = lists.iter().map(|p| p.name.as_str()).collect();
    assert_eq!((names, a.queue_name.as_str()), (vec!["Mix"], "Mix"));
}

#[tokio::test]
async fn a_cache_clear_keeps_the_stop_of_the_cover_downloads_that_wait() {
    use iced::futures::StreamExt;
    use iced_test::runtime::{Action, task::into_stream};
    let _disk = DISK.lock().await;
    let asked = Arc::new(AtomicU32::new(0));
    let count = asked.clone();
    let url = serve_bytes(move |head| {
        count.fetch_add(u32::from(head.contains("getCoverArt")), Relaxed);
        ("200 OK", "image/jpeg", vec![1])
    });
    let mut a = server_app(url, false);
    a.session.as_mut().expect("a session").server.id = "cleared-covers".into();
    let _ = std::fs::remove_dir_all(crate::api::cache_dir("covers").join("cleared-covers"));
    a.covers.frame.borrow_mut().push(("c1".into(), 128));
    let read = a.show_covers().expect("a disk read");
    let mut read = into_stream(read).expect("a stream");
    let reply = loop {
        if let Some(Action::Output(m)) = read.next().await {
            break m;
        }
    };
    let downloads = a.handle(reply);
    drop(a.clear_cache());
    let _ = a.show_covers();
    drain_all(&mut a, downloads, |_| false).await;
    assert_eq!(asked.load(Relaxed), 0);
}

#[test]
fn the_filter_shortcut_draws_the_rows_at_the_top_of_a_scrolled_playlist() {
    let mut a = test_app();
    let _ = a.update(Message::Nav(MIX.into()));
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

#[test]
fn select_all_and_enter_on_the_radio_page_play_nothing() {
    let mut a = test_app();
    let _ = a.update(Message::Nav("radio".into()));
    let stations = [("r1", "One"), ("r2", "Two")].map(|(id, name)| {
        item::<Song>(json!({"id": id, "name": name, "streamUrl": "http://127.0.0.1:9/radio"}))
    });
    put(&mut a, "radio", Vec::from(stations));
    send(&mut a, [key("C+A"), key("Enter")]);
    assert!(a.selection.is_none() && a.picked.is_empty() && a.queue.is_empty());
}

#[tokio::test]
async fn the_rest_of_a_list_that_changed_on_the_server_starts_after_the_last_loaded_song() {
    let url = serve(|head| {
        let rows = "zabcdef".chars().filter(|_| head.contains("songOffset=0"));
        let rows: Vec<_> = rows.map(|id| json!({"id": id.to_string()})).collect();
        let found = json!({"status": "ok", "searchResult3": {"song": rows}});
        ("200 OK", json!({"subsonic-response": found}).to_string())
    });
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
    let url = serve(|head| {
        let rows = "abcdef".chars().filter(|_| head.contains("songOffset=0"));
        let rows: Vec<_> = rows.map(|id| json!({"id": id.to_string()})).collect();
        let found = json!({"status": "ok", "searchResult3": {"song": rows}});
        ("200 OK", json!({"subsonic-response": found}).to_string())
    });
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
        .map(|i| &*a.queue[a.real_at(i)].id)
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
    (a.volume, a.recording) = (0.5, Some("vol_up"));
    let press = |repeat| Message::Key("U".into(), repeat);
    send(&mut a, [press(false), press(true), press(true)]);
    assert_eq!((a.binding("vol_up"), a.volume), ("U", 0.5));
    send(&mut a, [press(false), press(true)]);
    assert!(a.volume > 0.55, "{}", a.volume);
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

fn queue_message(songs: Vec<Song>, next: bool) -> Message {
    task(move |a| a.add_to_queue(songs.clone(), next))
}

#[test]
fn the_library_search_key_does_nothing_without_room_for_the_library() {
    let mut a = test_app();
    (a.cfg.settings.lib_collapsed, a.cfg.settings.window) = (true, (700.0, 800.0));
    let _ = a.update(key("C+Alt+F"));
    assert!(a.cfg.settings.lib_collapsed && a.library_search.is_none());
    a.cfg.settings.window = (1280.0, 800.0);
    let _ = a.update(key("C+Alt+F"));
    assert!(!a.cfg.settings.lib_collapsed && a.library_search.is_some());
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
    a.pick("liked".into(), 1, Modifiers::empty());
    let _ = a.set_full(true);
    assert!(a.selection.is_none());
    let _ = a.update(key("C+A"));
    assert!(!a.full && a.picked.len() == 2);
}

#[test]
fn a_pointer_on_a_home_tile_does_not_ask_for_its_large_cover_at_once() {
    let mut a = test_app();
    let album = |id: &str| item::<Album>(json!({"id": id, "coverArt": format!("c{id}")}));
    put(
        &mut a,
        "home",
        [vec![album("a"), album("b")], vec![], vec![], vec![]],
    );
    (a.route, a.hover) = ("home".into(), Some("tile:album:b".into()));
    drop(a.view(iced::window::Id::unique()));
    let large = |a: &App, id: &str| a.covers.frame.borrow().contains(&(id.into(), LARGE));
    assert!(
        large(&a, "ca") && !large(&a, "cb"),
        "{:?}",
        a.covers.frame.borrow()
    );
}

#[test]
fn a_new_index_gives_home_the_random_and_new_albums_of_the_index() {
    let mut a = test_app();
    put(
        &mut a,
        "home",
        [albums(0..2), albums(5..7), albums(0..1), albums(7..9)],
    );
    a.catalog = catalog(albums(0..30), vec![]);
    let _ = a.refresh_pages(true);
    let c = a.catalog.as_ref().expect("an index");
    let home = a.data::<Home>("home").expect("home");
    let names = |albums: &[Album]| albums.iter().map(|a| a.id.to_string()).collect::<Vec<_>>();
    let index = |key| {
        let order = c.order(key).expect("an order");
        let albums = order.iter().take(12).map(|&i| c.data.1[i as usize].clone());
        names(&albums.collect::<Vec<_>>())
    };
    assert_eq!(names(&home[3]), index("albums:random"));
    assert_eq!(names(&home[1]), index("albums:newest"));
    assert_eq!(names(&home[0]), ["0", "1"]);
}

#[tokio::test]
async fn full_screen_ends_when_the_window_manager_ends_it() {
    use iced::futures::StreamExt;
    use iced_test::runtime::{Action, task::into_stream, window::Action as W};
    let mut a = App::default();
    let id = window::Id::unique();
    a.window.id = Some(id);
    let _ = a.set_full(true);
    let _ = a.resized(1600.0, 900.0, false);
    for mode in [window::Mode::Fullscreen, window::Mode::Windowed] {
        let resize = window::Event::Resized(iced::Size::new(900.0, 600.0));
        let mut actions = into_stream(a.update(Message::Window(id, resize))).expect("a task");
        while let Some(action) = actions.next().await {
            match action {
                Action::Window(W::GetMode(_, reply)) => drop(reply.send(mode)),
                Action::Window(W::GetMaximized(_, reply)) => drop(reply.send(false)),
                Action::Output(m) => drop(a.update(m)),
                _ => {}
            }
        }
        assert_eq!(a.full, mode == window::Mode::Fullscreen);
    }
    assert_eq!(a.cfg.settings.window, (900.0, 600.0));
}

#[tokio::test]
async fn a_late_reply_for_an_old_window_size_does_not_change_the_size() {
    use iced::futures::StreamExt;
    use iced_test::runtime::{Action, task::into_stream, window::Action as W};
    let mut a = App::default();
    let id = window::Id::unique();
    a.window.id = Some(id);
    let mut resize = |height| {
        let resize = window::Event::Resized(iced::Size::new(1280.0, height));
        into_stream(a.update(Message::Window(id, resize))).expect("a task")
    };
    let (old, new) = (resize(799.0), resize(800.0));
    let mut actions = new.chain(old);
    while let Some(action) = actions.next().await {
        match action {
            Action::Window(W::GetMode(_, reply)) => drop(reply.send(window::Mode::Windowed)),
            Action::Window(W::GetMaximized(_, reply)) => drop(reply.send(false)),
            Action::Output(m) => drop(a.update(m)),
            _ => {}
        }
    }
    assert_eq!(a.view_size(), (1280.0, 800.0));
}

#[tokio::test]
async fn a_click_on_a_lyric_line_plays_from_that_line() {
    let _input = INPUT.lock().await;
    let mut a = player_app();
    let _ = a.update(Message::Play(songs("a"), 0, String::new(), 0.0));
    let _ = a.update(Message::Toggle);
    let _ = a.update(Message::Nav("lyrics".into()));
    let lyrics = crate::api::Lyrics {
        synced: true,
        offset: 0,
        lines: vec![
            (Some(1000), "First line".into()),
            (Some(9000), "Second line".into()),
        ],
    };
    loaded(&mut a, "lyrics:a", vec![lyrics]);
    assert!(!a.playing);
    let mut ui = window_ui(&a);
    let position = text_with(&mut ui, "Second line").1.center();
    ui.point_at(position);
    let moved = iced::Event::Mouse(iced::mouse::Event::CursorMoved { position });
    ui.simulate(std::iter::once(moved).chain(iced_test::simulator::click()));
    let messages: Vec<_> = ui.into_messages().collect();
    messages.into_iter().for_each(|m| drop(a.update(m)));
    assert!(a.playing && a.position == 9.0, "{}", a.position);
}

#[test]
fn a_long_server_address_stays_clear_of_the_log_out_button() {
    use iced::font::Weight::{Medium, Normal};
    let mut a = test_app();
    let server = Server {
        id: "x".into(),
        name: "Music server of the family in the house at the lake".into(),
        url: "https://music.a-very-long-host-name-for-a-server.example.com:4533".into(),
        user: "listener".into(),
        ..Default::default()
    };
    (a.cfg.servers, a.cfg.active) = (vec![server], Some("x".into()));
    a.cfg.settings.window = (800.0, 600.0);
    a.route = "settings".into();
    let mut ui = window_ui(&a);
    let (_, address) = text_with(&mut ui, "listener");
    let log_out = ui.find(|found: iced_test::selector::Candidate<'_>| match found {
        iced_test::selector::Candidate::Text {
            content, bounds, ..
        } if content == "Log out" && (bounds.y - address.y).abs() < 40.0 => Some(bounds),
        _ => None,
    });
    let log_out = log_out.expect("a Log out button");
    for (start, weight) in [("Music server", Medium), ("listener", Normal)] {
        let (content, text) = text_with(&mut ui, start);
        let right = text.x + crate::theme::width(&content, 14.0, weight);
        assert!(
            right <= log_out.x - 16.0 && text.height < 20.0,
            "{content} {text:?}"
        );
    }
}

#[test]
fn the_window_title_of_a_station_has_no_empty_artist() {
    let mut a = test_app();
    let station = Song {
        url: "http://radio.example/live".into(),
        ..song("Radio X")
    };
    (a.queue, a.playing) = (vec![station].into(), true);
    assert_eq!(a.title(), "Radio X");
    a.queue = vec![Song {
        artist: "Band".into(),
        ..song("Hit")
    }]
    .into();
    assert_eq!(a.title(), "Hit \u{2022} Band");
}

#[test]
fn the_radio_page_tells_when_the_server_has_no_stations() {
    let mut a = test_app();
    let _ = a.update(Message::Nav("radio".into()));
    put(&mut a, "radio", Vec::<Song>::new());
    assert!(
        window_ui(&a)
            .find("The server has no radio stations.")
            .is_ok()
    );
}

#[tokio::test]
async fn add_to_queue_adds_all_songs_of_a_filtered_playlist() {
    let mut a = index_app();
    let find = act(|a| (a.playlist_search, a.playlist_sort) = (Some("a".into()), 17));
    assert_eq!(
        rows(send(&mut a, [Message::Nav(MIX.into()), find]), MIX),
        "bb"
    );
    let _ = a.update(Message::PlayPage(MIX.into(), 2));
    assert_eq!(queue(&a), "bab");
}

#[test]
fn the_recently_played_tab_does_not_say_that_it_is_empty_while_it_loads() {
    let mut a = server_app("http://127.0.0.1:9".into(), true);
    let _ = a.update(Message::Panel(panel::QUEUE));
    let _ = a.update(task(|a| {
        a.recent_tab = true;
        a.panel_changed()
    }));
    assert!(a.pending.contains("songs:recent#0"));
    assert!(window_ui(&a).find("You did not play a track.").is_err());
    loaded(&mut a, "songs:recent", (Vec::<Song>::new(), 0usize));
    assert!(window_ui(&a).find("You did not play a track.").is_ok());
}

#[test]
fn a_followed_artist_row_in_the_search_list_shows_the_full_follow_button() {
    let mut a = test_app();
    let _ = a.update(Message::Nav("search:x".into()));
    let found: Song = item(json!({"id": "s", "title": "x"}));
    let artist: Artist = item(json!({"id": "ar", "name": "xylo", "starred": true}));
    put(
        &mut a,
        "search:x",
        (vec![artist], Vec::<Album>::new(), vec![found]),
    );
    let full = crate::theme::width("Following", 14.0, iced::font::Weight::Bold);
    for hover in [None, Some("search:x#m0".to_string())] {
        a.hover = hover.clone();
        let mut ui = window_ui(&a);
        let pill = ui.find("Following").expect("the follow button").bounds();
        assert!(pill.width >= full.floor(), "{hover:?} {pill:?} {full}");
    }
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

#[tokio::test]
async fn enter_plays_nothing_after_a_control_click_clears_the_selection() {
    let mut a = player_app();
    let _ = a.update(Message::Nav("album:x".into()));
    put(&mut a, "album:x", (Album::default(), songs("abc")));
    let click = |mods| act(move |a| a.pick("album:x".into(), 1, mods));
    send(
        &mut a,
        [click(Modifiers::empty()), click(Modifiers::COMMAND)],
    );
    assert!(a.picked.is_empty());
    send(&mut a, [key("Enter")]);
    assert!(a.queue.is_empty());
}

#[tokio::test]
async fn enter_plays_a_selected_row_after_a_control_click_removes_one() {
    let mut a = player_app();
    let _ = a.update(Message::Nav("album:x".into()));
    put(&mut a, "album:x", (Album::default(), songs("abcde")));
    let click = |n, mods| act(move |a| a.pick("album:x".into(), n, mods));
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
    assert_eq!(a.selection.as_ref().map(|s| s.1), Some(4));
    send(&mut a, [click(1, Modifiers::SHIFT)]);
    assert!(a.picked.iter().eq(&[1, 2, 3, 4]));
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
    let _ = a.update(act(|a| a.pick("album:al".into(), 0, Modifiers::empty())));
    let down = || Message::Arrow(false, Modifiers::empty());
    send(&mut a, [(); 30].map(|()| down()));
    let (offset, height) = a.scroll();
    assert!(offset > 0.0 && offset == a.at.get(), "{offset}");
    let first = a.scroll();
    send(&mut a, [down()]);
    let step = a.scroll().0 - first.0;
    assert!(step > 0.0 && step <= a.row_h(), "{step}");
    let up = || Message::Arrow(true, Modifiers::empty());
    let top = crate::pages::release_top(&a, "album:al").expect("the release");
    for _ in 0..31 {
        send(&mut a, [up()]);
        let row = a.selection.as_ref().expect("a selection").1;
        let below_bar = top + row as f32 * a.row_h() - a.scroll().0;
        assert!(
            below_bar >= 120.0 || a.scroll().0 == 0.0,
            "{row} {below_bar}"
        );
    }
    assert!(a.scroll().0 < offset - height / 2.0, "{:?}", a.scroll());
}

#[tokio::test]
async fn the_speaker_at_volume_zero_brings_back_the_last_volume() {
    use crate::theme::icon::{MUTE, VOL2};
    use iced::mouse::{Button::Left, Event::*};
    let _input = INPUT.lock().await;
    let mut a = test_app();
    (a.queue, a.index) = (songs("a").into(), 0);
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
    assert_eq!((a.volume, a.cfg.settings.volume), (0.0, 0.0));
    let mut ui = window_ui(&a);
    let position = ui.find(MUTE.to_string()).expect("muted").bounds().center();
    ui.point_at(position);
    let moved = iced::Event::Mouse(CursorMoved { position });
    ui.simulate(std::iter::once(moved).chain(iced_test::simulator::click()));
    ui.into_messages().for_each(|m| drop(a.update(m)));
    assert_eq!(
        (a.volume, a.cfg.settings.volume, a.muted),
        (0.6, 0.6, false)
    );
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
#[test]
fn the_media_controls_show_no_previous_and_no_artist_for_the_first_station() {
    use crate::power::tests::{bus, channel};
    use dbus::arg::{PropMap, prop_cast};
    use dbus::blocking::{Connection, stdintf::org_freedesktop_dbus::Properties};
    let bus = bus();
    let config = media::PlatformConfig {
        display_name: "navify",
        dbus_name: "navify",
        hwnd: None,
    };
    let mut controls = media::MediaControls::new(config).expect("the media controls");
    let serve = controls.serve(channel(&bus.1), |_| {});
    serve.expect("the media controls start");
    let client = Connection::from(channel(&bus.1));
    let path = "/org/mpris/MediaPlayer2";
    let player = client.with_proxy(
        "org.mpris.MediaPlayer2.navify",
        path,
        Duration::from_secs(5),
    );
    let get = |name| player.get::<bool>("org.mpris.MediaPlayer2.Player", name);
    let mut a = test_app();
    a.media = Some(controls);
    let station = |id| Song {
        url: "http://127.0.0.1:9/radio".into(),
        artist: "".into(),
        ..song(id)
    };
    (a.queue, a.index) = (vec![station("a"), station("b")].into(), 0);
    drop(a.update_media(false));
    assert!(!get("CanGoPrevious").expect("a value"));
    let metadata: PropMap = player
        .get("org.mpris.MediaPlayer2.Player", "Metadata")
        .expect("a value");
    let artists = prop_cast::<Vec<String>>(&metadata, "xesam:artist");
    assert_eq!(artists, Some(&vec![]));
    a.index = 1;
    drop(a.update_media(false));
    assert!(get("CanGoPrevious").expect("a value"));
}

#[cfg(target_os = "linux")]
#[test]
fn media_control_errors_show_plain_text() {
    use crate::power::tests::{bus, channel};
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
    let config = media::PlatformConfig {
        display_name: "navify",
        dbus_name: "navify",
        hwnd: None,
    };
    let mut controls = media::MediaControls::new(config).expect("the media controls");
    controls
        .serve(channel(&bus.1), |_| {})
        .expect("the media controls start");
    let mut a = test_app();
    a.media = Some(controls);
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
    let config = media::PlatformConfig {
        display_name: "navify",
        dbus_name: "navify",
        hwnd: None,
    };
    let mut controls = media::MediaControls::new(config).expect("the media controls");
    controls
        .serve(channel(&bus.1), |_| {})
        .expect("the media controls start");
    let mut a = test_app();
    a.media = Some(controls);
    let far: Song = crate::api::parse(json!({"id": "a", "duration": 1e20})).expect("a song");
    (a.queue, a.index) = (vec![far].into(), 0);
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

#[test]
fn the_details_dialogs_show_a_load_error_in_place_of_the_load_note() {
    for (kind, key, what) in [
        (modal::SONG, "song:s", "song"),
        (modal::ARTIST, "artist:s", "artist"),
    ] {
        let mut a = test_app();
        drop(a.update(Message::Modal("s".into(), kind)));
        drop(a.update(Message::Loaded(
            key.into(),
            0,
            Err("The server is down.".into()),
        )));
        let mut ui = window_ui(&a);
        let loading = format!("Loading the {what} details.");
        assert!(ui.find(loading.as_str()).is_err(), "{key}");
        assert!(ui.find("The server is down.").is_ok(), "{key}");
    }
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
    assert!(a.update(Message::Modal("a".into(), modal::SONG)).units() == 0);
    a.listening.heard = 60.0;
    let sent = a.listen(false);
    let counted = |a: &App| {
        a.data::<Value>("song:a")
            .is_some_and(|s| s["playCount"] == 1)
    };
    drain_all(&mut a, sent, counted).await;
    assert!(counted(&a));
}

fn lyric_hits(a: &mut App, count: usize) {
    a.cfg.settings.lyrics_search = true;
    let _ = a.update(Message::Nav("search:x".into()));
    a.search_tab = LYRICS_TAB;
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
    assert!(a.selected("words:x") && a.picked == [0, 1, 2].into());
}
#[tokio::test]
async fn the_arrow_keys_keep_the_selected_lyric_result_in_view() {
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::operation::{Outcome, Scrollable};
    use iced::advanced::widget::{Id, Operation};
    use iced::futures::StreamExt;
    use iced::{Rectangle, Vector};
    use iced_test::runtime::user_interface::{Cache, UserInterface};
    use iced_test::runtime::{Action, task::into_stream};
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
    a.pick("words:x".into(), 0, Modifiers::empty());
    let renderer = iced::Renderer::new(Default::default(), 16.into(), Some("tiny-skia"));
    let mut renderer = renderer.await.expect("a renderer");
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
        let row = a.selection.as_ref().expect("a selection").1;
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
async fn a_pause_while_a_play_loads_opens_the_song_paused() {
    let url = serve(|_| {
        let found = json!([{"id": "x"}, {"id": "y"}]);
        let album = json!({"id": "a1", "name": "A", "song": found});
        let reply = json!({"status": "ok", "album": album, "similarSongs2": {"song": found}});
        ("200 OK", json!({"subsonic-response": reply}).to_string())
    });
    let mut a = App {
        session: server_app(url, false).session,
        ..player_app()
    };
    for play in [
        Message::PlayPage("album:a1".into(), 0),
        Message::Radio("a".into()),
    ] {
        let _ = a.update(Message::Play(songs("ab"), 0, "t".into(), 0.0));
        let t = a.update(play);
        let _ = a.update(Message::Toggle);
        drain(&mut a, Some(t), |a| queue(a) == "xy").await;
        assert!(playing(&a) == "x" && !a.playing && a.position == 0.0);
        let _ = a.update(Message::Toggle);
        assert!(playing(&a) == "x" && a.playing);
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
    let ann = crate::theme::width("Ann", 14.0, iced::font::Weight::Normal);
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
        let mut a = test_app();
        (a.cfg.settings.window, a.cfg.settings.zoom) = ((800.0, 600.0), 1.5);
        put(&mut a, "lib", lib(vec![playlist("p", "c")], vec![]));
        drop(a.update(Message::Modal("p".into(), kind)));
        let (width, height) = a.view_size();
        let (x, y) = either(side == 0, (8.0, height / 2.0), (width / 2.0, 8.0));
        let position = iced::Point::new(x, y);
        let mut ui = window_ui(&a);
        ui.point_at(position);
        let moved = iced::Event::Mouse(iced::mouse::Event::CursorMoved { position });
        ui.simulate(std::iter::once(moved).chain(iced_test::simulator::click()));
        let messages: Vec<_> = ui.into_messages().collect();
        messages.into_iter().for_each(|m| drop(a.update(m)));
        assert!(a.modal.is_none(), "{kind} {position:?}");
    }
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
    (a.library_search, a.cfg.settings.lib_collapsed) = (Some("mix".into()), true);
    a.hover = Some("lib:playlist:b".into());
    let (play, left) = (crate::theme::icon::PLAY.to_string(), a.library_width());
    let mut ui = window_ui(&a);
    let shown = ui.find(
        move |found: iced_test::selector::Candidate<'_>| match found {
            iced_test::selector::Candidate::Text {
                content, bounds, ..
            } if content == play && bounds.x < left => Some(()),
            _ => None,
        },
    );
    assert!(shown.is_ok());
}

#[test]
fn a_panel_key_in_a_narrow_window_tells_the_user_why_no_panel_shows() {
    let mut a = test_app();
    (a.cfg.settings.window, a.cfg.settings.zoom) = ((800.0, 600.0), 1.1);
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
    a.library_search = Some("Zed".into());
    let mut ui = window_ui(&a);
    assert!(
        ui.find("No item in Your Library matches \u{201c}Zed\u{201d}.")
            .is_ok()
    );
}

#[test]
fn the_settings_title_keeps_a_gap_to_the_open_search_field() {
    for zoom in [1.0, 1.25, 1.5] {
        let mut a = test_app();
        (a.cfg.settings.window, a.cfg.settings.zoom) = ((800.0, 600.0), zoom);
        let _ = a.update(Message::Nav("settings".into()));
        a.playlist_search = Some(String::new());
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

#[tokio::test]
async fn a_read_from_before_a_playlist_delete_does_not_bring_it_back() {
    let mut a = test_app();
    put(&mut a, "lib", lib(vec![playlist("p", "c")], vec![]));
    a.history = vec!["home".into()];
    let _ = a.request(MIX, 0);
    let _ = a.delete_playlist("p".into());
    loaded(&mut a, MIX, (playlist("p", "c"), songs("a")));
    assert!(a.playlist("p").is_none() && !a.cache.contains_key(MIX));
    assert!(
        a.data::<Lists>("lists")
            .is_none_or(|l| !l.contains_key("p"))
    );
}

#[tokio::test]
async fn add_to_playlist_asks_about_a_song_in_a_playlist_that_is_not_loaded() {
    let url = serve(move |_| {
        let list = json!({"status": "ok", "playlist": {"id": "p", "entry": [{"id": "a"}]}});
        ("200 OK", json!({"subsonic-response": list}).to_string())
    });
    let mut a = server_app(url, false);
    let p = Playlist {
        song_count: 1,
        ..playlist("p", "c")
    };
    put(&mut a, "lib", lib(vec![p], vec![]));
    let mut lists = Lists::new();
    lists.insert("p".into(), ("c".into(), vec!["a".into()]));
    put(&mut a, "lists", lists);
    let add = || Message::AddToPlaylist("p".into(), vec!["a".into()]);
    let _ = a.update(add());
    assert_eq!(a.modal, Some(("p".into(), modal::DUPLICATE)));
    (a.modal, a.held_message) = (None, None);
    a.cache.remove("lists");
    let _ = a.open_menu(MenuKind::Song(songs("a"), None));
    let t = a.update(add());
    assert!(a.menu.is_none());
    drain(&mut a, t, |a| a.modal.is_some()).await;
    assert_eq!(a.modal, Some(("p".into(), modal::DUPLICATE)));
    assert!(a.dirty.is_empty() && a.writes == 0);
}

#[test]
fn a_library_reload_keeps_the_liked_selection_on_the_same_songs() {
    let mut a = test_app();
    loaded(&mut a, "lib", lib(vec![], songs("abc")));
    let _ = a.update(Message::Nav("liked".into()));
    let _ = a.update(act(|a| a.pick("liked".into(), 1, Modifiers::empty())));
    loaded(&mut a, "lib", lib(vec![], songs("dabc")));
    assert_eq!(a.selection, Some(("liked".into(), 2)));
    assert_eq!(a.picked, [2].into());
    let _ = a.update(Message::Key("Enter".into(), false));
    assert_eq!(playing(&a), "b");
}

#[test]
fn a_new_selection_after_a_reload_keeps_the_clicked_row() {
    let mut a = test_app();
    loaded(&mut a, "lib", lib(vec![], songs("abc")));
    let _ = a.update(Message::Nav("liked".into()));
    let _ = a.update(act(|a| a.pick("liked".into(), 1, Modifiers::empty())));
    let _ = a.update(Message::MenuClose);
    loaded(&mut a, "lib", lib(vec![], songs("dabc")));
    let _ = a.update(act(|a| a.pick("liked".into(), 0, Modifiers::empty())));
    assert_eq!(a.selection, Some(("liked".into(), 0)));
}

#[test]
fn a_playlist_reload_keeps_the_selection_on_the_same_songs() {
    let mut a = test_app();
    put(&mut a, "lib", lib(vec![playlist("p", "c")], vec![]));
    loaded(&mut a, MIX, (playlist("p", "c"), songs("abcd")));
    let _ = a.update(Message::Nav(MIX.into()));
    let _ = a.update(act(|a| a.pick(MIX.into(), 1, Modifiers::empty())));
    let _ = a.update(act(|a| a.pick(MIX.into(), 2, Modifiers::SHIFT)));
    loaded(&mut a, MIX, (playlist("p", "d"), songs("xbcd")));
    assert_eq!(a.selection, Some((MIX.into(), 2)));
    assert_eq!(a.picked, [1, 2].into());
    loaded(&mut a, MIX, (playlist("p", "e"), songs("cxb")));
    assert_eq!(a.selection, Some((MIX.into(), 0)));
    assert_eq!(a.picked, [0, 2].into());
}

#[tokio::test]
async fn a_playlist_rename_keeps_the_selection() {
    let mut a = test_app();
    put(&mut a, "lib", lib(vec![playlist("p", "c")], vec![]));
    put(&mut a, MIX, (playlist("p", "c"), songs("abcd")));
    let _ = a.update(Message::Nav(MIX.into()));
    let _ = a.update(act(|a| a.pick(MIX.into(), 1, Modifiers::empty())));
    let rename = task(|a| a.edit_info("p".into(), "New".into(), String::new(), false));
    let _ = a.update(rename);
    assert_eq!(a.selection, Some((MIX.into(), 1)));
}

#[test]
fn enter_plays_no_hidden_release_row_in_the_discography_grid() {
    let mut a = test_app();
    let _ = a.update(Message::Nav("discography:ar".into()));
    let album: Album = item(json!({"id": "al", "name": "A", "songCount": 2}));
    let artist = (item::<Artist>(json!({"id": "ar"})), vec![album.clone()]);
    put(&mut a, "artist:ar", artist);
    put(&mut a, "album:al", (album, songs("ab")));
    let _ = a.update(act(|a| a.pick("album:al".into(), 1, Modifiers::empty())));
    send(&mut a, [set(|s, on| s.disc_grid = on, true), key("Enter")]);
    assert!(a.selection.is_none() && a.picked.is_empty() && a.queue.is_empty());
}

#[tokio::test]
async fn the_sleep_timer_menu_marks_the_active_choice() {
    let _input = INPUT.lock().await;
    use iced::mouse::Event::CursorMoved;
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

#[test]
fn a_reload_without_the_chosen_release_kind_shows_the_popular_releases() {
    let mut a = test_app();
    let _ = a.update(Message::Nav("artist:ar".into()));
    let artist = || item::<Artist>(json!({"id": "ar", "name": "Ar"}));
    let one: Album = item(json!({"id": "al", "name": "Long Play"}));
    let two: Album = item(json!({"id": "si", "name": "Short", "releaseTypes": ["Single"]}));
    put(&mut a, "artist:ar", (artist(), vec![one.clone(), two]));
    a.disc_chip = 2;
    loaded(&mut a, "artist:ar", (artist(), vec![one]));
    let mut ui = window_ui(&a);
    assert!(ui.find("Long Play").is_ok());
}

#[tokio::test]
async fn a_remove_after_a_playlist_reload_removes_the_chosen_song() {
    let mut a = test_app();
    put(&mut a, "lib", lib(vec![playlist("p", "c")], vec![]));
    put(&mut a, MIX, (playlist("p", "c"), songs("abcd")));
    let _ = a.update(Message::Nav(MIX.into()));
    let _ = a.update(task(|a| a.open_row_menu(MIX.into(), 1)));
    let menu = a.menu.as_ref().map(|menu| menu.kind.clone());
    let Some(MenuKind::Song(_, Some((_, remove)))) = menu else {
        panic!("no remove item");
    };
    loaded(&mut a, MIX, (playlist("p", "d"), songs("xabcd")));
    assert_eq!(rows(send(&mut a, [remove]), MIX), "xacd");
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
    let mut a = test_app();
    put(&mut a, "lib", lib(vec![playlist("p", "c")], vec![]));
    put(&mut a, MIX, (playlist("p", "c"), songs("abcd")));
    let _ = a.update(Message::Nav(MIX.into()));
    let _ = a.update(task(|a| a.open_row_menu(MIX.into(), 1)));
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
    let mut a = test_app();
    put(&mut a, "lib", lib(vec![playlist("p", "c")], vec![]));
    put(&mut a, MIX, (playlist("p", "c"), songs("abcd")));
    let _ = a.update(Message::Nav(MIX.into()));
    let _ = a.update(act(|a| a.pick(MIX.into(), 1, Modifiers::empty())));
    let _ = a.update(act(|a| a.pick(MIX.into(), 3, Modifiers::COMMAND)));
    let _ = a.update(act(|a| a.playlist_sort = 1 | SORT_DOWN));
    assert_eq!(rows(&a, MIX), "dcba");
    assert_eq!(
        (a.selection.clone(), a.picked.clone()),
        (Some((MIX.into(), 0)), [0, 2].into())
    );
    let _ = a.update(act(|a| a.playlist_search = Some("b".into())));
    assert_eq!(
        (a.selection.clone(), a.picked.clone()),
        (Some((MIX.into(), 0)), [0].into())
    );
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
fn a_new_index_keeps_the_selection_on_the_same_songs() {
    let mut a = index_app();
    let _ = a.update(Message::Nav("songs".into()));
    assert_eq!(rows(&a, "songs"), "bca");
    let _ = a.update(act(|a| a.pick("songs".into(), 2, Modifiers::empty())));
    let new = [("a", "Z"), ("b", "A"), ("c", "A"), ("d", "B")];
    let new = new.map(|(id, title)| Song {
        title: title.into(),
        ..song(id)
    });
    let _ = a.set_catalog(catalog(vec![], new.into()).expect("an index"));
    assert_eq!(rows(&a, "songs"), "bcda");
    assert_eq!(a.selection, Some(("songs".into(), 3)));
}

#[tokio::test]
async fn an_add_to_a_sorted_playlist_and_its_undo_keep_the_selected_songs() {
    let mut a = test_app();
    put(&mut a, "lib", lib(vec![playlist("p", "c")], songs("e")));
    put(&mut a, MIX, (playlist("p", "c"), songs("abcd")));
    let _ = a.update(Message::Nav(MIX.into()));
    let _ = a.update(act(|a| a.playlist_sort = 1 | crate::pages::SORT_DOWN));
    let _ = a.update(act(|a| a.pick(MIX.into(), 0, Modifiers::empty())));
    let add = a.update(task(|a| {
        a.change_rows("p".into(), vec!["e".into()], Vec::new())
    }));
    assert_eq!(rows(&a, MIX), "edcba");
    assert_eq!(a.selection, Some((MIX.into(), 1)));
    drain(&mut a, add, |a| a.writes == 0).await;
    assert_eq!(rows(&a, MIX), "dcba");
    assert_eq!(a.selection, Some((MIX.into(), 0)));
}

#[tokio::test]
async fn the_early_open_reads_the_rows_of_a_new_playlist_page() {
    let mut a = player_app();
    put(&mut a, "lib", lib(vec![playlist("p", "c")], vec![]));
    put(&mut a, MIX, (playlist("p", "c"), songs("abcd")));
    let _ = a.update(Message::Nav(MIX.into()));
    let _ = a.update(act(|a| a.playlist_sort = 1 | crate::pages::SORT_DOWN));
    a.hover = Some(format!("{MIX}#0"));
    let _ = a.update(act(|a| put(a, MIX, (playlist("p", "d"), songs("ab")))));
    let opened = a.warm.opened.as_ref().map(|(row, id)| (&**row, &**id));
    assert_eq!(opened, Some(("playlist:p#0", "b")));
}

#[test]
fn a_playlist_reload_keeps_the_selection_on_the_chosen_copy_of_a_song() {
    let mut a = test_app();
    put(&mut a, "lib", lib(vec![playlist("p", "c")], vec![]));
    loaded(&mut a, MIX, (playlist("p", "c"), songs("xax")));
    let _ = a.update(Message::Nav(MIX.into()));
    let _ = a.update(act(|a| a.pick(MIX.into(), 2, Modifiers::empty())));
    loaded(&mut a, MIX, (playlist("p", "d"), songs("xax")));
    assert_eq!(a.selection, Some((MIX.into(), 2)));
    loaded(&mut a, MIX, (playlist("p", "e"), songs("bxax")));
    assert_eq!(a.selection, Some((MIX.into(), 3)));
    assert_eq!(a.picked, [3].into());
}

#[test]
fn a_remove_after_a_reload_removes_the_chosen_copy_of_a_song() {
    let mut a = test_app();
    put(&mut a, "lib", lib(vec![playlist("p", "c")], vec![]));
    put(&mut a, MIX, (playlist("p", "c"), songs("xax")));
    let _ = a.update(Message::Nav(MIX.into()));
    let _ = a.update(task(|a| a.open_row_menu(MIX.into(), 2)));
    let menu = a.menu.as_ref().map(|menu| menu.kind.clone());
    let Some(MenuKind::Song(_, Some((_, remove)))) = menu else {
        panic!("no remove item");
    };
    loaded(&mut a, MIX, (playlist("p", "d"), songs("bxax")));
    assert_eq!(rows(send(&mut a, [remove]), MIX), "bxa");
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

#[tokio::test]
async fn a_play_after_a_held_load_that_the_queue_filter_stopped_plays_at_once() {
    let url = serve(|_| {
        let found = json!([{"id": "x", "title": "x"}, {"id": "y", "title": "y"}]);
        let album = json!({"id": "a1", "name": "A", "song": found});
        let reply = json!({"status": "ok", "album": album});
        ("200 OK", json!({"subsonic-response": reply}).to_string())
    });
    let mut a = App {
        session: server_app(url, false).session,
        ..player_app()
    };
    a.cfg.settings.queue_skip = "y".into();
    let _ = a.update(Message::Play(songs("ab"), 0, "t".into(), 0.0));
    let start = |a: &mut App, songs: Vec<Song>, name| {
        a.start(songs.into(), (name, String::new()), Some(1), false, 0.0)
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

#[test]
fn a_hidden_now_playing_panel_loads_the_artist_info_when_it_shows() {
    let mut a = test_app();
    let by = |id| Song {
        artist_id: "ar".into(),
        ..song(id)
    };
    (a.queue, a.panel) = (vec![by("a"), by("b")].into(), panel::PLAYING);
    let _ = a.resized(500.0, 800.0, false);
    let _ = a.update(Message::Next(true));
    assert!(a.side() == 0 && !a.pending.contains("info:ar#0"));
    assert!(!a.pending.contains("lyrics:b#0"));
    let _ = a.update(task(|a| a.resized(1600.0, 900.0, false)));
    assert!(a.side() == panel::PLAYING && a.pending.contains("info:ar#0"));
    assert!(a.pending.contains("lyrics:b#0"));
}

#[tokio::test]
async fn a_play_after_a_held_load_with_no_songs_plays_at_once() {
    let url = serve(|_| {
        let reply = json!({"status": "ok", "album": {"id": "a1", "name": "A", "song": []}});
        ("200 OK", json!({"subsonic-response": reply}).to_string())
    });
    let mut a = App {
        session: server_app(url, false).session,
        ..player_app()
    };
    let _ = a.update(Message::Play(songs("ab"), 0, "t".into(), 0.0));
    let t = a.update(Message::PlayPage("album:a1".into(), 0));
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

#[test]
fn a_changed_playlist_keeps_its_selected_songs_while_it_loads_again() {
    let mut a = test_app();
    let lists = |v| vec![playlist("p", v), playlist("q", v)];
    put(&mut a, "lib", lib(lists("v1"), vec![]));
    put(&mut a, MIX, (playlist("p", "v1"), songs("abc")));
    put(&mut a, "playlist:q", (playlist("q", "v1"), songs("abc")));
    let _ = a.update(Message::Nav(MIX.into()));
    let _ = a.update(Message::RowMenu(MIX.into(), 2));
    loaded(&mut a, "lib", lib(lists("v2"), vec![]));
    assert!(a.pending.contains("playlist:p#0") && a.selected(MIX));
    assert!(!a.cache.contains_key("playlist:q"));
    assert_eq!(rows(&a, MIX), "abc");
    loaded(&mut a, MIX, (playlist("p", "v2"), songs("xcab")));
    assert_eq!(
        (a.selection.clone(), a.picked.clone()),
        (Some((MIX.into(), 1)), [1].into())
    );
    assert_eq!(a.menu.map(|m| m.row), Some(format!("{MIX}#1")));
}

#[tokio::test]
async fn an_add_that_loads_the_playlist_keeps_the_selected_songs() {
    let url = serve(|_| {
        let entry = json!([{"id": "c"}, {"id": "a"}, {"id": "b"}]);
        let list = json!({"status": "ok", "playlist": {"id": "p", "entry": entry}});
        ("200 OK", json!({"subsonic-response": list}).to_string())
    });
    let mut a = server_app(url, false);
    let p = Playlist {
        song_count: 3,
        ..playlist("p", "v1")
    };
    put(&mut a, "lib", lib(vec![p.clone()], vec![]));
    let t = a.update(Message::AddToPlaylist("p".into(), vec!["z".into()]));
    let _ = a.update(Message::Nav(MIX.into()));
    loaded(&mut a, MIX, (p, songs("abc")));
    let _ = a.update(Message::RowMenu(MIX.into(), 2));
    drain(&mut a, t, |a| a.dirty.contains_key(MIX)).await;
    assert_eq!(rows(&a, MIX), "cab");
    assert_eq!(
        (a.selection.clone(), a.picked.clone()),
        (Some((MIX.into(), 0)), [0].into())
    );
}

#[test]
fn new_lyrics_keep_the_selected_song_of_the_lyrics_chip() {
    let mut a = test_app();
    a.catalog = catalog(vec![], songs("ab"));
    lyric_hits(&mut a, 2);
    let (mut found, hits) = a.data::<LyricHits>("words:x").expect("the hits").clone();
    found.reverse();
    let _ = a.update(Message::RowMenu("words:x".into(), 1));
    let _ = a.update(task(|a| a.lyrics_ready(2)));
    assert!(a.pending.contains("words:x#0") && a.selected("words:x"));
    loaded(&mut a, "words:x", (found, hits));
    assert_eq!(a.selection, Some(("words:x".into(), 0)));
}

#[tokio::test]
async fn an_add_to_a_loading_playlist_finds_the_songs_that_it_has() {
    let url = serve(|_| {
        let entry = json!([{"id": "a"}, {"id": "b"}]);
        let list = json!({"status": "ok", "playlist": {"id": "p", "entry": entry}});
        ("200 OK", json!({"subsonic-response": list}).to_string())
    });
    let mut a = server_app(url, false);
    let p = Playlist {
        song_count: 2,
        ..playlist("p", "v1")
    };
    put(&mut a, "lib", lib(vec![p], vec![]));
    let _ = a.update(Message::Nav(MIX.into()));
    let t = a.update(Message::AddToPlaylist("p".into(), vec!["a".into()]));
    drain(&mut a, t, |a| a.modal.is_some()).await;
    assert_eq!(a.modal, Some(("p".into(), modal::DUPLICATE)));
}
