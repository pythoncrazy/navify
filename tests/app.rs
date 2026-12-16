use std::sync::Arc;

use navify::api::{Album, Artist, Lyrics, Playlist, Song, Trio, parse};
use navify::app::{AnyData, App, Lib, Message, act};
use navify::pages::{banner, lyric_line, lyric_wait};
use serde_json::json;

fn app() -> App {
    static DIR: std::sync::Once = std::sync::Once::new();
    let dir = std::env::temp_dir().join(format!("navify-app-test-{}", std::process::id()));
    DIR.call_once(|| {
        for k in ["XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME"] {
            unsafe { std::env::set_var(k, &dir) };
        }
    });
    let mut app = App::new();
    let server = serde_json::from_value(json!({"url": "http://127.0.0.1:9"}));
    app.session = Some(navify::api::Session::new(server.expect("server")));
    app
}

fn items<T: navify::api::Data>(ids: impl IntoIterator<Item = String>) -> T {
    parse(ids.into_iter().map(|id| json!({"id": id})).collect()).expect("items")
}

fn songs(ids: &str) -> Vec<Song> {
    items(ids.chars().map(String::from))
}

fn titled(titles: [&str; 3], secs: u32) -> Vec<Song> {
    let song = |t| json!({"id": t, "title": t, "duration": secs});
    parse(titles.map(song).into()).expect("songs")
}

type Page = (Vec<Album>, usize);

fn albums(first: usize, n: usize, total: usize) -> Page {
    (items((first..first + n).map(|i| i.to_string())), total)
}

fn send(app: &mut App, message: Message) {
    drop(app.update(message));
}

fn load(app: &mut App, key: &str, off: usize, data: impl std::any::Any + Send + Sync) {
    send(app, Message::Loaded(key.into(), off, Ok(Arc::new(data))));
}

fn ids(app: &App) -> String {
    app.queue.iter().map(|s| s.id.as_ref()).collect()
}

fn cur(app: &App) -> String {
    app.current_song().expect("a song plays").id.to_string()
}

#[test]
fn page_navigation_keeps_rows_and_artist_data() {
    let mut app = app();
    for (offset, n) in [(0, 100), (100, 50)] {
        load(&mut app, "albums", offset, albums(offset, n, 150));
    }
    let p = app.data::<Page>("albums").expect("merged page");
    assert!(p.0.len() == 150 && p.0[120].id.as_ref() == "120");
    send(&mut app, Message::Nav("album:120".into()));
    assert!(app.seeds.contains_key("album:120"));
    send(&mut app, Message::Nav("search:long".into()));
    assert!(app.seeds.is_empty());
    assert_eq!(app.search_q, "long");
    send(&mut app, Message::Search(String::new()));
    assert_eq!(app.route, "search");
    send(&mut app, Message::Back);
    assert!(app.search_q.is_empty());
    let ar: Artist = parse(json!({"id": "ar1", "name": "A", "mbzArtistId": "m1"})).expect("artist");
    load(&mut app, "artists", 0, (vec![ar.clone()], 1usize));
    send(&mut app, Message::Nav("artist:ar1".into()));
    assert!(app.pending.contains("banner:mb:m1#0") && banner(&app) == Some(String::new()));
    let bare: Artist = parse(json!({"id": "ar1", "name": "A"})).expect("artist");
    load(&mut app, "artist:ar1", 0, (bare, Vec::<Album>::new()));
    assert_eq!(app.find_artist("ar1").unwrap().music_brainz_id, "m1");
    load(&mut app, "banner:mb:m1", 0, String::new());
    assert!(banner(&app).is_none());
    send(&mut app, Message::Nav("home".into()));
    send(&mut app, Message::Nav("artist:ar1".into()));
    assert!(!app.pending.contains("banner:mb:m1#0"));
}

#[tokio::test]
async fn shuffle_keeps_the_current_song() {
    let mut app = app();
    send(&mut app, Message::Play(songs("abcdef"), 3, "t".into()));
    assert_eq!(cur(&app), "d");
    send(&mut app, Message::Shuffle);
    assert_eq!(cur(&app), "d");
    send(&mut app, Message::Play(songs("abcdef"), 2, "t".into()));
    assert_eq!(cur(&app), "c");
    send(&mut app, Message::Queue(songs("z"), false));
    let order = app.shuffle.clone().expect("shuffle is on");
    let last = *order.last().expect("order") as usize;
    assert_eq!(app.queue[last].id.as_ref(), "z");
    send(&mut app, Message::PlayQueue(2));
    let playing = cur(&app);
    send(&mut app, Message::QDel(0));
    assert_eq!(cur(&app), playing);
    send(&mut app, Message::QDel(99));
    assert!(app.real_at(99) == 99 && cur(&app) == playing);
    send(&mut app, Message::Shuffle);
    assert!(cur(&app) == playing && app.shuffle.is_none());
    send(&mut app, Message::Play(songs("ab"), 0, "t".into()));
    send(&mut app, Message::Prev);
    assert!(cur(&app) == "a" && app.playing);
    send(&mut app, Message::Next(true));
    send(&mut app, Message::Next(false));
    assert!(cur(&app) == "a" && !app.playing && app.position == 0.0);
    assert_eq!(app.title(), "Navify");
    send(&mut app, Message::Toggle);
    assert!(app.playing && app.title().starts_with(&*app.queue[0].title));
    send(&mut app, Message::Play(songs("abcd"), 0, "t".into()));
    app.qmove = Some((1, 3));
    let _ = app.q_drop();
    assert!(ids(&app) == "acdb" && app.qmove.is_none());
    app.qmove = Some((0, 2));
    let _ = app.q_drop();
    assert_eq!(app.queue[0].id.as_ref(), "a");
}

#[tokio::test]
async fn play_button_keeps_shuffle_and_shuffle_starts_anywhere() {
    let mut app = app();
    let key = "album:a1".to_string();
    let album: Album = parse(json!({"id": "a1"})).expect("album");
    load(&mut app, &key, 0, (album, songs("abcdef")));
    send(&mut app, Message::PlayCtx(key.clone(), 0));
    assert!(app.shuffle.is_none());
    send(&mut app, Message::Shuffle);
    send(&mut app, Message::PlayCtx(key.clone(), 0));
    assert!(app.shuffle.is_some());
    send(&mut app, Message::Shuffle);
    let first = (0..30).map(|_| {
        send(&mut app, Message::PlayCtx(key.clone(), 1));
        cur(&app)
    });
    assert!(first.collect::<std::collections::HashSet<_>>().len() > 1);
}

#[test]
fn long_durations_show_hours() {
    assert_eq!(navify::view::fmt_dur(3725.0), "1:02:05");
    let long = [36.0, 96.0, 3725.0].map(navify::view::fmt_long);
    assert_eq!(long, ["36 sec", "1 min 36 sec", "1 hr 2 min"]);
}

#[test]
fn gain_follows_the_replaygain_settings() {
    let mut app = app();
    let rg = json!({"id": "s", "replayGain": {"trackGain": 6.0, "trackPeak": 1.5}});
    let song: Song = parse(rg).expect("song");
    let db = |app: &App| 20.0 * app.gain(&song).log10();
    assert!((db(&app) + 20.0 * 1.5f32.log10()).abs() < 0.01);
    app.cfg.settings.rg_clip = false;
    assert!((db(&app) - 6.0).abs() < 0.01);
    app.cfg.settings.preamp_db = -2.0;
    assert!((db(&app) - 4.0).abs() < 0.01);
    app.cfg.settings.replaygain = "off".into();
    assert_eq!(app.gain(&song), 1.0);
    let rg =
        json!({"id": "a", "replayGain": {"albumGain": 6.0, "albumPeak": 2.0, "trackPeak": 1.0}});
    let song: Song = parse(rg).expect("song");
    (app.cfg.settings.replaygain, app.cfg.settings.rg_clip) = ("album".into(), true);
    app.cfg.settings.preamp_db = 0.0;
    assert!((20.0 * app.gain(&song).log10() + 20.0 * 2.0f32.log10()).abs() < 0.01);
}

#[tokio::test]
async fn log_out_clears_the_play_state() {
    let mut app = app();
    let songs = ["a", "b", "c"].map(|id| json!({"id": id, "duration": 0.5, "playCount": 4}));
    let songs: Vec<Song> = parse(songs.into()).expect("songs");
    for _ in 0..2 {
        send(&mut app, Message::Play(songs.clone(), 1, "t".into()));
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        send(&mut app, Message::Toggle);
    }
    assert!(!app.pending.contains("lyrics:b#0"));
    send(&mut app, Message::Panel(1));
    assert!(app.pending.contains("lyrics:b#0"));
    assert_eq!(app.plays.get("b"), Some(&6));
    (app.ctx, app.qmove) = ("album:a1".into(), Some((1, 2)));
    let _ = app.q_clear();
    assert!(app.ctx.is_empty() && app.source.is_empty() && app.qmove.is_none());
    send(&mut app, Message::Shuffle);
    app.starred.insert("a".into(), true);
    send(&mut app, Message::LogOut);
    assert!(app.queue.is_empty() && app.shuffle.is_none() && app.starred.is_empty());
    assert!(app.plays.is_empty());
    assert!(app.current_song().is_none() && app.route == "login");
    send(&mut app, Message::Key("C+,".into(), false));
    assert_eq!(app.route, "login");
}

#[tokio::test]
async fn playlist_search_and_sort_keep_the_server_order() {
    let mut app = app();
    let key = "playlist:p1".to_string();
    send(&mut app, Message::Nav(key.clone()));
    let pl: Playlist = parse(json!({"id": "p1", "name": "P"})).expect("playlist");
    load(&mut app, &key, 0, (pl, titled(["c", "a", "b"], 60)));
    send(&mut app, Message::PlAdd("p1".into(), vec!["a".into()]));
    assert!(app.modal.as_ref().is_some_and(|m| m.1 == 7) && app.held.is_some());
    send(&mut app, Message::MenuClose);
    assert!(app.modal.is_none() && app.held.is_none());
    send(&mut app, act(|a| a.pl_sort = 1));
    send(&mut app, Message::PlayAt(key.clone(), 0));
    assert_eq!(ids(&app), "abc");
    app.cfg.settings.play_mode = 3;
    send(&mut app, Message::PlayAt(key.clone(), 2));
    assert_eq!(ids(&app), "acbc");
    send(&mut app, act(|a| a.pl_find = Some("B".into())));
    send(&mut app, Message::SelectAll);
    send(&mut app, Message::DeleteSel);
    let (p, left) = app.data::<(Playlist, Vec<Song>)>(&key).expect("playlist");
    assert_eq!(left.iter().map(|s| s.id.as_ref()).collect::<String>(), "ca");
    assert_eq!((p.song_count, p.duration), (2, 120.0));
    app.lib_find = Some("P".into());
    send(&mut app, Message::MenuClose);
    assert!(app.pl_find.is_none() && app.lib_find.is_none());
}

#[tokio::test]
async fn queue_filter_skips_songs_and_replace_asks_first() {
    let mut app = app();
    let songs = titled(["a", "b (Live)", "c"], 0);
    app.cfg.settings.queue_skip = " live ,".into();
    send(&mut app, Message::Play(songs.clone(), 2, "t".into()));
    assert_eq!(app.queue.len(), 2);
    assert_eq!(cur(&app), "c");
    app.cfg.settings.confirm_queue = true;
    send(&mut app, Message::Play(songs, 0, "u".into()));
    assert!(app.modal.as_ref().is_some_and(|m| m.1 == 4) && cur(&app) == "c");
    send(&mut app, Message::Confirm);
    assert!(app.modal.is_none() && cur(&app) == "a");
    app.sel = Some(("album:gone".into(), 3));
    send(&mut app, Message::Arrow(false));
    send(&mut app, Message::Queue(Vec::new(), false));
    assert!(app.toast.is_none());
    let dir = json!([{"id": "d1", "isDir": true}, {"id": "s1"}]);
    let dir: Vec<Song> = parse(dir).expect("entries");
    let fkey = "folder:f1".to_string();
    load(&mut app, &fkey, 0, ("F".to_string(), dir));
    app.sel = Some((fkey.clone(), 1));
    send(&mut app, Message::Arrow(true));
    assert_eq!(app.sel.as_ref().map(|s| s.1), Some(1));
    send(&mut app, Message::PlayAt(fkey, 0));
    assert!(app.modal.is_none() && app.toast.is_none() && cur(&app) == "a");
    send(&mut app, Message::Seek(99.0));
    assert_eq!(app.position, 0.0);
}

#[tokio::test]
async fn queue_and_pages_stay_in_order() {
    let mut app = app();
    send(&mut app, Message::Play(songs("abcdef"), 1, "t".into()));
    send(&mut app, Message::Shuffle);
    send(&mut app, Message::Queue(songs("xy"), true));
    send(&mut app, Message::Shuffle);
    assert_eq!(ids(&app), "abxycdef");
    send(&mut app, Message::Next(true));
    assert_eq!(app.current_song().map(|s| s.id.as_ref()), Some("x"));
    app.cfg.settings.queue_skip = "a,b,c,d,e,f".into();
    send(&mut app, Message::Shuffle);
    send(
        &mut app,
        Message::Play(titled(["a", "b", "c"], 0), 0, "t".into()),
    );
    send(&mut app, Message::Queue(songs("z"), false));
    assert!(ids(&app) == "z" && app.shuffle.as_ref().is_some_and(|o| o.len() == 1));
    send(&mut app, Message::Nav("albums".into()));
    load(&mut app, "albums", 0, albums(0, 100, 300));
    app.sel = Some(("albums".into(), 5));
    let snap = app.cache["albums"].1.clone();
    load(&mut app, "albums", 100, albums(100, 100, 300));
    load(&mut app, "albums", 100, albums(100, 100, 300));
    let p = app.data::<Page>("albums").expect("pages");
    assert!(p.0.len() == 200 && p.0[150].id.as_ref() == "150");
    assert_eq!(app.sel, Some(("albums".into(), 5)));
    let old = snap.downcast_ref::<Page>().expect("old page");
    assert_eq!(old.0.len(), 100);
    let mut first = albums(0, 100, 300);
    first.0[0].name = "New".into();
    load(&mut app, "albums", 0, first);
    let p = app.data::<Page>("albums").expect("pages");
    assert!(p.0.len() == 200 && p.0[0].name.as_ref() == "New" && p.0[150].id.as_ref() == "150");
    let mut first = albums(0, 100, 300);
    first.0[0].id = "changed".into();
    load(&mut app, "albums", 0, first);
    let p = app.data::<Page>("albums").expect("pages");
    assert_eq!(p.0.len(), 100);
}

#[tokio::test]
async fn navigation_clears_page_controls_and_keeps_sidebar_hover() {
    let mut app = app();
    send(&mut app, Message::Nav("settings".into()));
    send(&mut app, Message::LibMenu("liked".into()));
    assert!(app.menu.is_none());
    app.pl_more = Some("x".into());
    send(&mut app, Message::MenuClose);
    assert!(app.pl_more.is_none());
    send(&mut app, Message::Panel(4));
    app.pl_more = Some("y".into());
    send(&mut app, Message::Panel(4));
    assert!(app.panel == 0 && app.pl_more.is_none());
    app.sel = Some(("settings".into(), 1));
    send(&mut app, Message::Star(2, vec!["a".into()], true));
    assert_eq!(app.sel, Some(("settings".into(), 1)));
    app.full = true;
    send(&mut app, Message::Nav("liked".into()));
    assert!(!app.full && app.route == "liked");
    app.sel = Some(("liked".into(), 0));
    send(&mut app, Message::Star(2, vec!["a".into()], false));
    assert!(app.sel.is_none());
    assert!(matches!(navify::view::go("album", ""), Message::Noop));
    let e: AnyData = Arc::new("Failed".to_string());
    app.cache
        .insert("playlist:p1".into(), (std::time::Instant::now(), e));
    let pl: Playlist = parse(json!({"id": "p1", "name": "P"})).expect("playlist");
    let lib = Lib {
        playlists: vec![pl],
        ..Default::default()
    };
    app.cache
        .insert("lib".into(), (std::time::Instant::now(), Arc::new(lib)));
    app.hover = Some("lib:playlist:p1".into());
    send(&mut app, Message::Nav("playlist:p1".into()));
    assert!(app.seeds.contains_key("playlist:p1"));
    assert_eq!(app.hover.as_deref(), Some("lib:playlist:p1"));
    app.hover = Some("playlist:p1#0".into());
    send(&mut app, Message::Nav("liked".into()));
    assert!(app.hover.is_none());
    app.full = true;
    app.panel = 2;
    app.lib_find = Some("a".into());
    send(&mut app, Message::LogOut);
    assert!(!app.full && app.panel == 0 && app.lib_find.is_none());
}

#[test]
fn cover_cache_drops_large_covers_over_the_limit() {
    let mut app = app();
    let cover = |bytes| {
        let handle = iced::widget::image::Handle::from_rgba(1, 1, vec![0; 4]);
        (iced::Color::BLACK, handle, bytes)
    };
    for k in 0..4 {
        app.covers.insert(format!("c{k}"), 640, cover(3 << 20));
    }
    assert!(app.covers.bytes <= 8 << 20 && app.covers.get("c3", 640).is_some());
    app.covers.insert("p#a".into(), 640, cover(100));
    app.covers.insert("p".into(), 128, cover(10));
    let before = app.covers.bytes;
    app.covers.insert("p#b".into(), 128, cover(20));
    assert_eq!(app.covers.bytes, before - 110 + 20);
}

#[test]
fn settings_check_rejects_values_out_of_range() {
    let legacy = json!({"system_frame": true, "tray": true, "zoom": 1.25});
    let saved: navify::config::Settings = serde_json::from_value(legacy).expect("old settings");
    assert!(saved.tray && saved.zoom == 1.25 && saved.window == (1280.0, 800.0));
    let mut settings = navify::config::Settings::default();
    assert!(settings.check().is_ok());
    settings.crossfade_secs = 60.0;
    assert!(settings.check().is_err());
    settings = serde_json::from_value(json!({"zoom": 3.0})).expect("settings");
    assert!(settings.check().is_err());
}

#[test]
fn lyrics_follow_the_position() {
    let mut app = app();
    let mut songs = songs("a");
    songs[0].duration = 10.0;
    app.queue = songs.into();
    send(&mut app, Message::Nav("lyrics".into()));
    let lines = [(1000, "a"), (1600, "b"), (4000, "c")];
    let lyrics = Lyrics {
        synced: true,
        offset: 0,
        lines: lines.map(|(ms, text)| (Some(ms), text.into())).into(),
    };
    load(&mut app, "lyrics:a", 0, vec![lyrics]);
    assert_eq!((lyric_line(&app), lyric_wait(&app)), (0, Some(1008)));
    app.position = 1.0;
    assert_eq!((lyric_line(&app), lyric_wait(&app)), (0, Some(609)));
    app.lyric = false;
    assert_eq!(lyric_line(&app), usize::MAX - 1);
    send(&mut app, Message::Seek(1.6));
    assert_eq!((lyric_line(&app), lyric_wait(&app)), (1, Some(1000)));
    app.position = 5.0;
    assert_eq!((lyric_line(&app), lyric_wait(&app)), (2, None));
}

#[test]
fn fullscreen_and_transient_sizes_do_not_replace_the_window_size() {
    let mut app = App::default();
    app.cfg.settings.zoom = 1.25;
    send(&mut app, Message::Resize(960.0, 640.0));
    send(&mut app, Message::Resize(1.0, 480.0));
    assert_eq!(app.view_size(), (960.0, 640.0));
    let _ = app.set_full(true);
    send(&mut app, Message::Resize(1600.0, 900.0));
    assert_eq!(app.view_size(), (1600.0, 900.0));
    assert_eq!(app.cfg.settings.window, (1200.0, 800.0));
    let _ = app.set_full(false);
    assert_eq!(app.view_size(), (960.0, 640.0));
}

#[test]
fn a_late_window_event_cannot_change_a_new_window() {
    let mut app = App::default();
    let old = iced::window::Id::unique();
    send(&mut app, Message::ShowWindow);
    let size = app.view_size();
    let resize = iced::window::Event::Resized(iced::Size::new(900.0, 600.0));
    send(&mut app, Message::Window(old, resize));
    send(&mut app, Message::Minimized(old));
    assert_eq!(app.view_size(), size);
    assert!(!app.hidden);
}

#[test]
fn search_prefers_exact_names_and_shows_the_top_hit_once() {
    let artist = |name: &str| Artist {
        name: name.into(),
        ..Artist::default()
    };
    let album = |name: &str| Album {
        name: name.into(),
        ..Album::default()
    };
    let song = |title: &str, album: &str| Song {
        title: title.into(),
        album: album.into(),
        ..Song::default()
    };
    let (artists, albums) = ([artist("Another")], [album("An")]);
    let songs = [song("An", "")];
    let hits = |q| navify::pages::search_hits((&artists, &albums, &songs), q);
    assert_eq!(hits("AN"), (Some((1, 0)), vec![(2, 0), (0, 0)]));
    assert_eq!(hits("a").0, Some((0, 0)));
    assert_eq!(hits("other").0, Some((2, 0)));
    let artists = [artist("Beyoncé")];
    let hits = |q| navify::pages::search_hits((&artists, &[], &songs), q).0;
    assert_eq!((hits("beyonce"), hits("Bey")), (Some((0, 0)), Some((0, 0))));
    let pepper = "Sgt. Pepper's Lonely Hearts Club Band (Super Deluxe Edition)";
    let (artists, albums) = ([artist("The Beatles")], [album(pepper)]);
    let songs = ["Strawberry Fields Forever", "Beatles Interview"].map(|t| song(t, pepper));
    let hits = |q| navify::pages::search_hits((&artists, &albums, &songs), q);
    let (top, rest) = hits("sgt pepper super deluxe");
    assert_eq!((top, rest[0]), (Some((1, 0)), (2, 0)));
    assert_eq!(hits("beatles").0, Some((0, 0)));
}

#[test]
fn page_cache_evicts_old_entries_but_keeps_the_route_and_lib() {
    let mut app = app();
    load(&mut app, "songs:recent", 0, (vec![Song::default()], 1usize));
    load(&mut app, "lib", 0, Lib::default());
    send(&mut app, Message::Nav("album:a".into()));
    let album = (Album::default(), Vec::<Song>::new());
    load(&mut app, "album:a", 0, album);
    for n in 0..100 {
        load(&mut app, &format!("search:{n:02}"), 0, Trio::default());
    }
    assert_eq!(app.cache.len(), 64);
    for key in ["lib", "album:a", "songs:recent", "search:99"] {
        assert!(app.cache.contains_key(key));
    }
    assert!(!app.cache.contains_key("search:00"));
}

#[tokio::test]
async fn playback_does_not_count_a_track_before_it_starts() {
    let mut app = app();
    app.player = None;
    app.cfg.settings.crossfade_secs = 12.;
    let song = parse(json!({"id": "short", "duration": 3})).expect("song");
    send(&mut app, Message::Play(vec![song], 0, String::new()));
    assert!(!app.plays.contains_key("short"));
    let _ = app.q_clear();
    assert!(app.plays.is_empty());
}

#[test]
fn batch_likes_keep_order_counts_and_shared_snapshots() {
    let mut app = app();
    load(&mut app, "songs", 0, (songs("abc"), 3usize));
    load(&mut app, "lib", 0, Lib::default());
    assert!(app.cache.contains_key("songs"));
    send(&mut app, Message::Nav("liked".into()));
    let old = app.cache["lib"].1.clone();
    send(
        &mut app,
        Message::Star(2, ["a", "b", "a", "c"].map(Arc::from).into(), true),
    );
    send(&mut app, Message::Star(2, vec!["b".into()], false));
    let old = old.downcast_ref::<Lib>().expect("snapshot");
    assert!(old.songs.is_empty());
    let lib = app.data::<Lib>("lib").expect("library");
    assert_eq!(lib.songs.len(), 2);
    assert!(lib.songs.iter().map(|s| s.id.as_ref()).eq(["c", "a"]));
}

#[test]
fn a_genre_tile_uses_the_cover_of_an_album_with_several_genres() {
    let mut app = app();
    let album = json!({"id": "a", "genre": "Rock", "genres": [{"name": "Rock"}, {"name": "Jazz"}]});
    let albums = vec![parse(album).expect("album")];
    let lib = Lib {
        albums,
        ..Lib::default()
    };
    load(&mut app, "lib", 0, lib);
    let cover = |name| navify::pages::genre_cover(&app, name);
    assert_eq!((cover("Jazz"), cover("Folk")), (Some("a"), None));
}
