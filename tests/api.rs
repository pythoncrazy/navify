use anyhow::{Context, Error, Result};
use navify::api::{self, Album, Server, Session, Song};
use serde_json::json;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::sync::{Arc, atomic::AtomicUsize, atomic::Ordering::Relaxed};

async fn session(prefix: &str, keys: [&str; 3]) -> Session {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("navify-api-test-{}", std::process::id()));
    unsafe { std::env::set_var("XDG_CACHE_HOME", dir) };
    let file = std::fs::read_to_string(".env").unwrap_or_default();
    let [url, username, password] = keys.map(|key| {
        let name = format!("{prefix}{key}");
        let saved = || {
            let start = format!("{name}=");
            let value = file.lines().find_map(|line| line.strip_prefix(&start))?;
            Some(value.trim().trim_matches('"').to_owned())
        };
        let value = std::env::var(&name).ok().or_else(saved);
        value.unwrap_or_else(|| panic!("{name} is not set"))
    });
    Session::login(&url, &username, &password)
        .await
        .expect("login")
}

fn serve(mut reply: impl FnMut(&str) -> String + Send + 'static) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("connection");
            let mut lines = BufReader::new(&stream).lines().map_while(Result::ok);
            let request = lines.next().unwrap_or_default();
            for line in lines.take_while(|line| !line.is_empty()) {
                assert!(!line.to_lowercase().starts_with("referer:"), "{line}");
            }
            let path = request.split(' ').nth(1).unwrap_or_default();
            let _ = stream.write_all(reply(path).as_bytes());
        }
    });
    url
}

fn ok(body: &str) -> String {
    let length = body.len();
    format!("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n{body}")
}

fn counted(body: &str, total: usize) -> String {
    let header = format!("X-Total-Count: {total}\r\nConnection:");
    ok(body).replacen("Connection:", &header, 1)
}

fn moved(to: &str) -> String {
    format!(
        "HTTP/1.1 307 Moved\r\nConnection: close\r\nLocation: {to}\r\nContent-Length: 0\r\n\r\n"
    )
}

fn param(path: &str, k: &str) -> usize {
    let url = reqwest::Url::parse(&format!("http://local{path}")).expect("request");
    let value = url.query_pairs().find(|p| p.0 == k).expect("parameter").1;
    value.parse().expect("number")
}

fn in_order<'a>(ids: impl Iterator<Item = &'a Arc<str>>, off: usize) -> bool {
    (off..).zip(ids).all(|(i, id)| **id == i.to_string())
}

fn fixture(native: bool, reply: impl FnMut(&str) -> String + Send + 'static) -> Session {
    Session::new(Server {
        url: serve(reply),
        native,
        ..Default::default()
    })
}

async fn read_suite(s: &Session) -> Result<()> {
    let (page, total) = s.albums("name", &[], 0, 2, true).await?;
    assert!(total >= 2 && page.len() == 2);
    assert!(page[0].name.to_lowercase() <= page[1].name.to_lowercase());
    assert_eq!(s.albums("name", &[], 1, 1, true).await?.0[0].id, page[1].id);
    for k in "recent newest frequent random artist album year rating".split(' ') {
        s.albums(k, &[], 0, 5, true).await.context(k)?;
        s.songs(k, 0, Some(5)).await.context(k)?;
    }
    if s.server.native {
        let first = s.albums("random", &[], 0, 6, true).await?.0;
        let second = s.albums("random", &[], 6, 6, true).await?.0;
        assert_eq!(first.len() + second.len(), 12);
        assert!(first.iter().all(|a| second.iter().all(|b| a.id != b.id)));
    }
    let genre = s
        .albums("newest", &[("genre", "No Genre")], 0, 5, true)
        .await?;
    assert!(genre.0.is_empty());
    for a in &page {
        let (album, songs) = s.album(&a.id).await?;
        assert!(album.id == a.id && songs.iter().all(|x| *x.album_id == *a.id));
        assert!(songs.is_sorted_by_key(|x| (x.disc, x.track)) && !songs.is_empty());
    }
    let (album, songs) = s.album(&page[0].id).await?;
    let (artists, n) = s.artists(0, 5).await?;
    assert!(n >= artists.len() && !artists.is_empty());
    let id = &album.artist_id;
    let ((artist, discs), top, info) =
        tokio::try_join!(s.artist(id), s.top_songs(id, None), s.artist_info(id))?;
    assert!(*artist.id == **id && discs.iter().any(|a| a.id == album.id));
    assert!(top.is_empty() != s.server.native);
    assert!(info.similar.iter().all(|a| a.album_count > 0));
    let word = album.artist.split(' ').next().unwrap_or_default();
    let found = s.search(word, 20).await?.1;
    assert!(found.iter().any(|a| a.artist_id == album.artist_id));
    let (name, kids) = s.directory(&s.indexes().await?[0].id).await?;
    assert!(!name.is_empty() && !kids.is_empty());
    s.genres().await?;
    s.radios().await?;
    s.lyrics(&songs[0].id).await?;
    let all = s.everything().await?;
    let (all_artists, all_albums, all_songs) = &all;
    assert!(!all_artists.is_empty() && all_albums.len() >= page.len() && !all_songs.is_empty());
    let found = api::find(&all, &api::hay(&all), &songs[0].title.to_uppercase(), 50).2;
    assert!(found.iter().any(|x| x.id == songs[0].id));
    s.similar_songs(&songs[0].id, 3).await?;
    let cover = s.cover(&album.id, 128).await?;
    assert!(image::load_from_memory(&cover).is_ok() && s.cover_file(&album.id, 128).exists());
    Ok(())
}

#[test]
fn songs_parse_from_native_and_subsonic_json() -> Result<()> {
    let native = json!({
        "id": "n1", "title": "T", "albumId": "al1", "trackNumber": 3,
        "discNumber": 2, "starred": true, "rating": 4, "rgTrackGain": -7.5, "rgAlbumPeak": 1.2,
        "participants": {"artist": [{"id": "ar1", "name": "Ar"}]}, "hasCoverArt": true
    });
    let subsonic = json!({
        "id": "n1", "title": "T", "albumId": "al1", "track": 3, "discNumber": 2,
        "starred": "2026-01-01T00:00:00Z", "userRating": 4, "coverArt": "mf-n1_h", "year": null,
        "artists": [{"id": "ar1", "name": "Ar"}],
        "replayGain": {"trackGain": -7.5, "albumPeak": 1.2}
    });
    for value in [native, subsonic] {
        let s: Song = api::parse(value)?;
        let names = (&*s.id, &*s.cover, &*s.album_id, &*s.artists[0].name);
        assert_eq!(names, ("n1", "al1", "al1", "Ar"));
        assert_eq!(&*s.artists[0].cover, "o:ar1");
        assert_eq!((s.track, s.disc, s.starred, s.user_rating), (3, 2, true, 4));
        assert_eq!(
            (s.rg.track_gain(), s.rg.album_peak()),
            (Some(-7.5), Some(1.2))
        );
    }
    for (status, explicit) in [
        ("explicit", true),
        ("e", true),
        ("clean", false),
        ("", false),
    ] {
        let song = json!({"id": "s", "explicitStatus": status});
        assert_eq!(api::parse::<Song>(song)?.explicit, explicit);
    }
    let station = json!({"id": "r1", "name": "FM", "streamUrl": "http://x/s", "coverArt": ""});
    let station = api::parse::<Song>(station)?;
    let names = (&*station.title, &*station.url, &*station.cover);
    assert_eq!(names, ("FM", "http://x/s", ""));
    assert!(api::parse::<Song>(json!({"title": 5})).is_err());
    assert!(api::parse::<Vec<Song>>(serde_json::Value::Null)?.is_empty());
    Ok(())
}

#[test]
fn artist_text_shows_the_separate_artists() -> Result<()> {
    for (text, names, shown) in [
        ("A/B", ["A", "B"], "A, B"),
        ("AC/DC/B", ["AC/DC", "B"], "AC/DC, B"),
        ("A feat. B", ["A", "B"], "A feat. B"),
    ] {
        let artists = names.map(|name| json!({"id": name, "name": name}));
        let song = json!({"id": "s", "artist": text, "artists": artists});
        assert_eq!(&*api::parse::<Song>(song)?.artist, shown);
    }
    let one = json!({"id": "s", "artist": "AC/DC", "artistId": "x"});
    assert_eq!(&*api::parse::<Song>(one)?.artist, "AC/DC");
    let empty = json!({"id": "s", "artist": "A", "artistId": "x", "artists": []});
    let artists = api::parse::<Song>(empty)?.artists;
    assert_eq!(
        (artists.len(), &*artists[0].id, &*artists[0].name),
        (1, "x", "A")
    );
    Ok(())
}

#[test]
fn cover_ids_become_album_keys() -> Result<()> {
    for (song, cover) in [
        (json!({"id": "s", "albumId": "9", "coverArt": "9"}), "9"),
        (
            json!({"id": "s", "albumId": "al1", "hasCoverArt": false, "imageHash": "h"}),
            "al1#h",
        ),
        (
            api::parse(json!({"id": "s", "coverArt": "al-al1_h"}))?,
            "al1#h",
        ),
        (json!({"id": "s", "coverArt": "dc-al1:2"}), "al1"),
    ] {
        assert_eq!(&*api::parse::<Song>(song)?.cover, cover);
    }
    Ok(())
}

#[test]
fn albums_parse_from_native_and_subsonic_json() -> Result<()> {
    let native = json!({
        "id": "al1", "maxYear": 2015, "tags": {"recordlabel": ["L"], "releasetype": ["ep"]}
    });
    let subsonic = json!({
        "id": "al1", "year": 2015, "recordLabels": [{"name": "L"}], "releaseTypes": ["ep"],
        "releaseDate": {"year": 2015, "month": 3, "day": 9}
    });
    for value in [native, subsonic] {
        let album: Album = api::parse(value)?;
        assert_eq!(album.year, 2015);
        assert_eq!(album.labels, ["L"]);
        assert_eq!(album.release_types, ["ep"]);
    }
    let full = json!({"year": 2015, "month": 3, "day": 9});
    for (date, day, text) in [
        (full, "2015-03-09", "March 9, 2015"),
        (json!({"year": 2015, "month": 3}), "2015-03", "March 2015"),
        (json!({"year": 2015}), "2015", ""),
        (json!({}), "", ""),
    ] {
        let album: Album = api::parse(json!({"id": "al1", "releaseDate": date}))?;
        assert_eq!(album.release_date.as_ref(), day);
        assert_eq!(navify::pages::date(&album.release_date, true), text);
    }
    Ok(())
}

#[test]
fn fold_removes_case_accents_and_punctuation() {
    for (name, text) in [
        ("  Sigur Rós — AC/DC  Beyoncé ", "sigur ros acdc beyonce"),
        ("Straße", "strasse"),
        ("Işık İz", "isik iz"),
        ("Ștefan Đặng", "stefan dang"),
        ("Cœur Mægi", "coeur maegi"),
        ("ＡＢＣ　１", "abc 1"),
        ("Cafe\u{301}", "cafe"),
        ("Пётр", "петр"),
        ("ΣΟΦΌΣ", "σοφοσ"),
        ("σοφός", "σοφοσ"),
        ("東京事変", "東京事変"),
        ("!!!", "!!!"),
        (" ( ) ", "( )"),
        ("÷", "÷"),
        ("", ""),
    ] {
        assert_eq!(api::fold(name), text, "{name}");
    }
    assert_ne!(api::fold("ガ"), api::fold("カ"));
}

#[tokio::test]
async fn bad_json_from_the_server_gives_errors() {
    let bodies = [
        "[]",
        "\"ok\"",
        r#"{"subsonic-response": 5}"#,
        r#"{"subsonic-response": {"status": "ok", "album": [1]}}"#,
        r#"{"subsonic-response": {"status": "ok", "starred2": "x"}}"#,
    ];
    let mut bodies = bodies.into_iter().cycle();
    let s = fixture(false, move |_| ok(bodies.next().expect("a body")));
    for _ in 0..3 {
        let e = s.genres().await.expect_err("invalid response");
        assert!(e.to_string().contains("invalid response"), "{e}");
    }
    assert!(s.album("a").await.is_err());
    assert!(s.starred().await.is_err());
    let s = fixture(false, |path| match path.contains("getArtists") {
        true => ok(r#"{"subsonic-response":{"status":"ok"}}"#),
        false => ok("{}"),
    });
    assert!(s.everything().await.is_err());
    let s = fixture(false, |_| {
        ok(
            r#"{"subsonic-response":{"status":"failed","playlist":{"entry":[],"status":"ok"},"error":{"code":50}}}"#,
        )
    });
    let e = s.playlist("p").await.expect_err("denied");
    assert!(e.to_string().contains("permission"), "{e}");
}

#[tokio::test]
#[ignore = "needs the local test server"]
async fn local_reads_and_writes_with_both_apis() -> Result<()> {
    let mut s = session("NAVIFY_TEST_LOCAL_", ["URL", "USERNAME", "PASSWORD"]).await;
    assert!(s.server.native && !s.jwt().is_empty());
    assert!(s.server.ext.iter().any(|e| e == "topSongsByArtistId"));
    let bad = Session::new(Server {
        jwt: "x".into(),
        ..s.server.clone()
    });
    let e = bad
        .albums("newest", &[], 0, 1, true)
        .await
        .expect_err("an old token fails");
    let kind = e.downcast_ref::<std::io::Error>().map(std::io::Error::kind);
    assert_eq!(kind, Some(ErrorKind::PermissionDenied));
    read_suite(&s).await?;
    let same = async |s: &Session| {
        let jazz = s
            .albums("newest", &[("genre", "Jazz")], 0, 500, true)
            .await?
            .0;
        let recent = s.albums("recent", &[], 0, 500, true).await?.0;
        Ok::<_, Error>((s.artists(0, 500).await?.1, recent.len(), jazz.len()))
    };
    let native = same(&s).await?;
    s.server.native = false;
    assert_eq!(native, same(&s).await?);
    read_suite(&s).await?;
    let songs = s.songs("name", 0, Some(4)).await?.0;
    let ids: Vec<_> = songs.into_iter().map(|x| x.id).collect();
    let starred = async || Ok::<_, Error>(s.starred().await?.2.iter().any(|x| x.id == ids[0]));
    let album = s.albums("name", &[], 0, 1, true).await?.0.remove(0).id;
    let liked = async || Ok::<_, Error>(s.starred().await?.1.iter().any(|x| x.id == album));
    let kinds = [vec![], vec![album.clone()], ids[..1].to_vec()];
    s.star(&kinds, true).await?;
    assert!(starred().await? && liked().await?);
    s.star(&kinds, false).await?;
    assert!(!starred().await? && !liked().await?);
    s.rate(&ids[0], 4).await?;
    s.scrobble(&ids[0], false).await?;
    s.scrobble(&ids[0], true).await?;
    s.server.native = true;
    let rated: fn(&Song) -> bool = |song| song.user_rating > 0;
    let played: fn(&Song) -> bool = |song| song.play_count > 0;
    for (sort, fits) in [("rating", rated), ("recent", played), ("frequent", played)] {
        let (songs, total) = s.songs(sort, 0, Some(500)).await?;
        assert!(!songs.is_empty() && songs.iter().all(fits), "{sort}");
        assert_eq!(total, songs.len(), "{sort}");
    }
    let pl = s.playlist_create("navify test", &ids[..2]).await?;
    assert_eq!(pl.song_count, 2);
    let name = Some("navify test 2");
    s.playlist_update(&pl.id, name, None, Some(true), &ids[2..3], &[0])
        .await?;
    let (pl2, tracks) = s.playlist(&pl.id).await?;
    assert_eq!(Some(pl2.name.as_str()), name);
    assert!(pl2.public);
    assert!(tracks.iter().map(|t| &t.id).eq([&ids[1], &ids[2]]));
    s.playlist_delete(&pl.id).await?;
    assert!(!s.playlists().await?.iter().any(|p| p.id == pl.id));
    s.save_queue_ids(ids.iter().map(|id| &**id), 1, 1234)
        .await?;
    let (queue, cur, pos) = s.play_queue().await?;
    assert!(queue.iter().map(|x| &x.id).eq(&ids) && (cur, pos) == (1, 1234));
    Ok(())
}

#[tokio::test]
#[ignore = "needs the .env server"]
async fn live_reads_are_read_only() -> Result<()> {
    let s = session("NAVIDROME_", ["HOST", "USERNAME", "PASSWORD"]).await;
    let (albums, total) = s.albums("frequent", &[], 0, 5, true).await?;
    assert!(total > 0 && !albums.is_empty());
    let songs = s.album(&albums[0].id).await?.1;
    assert!(songs.iter().any(|x| x.rg.track_gain().is_some()));
    Ok(())
}

#[tokio::test]
async fn login_keeps_the_address_after_a_redirect() {
    let hits = Arc::new(AtomicUsize::new(0));
    let count = hits.clone();
    let new = serve(move |_| {
        count.fetch_add(1, Relaxed);
        ok(r#"{"subsonic-response": {"status": "ok"}}"#)
    });
    let to = new.clone();
    let old = serve(move |path| moved(&format!("{to}{path}")));
    let s = Session::login(&old, "u", "p").await.expect("login");
    assert_eq!(s.server.url, new);
    assert_eq!(hits.load(Relaxed), 1);
    let to = new.clone();
    let bare = serve(move |_| moved(&format!("{to}/rest/ping")));
    let s = Session::login(&bare, "u", "p").await.expect("login");
    assert_eq!(s.server.url, new);
    assert_eq!(hits.load(Relaxed), 3);
}

#[tokio::test]
async fn redirects_stop_after_the_limit() {
    let url = serve(moved);
    let login = Session::login(&url, "u", "p");
    let done = tokio::time::timeout(std::time::Duration::from_secs(3), login).await;
    assert!(done.expect("redirects stop").is_err());
}

#[tokio::test]
async fn catalog_and_song_pages_follow_the_returned_rows() -> Result<()> {
    let serve_reply = |path: &str| {
        let get = |k| param(path, k);
        let mut body = json!({"status": "ok"});
        let rows = |off: usize, n: usize, end: usize| -> Vec<_> {
            let row = |i: usize| json!({"id": i.to_string(), "artist": "Artist", "artistId": "a"});
            (off..end).take(n).map(row).collect()
        };
        if path.contains("getArtists") {
            body["artists"] = json!({"index": [{"artist": [{"id": "a", "name": "Artist"}]}]});
        } else if path.contains("getAlbumList2") {
            let off = get("offset");
            let cap = if off < 1000 { 500 } else { 137 };
            body["albumList2"] = json!({"album": rows(off, get("size").min(cap), 1801)});
        } else if path.contains("search3") {
            let songs = rows(get("songOffset"), get("songCount").min(67), 1403);
            body["searchResult3"] = json!({"song": songs});
        }
        ok(&json!({"subsonic-response": body}).to_string())
    };
    let s = fixture(false, serve_reply);
    let (artists, albums, songs) = s.everything().await?;
    assert_eq!(artists.len(), 1);
    assert!(Arc::ptr_eq(&artists[0].name, &songs[0].artist));
    assert!(Arc::ptr_eq(&albums[0].artists, &songs[0].artists));
    assert!(Arc::ptr_eq(&artists[0].cover, &songs[0].artists[0].cover));
    assert!(Arc::ptr_eq(&albums[0].artists, &songs[1402].artists));
    assert_eq!((albums.len(), songs.len()), (1801, 1403));
    assert!(in_order(albums.iter().map(|a| &a.id), 0));
    assert!(in_order(songs.iter().map(|s| &s.id), 0));
    for (off, n, total) in [(0, 100, 101), (1300, 100, 1401), (1400, 3, 1403)] {
        let (page, count) = s.songs("name", off, Some(100)).await?;
        assert_eq!((page.len(), count), (n, total));
        assert!(in_order(page.iter().map(|s| &s.id), off));
    }
    Ok(())
}

#[tokio::test]
async fn play_all_follows_server_page_limits() -> Result<()> {
    let s = fixture(true, |path| {
        let ids = (param(path, "_start")..5003).take(1700);
        let songs = ids.map(|i| json!({"id": i.to_string()})).collect();
        counted(&serde_json::Value::Array(songs).to_string(), 5003)
    });
    let songs = s.all_songs("name").await?;
    assert_eq!(songs.len(), 5003);
    assert!(in_order(songs.iter().map(|s| &s.id), 0));
    let s = fixture(false, |_| {
        ok(r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"a"}]}}}"#)
    });
    assert!(s.all_songs("name").await.is_err());
    assert!(s.everything().await.is_err());
    let s = fixture(true, |_| counted("[]", 12));
    assert!(s.all_songs("name").await.is_err());
    Ok(())
}

#[test]
fn local_search_preserves_rank_and_stable_ties() {
    let song = |id: &str, title: &str, plays| api::Song {
        id: id.into(),
        title: title.into(),
        artist: "Cafe".into(),
        play_count: plays,
        ..Default::default()
    };
    let songs = vec![
        song("a", "x", 100),
        song("b", "hot cafe", 9),
        song("c", "cafe two", 1),
        song("d", "Caf\u{e9}", 1),
        song("e", "Cafe", 1),
        song("f", "cafe", 2),
    ];
    let library = (vec![], vec![], songs);
    let hay = api::hay(&library);
    let ids = |query, limit| -> String {
        let (_, _, songs) = api::find(&library, &hay, query, limit);
        songs.iter().map(|song| song.id.as_ref()).collect()
    };
    assert_eq!(ids("CAFE", 8), "fdecba");
    assert_eq!(ids("cafe", 2), "fd");
    assert_eq!(ids("cafe x", 20), "a");
    assert_eq!(ids("two", 20), "c");
    assert_eq!(ids("hot", 20), "b");
    assert!(ids("?!", 3).is_empty() && ids("cafe", 0).is_empty());
}

#[test]
fn local_search_keeps_separated_matches_in_catalog_order() {
    let song = |id: &str, title: &str| api::Song {
        id: id.into(),
        title: title.into(),
        ..Default::default()
    };
    let songs = vec![
        song("a", "hit"),
        song("b", "no"),
        song("c", "hit"),
        song("d", "skip"),
        song("e", "last hit"),
    ];
    let library = (vec![], vec![], songs);
    let hay = api::hay(&library);
    let (_, _, found) = api::find(&library, &hay, "hit", 20);
    let ids: String = found.iter().map(|song| song.id.as_ref()).collect();
    assert_eq!(ids, "ace");
}

#[tokio::test]
async fn a_folder_name_has_no_paragraph_marks() -> Result<()> {
    let body = r#"{"subsonic-response":{"status":"ok","directory":{"name":"a\u2029\u05d0"}}}"#;
    let s = fixture(false, move |_| ok(body));
    assert_eq!(s.directory("d").await?.0, "a \u{5d0}");
    Ok(())
}

#[tokio::test]
async fn a_play_queue_with_a_number_as_the_current_id_keeps_the_current_song() -> Result<()> {
    let s = fixture(false, |_| {
        let entries = json!([{"id": "7"}, {"id": "8"}, {"id": "9"}]);
        let queue = json!({"current": 8, "position": 500, "entry": entries});
        ok(&json!({"subsonic-response": {"status": "ok", "playQueue": queue}}).to_string())
    });
    let (songs, index, position) = s.play_queue().await?;
    assert_eq!((songs.len(), index, position), (3, 1, 500));
    Ok(())
}

#[tokio::test]
async fn a_play_queue_without_its_current_song_starts_at_zero() -> Result<()> {
    for (by_index, name, key, current) in [
        (false, "playQueue", "current", json!("gone")),
        (true, "playQueueByIndex", "currentIndex", json!(2)),
    ] {
        let mut s = fixture(false, move |_| {
            let entries = json!([{"id": "7"}, {"id": "8"}]);
            let queue = json!({key: current, "position": 200_000, "entry": entries});
            ok(&json!({"subsonic-response": {"status": "ok", name: queue}}).to_string())
        });
        if by_index {
            s.server.ext = vec!["indexBasedQueue".into()];
        }
        let (songs, index, position) = s.play_queue().await?;
        assert_eq!((songs.len(), index, position), (2, 0, 0), "{name}");
    }
    Ok(())
}

#[tokio::test]
async fn a_login_works_with_a_server_of_api_version_1_15() {
    let url = serve(|path| {
        let url = reqwest::Url::parse(&format!("http://local{path}")).expect("request");
        let v = url.query_pairs().find(|p| p.0 == "v").expect("a version").1;
        let minor = v.split('.').nth(1).and_then(|m| m.parse::<u32>().ok());
        let error = json!({"code": 30, "message": "Server must upgrade."});
        let status = match minor > Some(15) {
            true => json!({"status": "failed", "error": error}),
            false => json!({"status": "ok"}),
        };
        ok(&json!({"subsonic-response": status}).to_string())
    });
    Session::login(&url, "u", "p").await.expect("a login");
}

#[tokio::test]
async fn a_list_shows_the_error_text_of_the_server() {
    let s = fixture(false, |_| {
        let error = json!({"code": 70, "message": "Playlist not found."});
        ok(&json!({"subsonic-response": {"status": "failed", "error": error}}).to_string())
    });
    let e = s.playlist("p").await.expect_err("an error");
    assert_eq!(
        e.to_string(),
        "The server reported error 70: Playlist not found."
    );
    let kind = e.downcast_ref::<std::io::Error>().map(std::io::Error::kind);
    assert_eq!(kind, Some(ErrorKind::InvalidInput));
}

#[tokio::test]
async fn a_failed_connection_shows_its_cause() {
    let free = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr());
    let address = format!("http://{}", free.expect("a free port"));
    let e = Session::login(&address, "u", "p").await.map(drop);
    let e = e.expect_err("an error");
    assert!(e.to_string().contains("refused"), "{e}");
}

#[tokio::test]
async fn an_address_without_a_scheme_tells_how_to_use_http() {
    let free = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr());
    let address = free.expect("a free port").to_string();
    let e = Session::login(&address, "u", "p").await.map(drop);
    let e = e.expect_err("an error");
    assert!(e.to_string().contains("http://"), "{e}");
}

#[tokio::test]
async fn a_navidrome_login_uses_the_native_credentials() {
    let url = serve(|path| match path.split('?').next().unwrap_or_default() {
        "/rest/ping" => {
            let pong = json!({"status": "ok", "type": "navidrome", "openSubsonic": true});
            ok(&json!({"subsonic-response": pong}).to_string())
        }
        "/rest/getOpenSubsonicExtensions" => {
            let ext = json!([{"name": "formPost"}, {"name": "songLyrics"}]);
            let body = json!({"status": "ok", "openSubsonicExtensions": ext});
            ok(&json!({"subsonic-response": body}).to_string())
        }
        "/auth/login" => {
            ok(r#"{"subsonicSalt": "salt", "subsonicToken": "token", "token": "jwt"}"#)
        }
        _ => ok("{}"),
    });
    let s = Session::login(&url, " u ", "p").await.expect("a login");
    let server = &s.server;
    assert_eq!(
        (server.url.as_str(), server.user.as_str()),
        (url.as_str(), "u")
    );
    let credentials = [&server.salt, &server.token, &server.jwt];
    assert_eq!(credentials, ["salt", "token", "jwt"]);
    assert!(server.native && s.jwt() == "jwt");
    assert_eq!(server.ext, ["formPost", "songLyrics"]);
}

#[tokio::test]
async fn a_refused_navidrome_login_shows_the_server_message() {
    let url = serve(|path| match path {
        "/auth/login" => {
            let body = r#"{"message": "Wrong password."}"#;
            ok(body).replacen("200 OK", "401 Unauthorized", 1)
        }
        _ => ok(r#"{"subsonic-response": {"status": "ok", "type": "navidrome"}}"#),
    });
    let e = Session::login(&url, "u", "p").await.map(drop);
    assert_eq!(e.expect_err("an error").to_string(), "Wrong password.");
}

#[tokio::test]
async fn a_navidrome_login_that_fails_for_a_time_shows_the_error() {
    for (status, native) in [("502 Bad Gateway", None), ("429 Too Many", None)]
        .into_iter()
        .chain([
            ("404 Not Found", Some(false)),
            ("403 Forbidden", Some(false)),
        ])
    {
        let url = serve(move |path| match path {
            "/auth/login" => ok("{}").replacen("200 OK", status, 1),
            _ => ok(r#"{"subsonic-response": {"status": "ok", "type": "navidrome"}}"#),
        });
        let login = Session::login(&url, "u", "p").await;
        let code = &status[..3];
        match native {
            Some(native) => assert_eq!(login.expect("a login").server.native, native),
            None => assert_eq!(
                login.map(drop).expect_err("an error").to_string(),
                format!("The server returned HTTP {code}.")
            ),
        }
    }
}

#[test]
fn a_new_login_without_the_native_api_uses_only_subsonic() {
    let mut session = Session::new(Server {
        native: true,
        jwt: "old".into(),
        ..Default::default()
    });
    session.renew(Server::default());
    assert!(!session.server.native && session.jwt().is_empty());
}

#[tokio::test]
async fn newer_rows_read_a_fraction_of_a_second() -> Result<()> {
    let since = "2026-12-20T10:00:00.5Z";
    for (at, newer) in [
        ("2026-12-20T10:00:00Z", false),
        ("2026-12-20T10:00:00.75Z", true),
        ("2026-12-20T10:00:01Z", true),
    ] {
        let s = fixture(true, move |_| {
            counted(&json!([{"playDate": at}]).to_string(), 1)
        });
        let (mark, rows) = s.newer("play_date", "playDate", since, true).await?;
        assert_eq!(
            (rows.len(), mark.as_str()),
            (usize::from(newer), [since, at][usize::from(newer)]),
            "{at}"
        );
    }
    Ok(())
}
