use std::io::{Read, Write};
use std::net::TcpListener;

use serde_json::json;

use super::*;
use crate::api::{Server, parse};

const MIX: &str = "playlist:p";

fn song(id: &str) -> Song {
    Song {
        id: id.into(),
        title: id.into(),
        duration: 60.0,
        ..Default::default()
    }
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

fn catalog(albums: Vec<Album>, songs: Vec<Song>) -> Option<Catalog> {
    Some(Catalog::new("scan".into(), (vec![], albums, songs)))
}

fn test_app() -> App {
    server_app("http://127.0.0.1:9".into(), false)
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
    drop(a.update(Message::Loaded(key.into(), 0, Ok(Arc::new(page)))));
}

fn send<const N: usize>(a: &mut App, messages: [Message; N]) {
    messages.into_iter().for_each(|m| drop(a.update(m)));
}

fn playing(a: &App) -> &str {
    &a.current_song().expect("playing").id
}

fn rows(a: &App, key: &str) -> String {
    ids(a.songs_of(key).expect("a song list").0.iter())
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

fn serve(reply: impl Fn(&str) -> (&'static str, String) + Send + Clone + 'static) -> String {
    let server = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", server.local_addr().expect("address"));
    std::thread::spawn(move || {
        for client in server.incoming() {
            let (mut client, reply) = (client.expect("client"), reply.clone());
            std::thread::spawn(move || {
                let mut head = [0; 4096];
                let n = client.read(&mut head).expect("request");
                let (status, body) = reply(&String::from_utf8_lossy(&head[..n]));
                let n = body.len();
                let head = format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {n}");
                let kind = "Content-Type: application/json";
                write!(client, "{head}\r\n{kind}\r\n\r\n{body}").expect("reply");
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
fn compact_rows_and_recent_covers_follow_the_view() {
    let mut app = test_app();
    app.route = "songs".into();
    let song = |cover: &str| Song {
        cover: cover.into(),
        ..song(cover)
    };
    put(&mut app, "songs", (vec![song("c0"), song("")], 2usize));
    let draw = |app: &App| {
        drop(app.view());
        app.covers.frame.borrow().clone()
    };
    let has = |app: &App, id: &str| draw(app).contains(&(id.into(), 128));
    assert!(has(&app, "c0") && !has(&app, ""));
    let _ = app.handle(Message::Covers);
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
        drop(app.view());
        let _ = app.handle(Message::Covers);
    }
    assert!(app.covers.want.contains(&("recent#2".into(), 128)));
    let past = (1..50).map(|n| song(&format!("past{n}")));
    app.recent.extend(past);
    assert!(!has(&app, "past49"));
    app.queue_y = 2600.0;
    assert!(has(&app, "past49") && !has(&app, "recent#2"));
}

#[test]
fn the_header_color_keeps_white_text_readable() {
    use crate::theme::{DEEP, HEAD, limit, pale};
    use ::image::{ImageFormat, Rgb, RgbImage};
    let color = |parts: &[(u32, [u8; 3])]| {
        let part = |x| parts.iter().find(|part| x < part.0).expect("a part").1;
        let img = RgbImage::from_fn(64, 64, |x, _| Rgb(part(x)));
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, ImageFormat::Png).expect("a PNG");
        let file = std::path::Path::new("/dev/null/cover");
        let cover = decode(png.into_inner().into(), "x", 64, None, file);
        cover.expect("a cover").0.into_rgba8()
    };
    let (yellow, sky, red) = ([240, 184, 24], [136, 200, 232], [216, 48, 56]);
    assert_eq!(color(&[(48, yellow), (64, red)]), [216, 48, 56, 255]);
    assert_eq!(color(&[(36, yellow), (64, sky)]), [136, 200, 232, 255]);
    assert_eq!(color(&[(64, yellow)]), [240, 184, 24, 255]);
    let (pink, orange, blue) = ([224, 112, 120], [240, 168, 96], [8, 120, 176]);
    assert_eq!(
        color(&[(26, pink), (52, orange), (64, blue)]),
        [8, 120, 176, 255]
    );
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
    for (id, size) in c.shown.clone() {
        c.insert(id, size, (Color::BLACK, image(), 3 << 20));
    }
    assert!((0..5).all(|n| c.get(&format!("c{n}"), 300).is_some()));
    c.shown.clear();
    c.insert("next".into(), 300, (Color::BLACK, image(), 1));
    assert!(c.bytes <= COVER_CAP && c.get("next", 300).is_some());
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
    let album = Album {
        id: "z".into(),
        cover: "z#art".into(),
        ..Default::default()
    };
    a.catalog = catalog(vec![album], songs.collect());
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
    let _ = a.q_clear();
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
    let _ = a.update(Message::Play(songs("a"), 0, "t".into()));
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
        drop(a.view());
        liked(a).duration.get().copied()
    };
    assert_eq!(duration(&a), Some(30.0));
    let _ = a.update(Message::Star(SONGS, vec!["a".into()], false));
    assert_eq!(rows(&a, "liked").len(), 1);
    assert_eq!(duration(&a), Some(15.0));
    let _ = a.update(Message::Star(ALBUMS, vec!["a".into()], true));
    assert_eq!(a.star_state(ALBUMS, "a"), Some(true));
    assert_eq!(a.star_state(SONGS, "a"), Some(false));
    assert_eq!(a.star_state(ARTISTS, "a"), None);
    assert_eq!(playing(&a), "a");
    let page = (playlist("p", ""), vec![song("b"), song("a"), song("b")]);
    put(&mut a, MIX, page);
    let _ = a.update(Message::Nav(MIX.into()));
    a.pl_sort = 1;
    send(&mut a, [Message::Noop, Message::PlayAt(MIX.into(), 2)]);
    let list = a.songs_of(MIX).expect("playlist").0;
    assert!(std::ptr::eq(&a.queue[2], list.at(2)));
    assert!(a.queue.is_row(2, &list, 2) && !a.queue.is_row(2, &list, 1));
    assert_eq!((a.index, a.source.as_str()), (2, "Mix"));
    let _ = a.update(Message::PlRemove(vec![(0, "b".into())]));
    assert_eq!(rows(&a, MIX).len(), 2);
    assert_eq!(ids(a.queue.iter()), "abb");
    let add = Message::Queue(vec![song("x")], false);
    send(&mut a, [add, Message::QDel(1)]);
    assert_eq!(ids(a.queue.iter()), "abx");
    assert_eq!(playing(&a), "b");
    send(&mut a, [Message::PlayAt(MIX.into(), 1), Message::QDel(0)]);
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
    let _ = a.update(Message::PlayAt("songs".into(), 1));
    assert_eq!(ids(a.queue.iter()), "bca");
    assert_eq!(playing(&a), "c");
    assert!(std::ptr::eq(&a.queue[1], indexed_song(&a, 2)));
    let saved = a.queue.clone();
    let add = Message::Queue(songs("de"), true);
    send(&mut a, [add, Message::QDel(2)]);
    assert_eq!(ids(a.queue.iter()), "bcea");
    assert_eq!(ids(saved.iter()), "bca");
    a.qmove = Some((3, 2));
    let _ = a.q_drop();
    assert_eq!(&*a.queue[2].id, "a");
    let _ = a.update(Message::QDel(0));
    assert_eq!(playing(&a), "c");
    a.cfg.settings.queue_skip = "A".into();
    let _ = a.update(Message::PlayAt("songs".into(), 2));
    assert_eq!(ids(a.queue.iter()), "a");
    a.cfg.settings.queue_skip.clear();
    let _ = a.update(Message::PlayCtx("songs".into(), 0));
    assert_eq!(a.queue.len(), 3);
}

#[tokio::test]
async fn library_loads_keep_the_playlists_that_did_not_change() {
    let mut a = index_app();
    let _ = a.update(Message::Nav(MIX.into()));
    assert_eq!(rows(&a, MIX), "bab");
    let old = a.cache[MIX].1.clone();
    a.sel = Some((MIX.into(), 2));
    a.picked.insert(2);
    let same = a.data::<Lib>("lib").expect("library").clone();
    loaded(&mut a, "lib", same.clone());
    assert!(Arc::ptr_eq(&old, &a.cache[MIX].1));
    assert!(a.picked.contains(&2));
    loaded(&mut a, "lib", lib(vec![playlist("p", "v2")], vec![]));
    assert!(!a.cache.contains_key(MIX) && a.pending.contains("playlist:p#0"));
    assert!(a.picked.is_empty());
    a.pending.remove("playlist:p#0");
    a.asked.remove(MIX);
    loaded(&mut a, "lib", same);
    let dest = playlist("dest", "");
    a.edit::<Lib>("lib", |l| l.playlists.push(dest.clone()));
    let copy = || Message::AddCtx(MIX.into(), "dest".into());
    let _ = a.update(copy());
    let p = a.playlist("dest").expect("destination");
    assert_eq!((p.song_count, p.duration), (3, 180.0));
    let key = "playlist:dest";
    assert!(!a.cache.contains_key(key) && !a.dirty[key].reload);
    put(&mut a, key, (dest, Vec::<Song>::new()));
    let _ = a.update(copy());
    assert_eq!(rows(&a, key), "bab");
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
    let current = a.current_song().expect("playing").clone();
    let id = current.id.clone();
    a.starred.insert(id.clone(), false);
    loaded(&mut a, "lib", lib(vec![], vec![current]));
    let track = a.current_song().expect("playing");
    assert!(a.is_starred(&id, track.starred));
    assert_eq!(a.star_state(ALBUMS, &id), Some(false));
    let indexed = a.catalog.as_ref().expect("catalog").song(&id);
    assert!(std::ptr::eq(track, indexed.expect("song")));
    loaded(&mut a, "lib", Lib::default());
    assert!(!a.is_starred(&id, true));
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
    let star = |kind, ids: &[&str], on| {
        let ids = ids.iter().map(|&id| id.into()).collect();
        Message::Star(kind, ids, on)
    };
    for m in [
        star(SONGS, &["b", "d", "b"], true),
        star(SONGS, &["b"], false),
        star(ALBUMS, &["b"], false),
        star(ARTISTS, &["b"], false),
        star(SONGS, &["a", "c"], false),
        star(SONGS, &ids, false),
    ] {
        a.toast = None;
        let t = a.update(m);
        drain(&mut a, t, |_| false).await;
        assert!(a.toast.is_some());
        let l = a.data::<Lib>("lib").expect("library");
        assert!(l.songs.iter().map(|x| &*x.id).eq(ids));
        assert!(l.albums.iter().map(|x| &*x.id).eq(ids));
        assert!(l.artists.iter().map(|x| &*x.id).eq(ids));
        assert!(a.is_starred("b", true) && !a.is_starred("d", false));
    }
    for (id, on) in [("d", true), ("b", false)] {
        let toggles = [on, !on].map(|on| a.update(star(SONGS, &[id], on)));
        let rates = [3, 5].map(|n| a.update(Message::Rate(id.into(), n)));
        let all = Task::batch(toggles.into_iter().chain(rates));
        drain(&mut a, all, |_| false).await;
        assert_eq!(a.is_starred(id, !on), !on);
        assert!(a.ratings.is_empty() && a.busy.is_empty());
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
async fn smart_playlists_keep_their_songs() {
    for (rules, left) in [(json!({"all": []}), "abc"), (().into(), "")] {
        let mut a = playlist_app(rules);
        let _ = a.update(Message::RowMenu(MIX.into(), 0));
        let kind = &a.menu.as_ref().expect("a menu").kind;
        assert_eq!(matches!(kind, MenuKind::Song(_, Some(_))), left.is_empty());
        let remove = [Message::MenuClose, Message::SelectAll, Message::DeleteSel];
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
    let _ = a.update(remove);
    assert_eq!(rows(&a, MIX), "bc");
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
        assert_eq!(rows(&a, MIX), "abc");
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
    let load = |a: &mut App, changed| loaded(a, "lib", lib(vec![playlist("p", changed)], vec![]));
    for (changed, again) in [("v1", false), ("", true)] {
        put(&mut a, MIX, (playlist("p", changed), songs("a")));
        let _ = a.update(Message::Nav(MIX.into()));
        load(&mut a, changed);
        assert!(a.cache.contains_key(MIX), "{changed}");
        assert_eq!(a.pending.remove("playlist:p#0"), again);
        load(&mut a, "v2");
        assert!(!a.cache.contains_key(MIX) && a.pending.remove("playlist:p#0"));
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
    let play = Message::Play(songs("abc"), 0, String::new());
    send(&mut a, [play, Message::QDel(1)]);
    let n = a.player.as_ref().map_or(0, |p| p.plays());
    let _ = a.audio_event(n, navify_audio::Event::Started("b".into()));
    assert_eq!(playing(&a), "c");
}

#[tokio::test]
async fn an_album_from_the_index_stays_after_a_failed_load() {
    let mut a = test_app();
    let albums = parse(json!([{"id": "x", "name": "X"}])).expect("albums");
    let songs = parse(json!([{"id": "s", "albumId": "x"}])).expect("songs");
    a.catalog = catalog(albums, songs);
    let _ = a.nav("album:x".into());
    let _ = a.update(Message::Loaded("album:x".into(), 0, Err("down".into())));
    let page = a.data::<AlbumPage>("album:x");
    assert!(page.is_some_and(|p| p.1.len() == 1) && a.toast.is_some());
}

#[tokio::test]
async fn a_restored_queue_waits_for_the_last_save() {
    let saved = Arc::new(AtomicBool::new(false));
    let url = serve(move |head| {
        if head.contains("savePlayQueue") {
            std::thread::sleep(Duration::from_millis(300));
            saved.store(true, Relaxed);
        }
        let id = ["old", "new"][usize::from(saved.load(Relaxed))];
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
    let t = a.load_songs(a.route.clone(), true, "", "Could not play.", then);
    drain(&mut a, t, |a| a.toast.is_some()).await;
    assert_eq!(a.renewal.keys, ["songs:frequent"]);
}
