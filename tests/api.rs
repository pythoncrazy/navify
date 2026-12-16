use anyhow::{Context, Error, Result};
use navify::api::{self, Album, Server, Session, Song};
use serde_json::json;
use std::sync::Arc;

async fn session(prefix: &str, keys: [&str; 3]) -> Session {
    let dir = std::env::temp_dir().join(format!("navify-api-test-{}", std::process::id()));
    unsafe { std::env::set_var("XDG_CACHE_HOME", dir) };
    let file = std::fs::read_to_string(".env").unwrap_or_default();
    let [h, u, p] = keys.map(|k| {
        let k = format!("{prefix}{k}");
        let line = || file.lines().find_map(|l| l.strip_prefix(&format!("{k}=")));
        let v = std::env::var(&k)
            .ok()
            .or_else(|| line().map(|v| v.trim().trim_matches('"').into()));
        v.unwrap_or_else(|| panic!("{k} is not set"))
    });
    Session::login(&h, &u, &p).await.expect("login")
}

fn serve(mut reply: impl FnMut(&str) -> String + Send + 'static) -> String {
    use std::io::{BufRead, BufReader, Write};
    let srv = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", srv.local_addr().expect("address"));
    std::thread::spawn(move || {
        for mut c in srv.incoming().map(|c| c.expect("connection")) {
            let mut lines = BufReader::new(&c).lines().map_while(Result::ok);
            let first = lines.next().unwrap_or_default();
            for l in lines.take_while(|l| !l.is_empty()) {
                assert!(!l.to_lowercase().starts_with("referer:"), "{l}");
            }
            let path = first.split(' ').nth(1).unwrap_or_default();
            let _ = c.write_all(reply(path).as_bytes());
        }
    });
    url
}

fn ok(b: &str) -> String {
    let n = b.len();
    format!("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {n}\r\n\r\n{b}")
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
    let (page, total) = s.albums("name", &[], 0, 2).await?;
    assert!(total >= 2 && page.len() == 2);
    assert!(page[0].name.to_lowercase() <= page[1].name.to_lowercase());
    assert_eq!(s.albums("name", &[], 1, 1).await?.0[0].id, page[1].id);
    for k in "recent newest frequent random artist album year rating".split(' ') {
        s.albums(k, &[], 0, 5).await.context(k)?;
        s.songs(k, 0, 5).await.context(k)?;
    }
    if s.server.native {
        let (a, b) = (
            s.albums("random", &[], 0, 6).await?.0,
            s.albums("random", &[], 6, 6).await?.0,
        );
        assert!(a.len() + b.len() == 12 && a.iter().all(|x| b.iter().all(|y| x.id != y.id)));
    }
    let genre = s.albums("newest", &[("genre", "No Genre")], 0, 5).await?;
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
        tokio::try_join!(s.artist(id), s.top_songs(id), s.artist_info(id))?;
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
    assert!(!all.0.is_empty() && all.1.len() >= page.len() && !all.2.is_empty());
    let found = api::find(&all, &api::hay(&all), &songs[0].title.to_uppercase(), 50).2;
    assert!(found.iter().any(|x| x.id == songs[0].id));
    s.similar_songs(&songs[0].id, 3).await?;
    let cover = s.cover(&album.id, 128).await?;
    assert!(image::load_from_memory(&cover).is_ok() && s.cover_file(&album.id, 128).exists());
    Ok(())
}

#[test]
fn song_and_album_parse_from_native_and_subsonic_json() -> Result<()> {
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
    for v in [native, subsonic] {
        let s: Song = api::parse(v)?;
        let names = (&*s.id, &*s.cover, &*s.album_id, &*s.artists[0].name);
        assert_eq!(names, ("n1", "al1", "al1", "Ar"));
        assert_eq!(&*s.artists[0].cover, "o:ar1");
        assert_eq!((s.track, s.disc, s.starred, s.user_rating), (3, 2, true, 4));
        assert_eq!((s.rg.track_gain, s.rg.album_peak), (Some(-7.5), Some(1.2)));
    }
    for (text, names, shown) in [
        ("A/B", ["A", "B"], "A, B"),
        ("AC/DC/B", ["AC/DC", "B"], "AC/DC, B"),
        ("A feat. B", ["A", "B"], "A feat. B"),
    ] {
        let artists = names.map(|n| json!({"id": n, "name": n}));
        let song = json!({"id": "s", "artist": text, "artists": artists});
        assert_eq!(&*api::parse::<Song>(song)?.artist, shown);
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
    let one = json!({"id": "s", "artist": "AC/DC", "artistId": "x"});
    assert_eq!(&*api::parse::<Song>(one)?.artist, "AC/DC");
    let other = json!({"id": "s", "albumId": "9", "coverArt": "9"});
    assert_eq!(&*api::parse::<Song>(other)?.cover, "9");
    let bare = json!({"id": "s", "albumId": "al1", "hasCoverArt": false, "imageHash": "h"});
    assert_eq!(&*api::parse::<Song>(bare)?.cover, "al1#h");
    let sub = api::parse::<serde_json::Value>(json!({"id": "s", "coverArt": "al-al1_h"}))?;
    assert_eq!(&*api::parse::<Song>(sub)?.cover, "al1#h");
    let disc = json!({"id": "s", "coverArt": "dc-al1:2"});
    assert_eq!(&*api::parse::<Song>(disc)?.cover, "al1");
    let fm = json!({"id": "r1", "name": "FM", "streamUrl": "http://x/s", "coverArt": ""});
    let fm = api::parse::<Song>(fm)?;
    assert_eq!((&*fm.title, &*fm.url, &*fm.cover), ("FM", "http://x/s", ""));
    assert!(api::parse::<Song>(json!({"title": 5})).is_err());
    assert!(api::parse::<Vec<Song>>(serde_json::Value::Null)?.is_empty());
    let native = json!({"id": "al1", "maxYear": 2015, "tags": {"recordlabel": ["L"], "releasetype": ["ep"]}});
    let subsonic = json!({
        "id": "al1", "year": 2015, "recordLabels": [{"name": "L"}], "releaseTypes": ["ep"],
        "releaseDate": {"year": 2015, "month": 3, "day": 9}
    });
    for v in [native, subsonic] {
        let a: Album = api::parse(v)?;
        assert_eq!(
            (a.year, a.labels, a.release_types),
            (2015, vec!["L".into()], vec!["ep".into()])
        );
    }
    for (d, day, text) in [
        (
            json!({"year": 2015, "month": 3, "day": 9}),
            "2015-03-09",
            "March 9, 2015",
        ),
        (json!({"year": 2015, "month": 3}), "2015-03", "March 2015"),
        (json!({"year": 2015}), "2015", ""),
        (json!({}), "", ""),
    ] {
        let a: Album = api::parse(json!({"id": "al1", "releaseDate": d}))?;
        assert_eq!(a.release_date.as_ref(), day);
        assert_eq!(navify::pages::date(&a.release_date, true), text);
    }
    assert_eq!(
        api::fold("  Sigur Rós — AC/DC  Beyoncé "),
        "sigur ros acdc beyonce"
    );
    for (name, text) in [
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
    Ok(())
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
        .albums("newest", &[], 0, 1)
        .await
        .expect_err("an old token fails");
    let kind = e.downcast_ref::<std::io::Error>().map(std::io::Error::kind);
    assert_eq!(kind, Some(std::io::ErrorKind::PermissionDenied));
    read_suite(&s).await?;
    let same = async |s: &Session| {
        let n = |v: (Vec<Album>, usize)| v.0.len();
        Ok::<_, Error>((
            s.artists(0, 500).await?.1,
            n(s.albums("recent", &[], 0, 500).await?),
            n(s.albums("newest", &[("genre", "Jazz")], 0, 500).await?),
        ))
    };
    let native = same(&s).await?;
    s.server.native = false;
    assert_eq!(native, same(&s).await?);
    read_suite(&s).await?;
    let songs = s.songs("name", 0, 4).await?.0;
    let ids: Vec<_> = songs.into_iter().map(|x| x.id).collect();
    let starred = async || Ok::<_, Error>(s.starred().await?.2.iter().any(|x| x.id == ids[0]));
    let album = s.albums("name", &[], 0, 1).await?.0.remove(0).id;
    let liked = async || Ok::<_, Error>(s.starred().await?.1.iter().any(|x| x.id == album));
    let kinds = [ids[..1].to_vec(), vec![album.clone()], vec![]];
    s.star(&kinds, true).await?;
    assert!(starred().await? && liked().await?);
    s.star(&kinds, false).await?;
    assert!(!starred().await? && !liked().await?);
    s.rate(&ids[0], 4).await?;
    s.scrobble(&ids[0], false).await?;
    s.scrobble(&ids[0], true).await?;
    s.server.native = true;
    for (sort, ok) in [("rating", 0), ("recent", 1), ("frequent", 1)] {
        let (got, total) = s.songs(sort, 0, 500).await?;
        let hit = |x: &Song| [x.user_rating > 0, x.play_count > 0][ok];
        assert!(
            !got.is_empty() && got.iter().all(hit) && total == got.len(),
            "{sort}"
        );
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
    let (albums, total) = s.albums("frequent", &[], 0, 5).await?;
    assert!(total > 0 && !albums.is_empty());
    let songs = s.album(&albums[0].id).await?.1;
    assert!(songs.iter().any(|x| x.rg.track_gain.is_some()));
    Ok(())
}

#[tokio::test]
async fn login_keeps_the_address_after_a_redirect() {
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = hits.clone();
    let new = serve(move |_| {
        count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        ok(r#"{"subsonic-response": {"status": "ok"}}"#)
    });
    let to = new.clone();
    let old = serve(move |path| moved(&format!("{to}{path}")));
    let s = Session::login(&old, "u", "p").await.expect("login");
    assert_eq!(s.server.url, new);
    assert_eq!(hits.load(std::sync::atomic::Ordering::Relaxed), 1);
    let to = new.clone();
    let bare = serve(move |_| moved(&format!("{to}/rest/ping")));
    let s = Session::login(&bare, "u", "p").await.expect("login");
    assert_eq!(s.server.url, new);
    assert_eq!(hits.load(std::sync::atomic::Ordering::Relaxed), 3);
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
        let rows = |off: usize, n: usize, cap: usize, end: usize| {
            (off..end)
                .take(cap.min(n))
                .map(|i| json!({"id": i.to_string(), "artist": "Artist", "artistId": "a"}))
                .collect::<Vec<_>>()
        };
        if path.contains("getArtists") {
            body["artists"] = json!({"index": [{"artist": [{"id": "a", "name": "Artist"}]}]});
        } else if path.contains("getAlbumList2") {
            let off = get("offset");
            let cap = if off < 1000 { 500 } else { 137 };
            body["albumList2"] = json!({"album": rows(off, get("size"), cap, 1801)});
        } else if path.contains("search3") {
            body["searchResult3"] =
                json!({"song": rows(get("songOffset"), get("songCount"), 67, 1403)});
        }
        ok(&json!({"subsonic-response": body}).to_string())
    };
    let s = fixture(false, serve_reply);
    let (ar, albums, songs) = s.everything().await?;
    assert_eq!(ar.len(), 1);
    assert!(Arc::ptr_eq(&ar[0].name, &songs[0].artist));
    assert!(Arc::ptr_eq(&albums[0].artists, &songs[0].artists));
    assert!(Arc::ptr_eq(&ar[0].cover, &songs[0].artists[0].cover));
    assert!(Arc::ptr_eq(&albums[0].artists, &songs[1402].artists));
    assert_eq!((albums.len(), songs.len()), (1801, 1403));
    assert!(in_order(albums.iter().map(|a| &a.id), 0));
    assert!(in_order(songs.iter().map(|s| &s.id), 0));
    for (off, n, total) in [(0, 100, 101), (1300, 100, 1401), (1400, 3, 1403)] {
        let (v, t) = s.songs("name", off, 100).await?;
        assert_eq!((v.len(), t), (n, total));
        assert!(in_order(v.iter().map(|s| &s.id), off));
    }
    Ok(())
}

#[tokio::test]
async fn play_all_follows_server_page_limits() -> Result<()> {
    let s = fixture(true, |path| {
        let songs: Vec<_> = (param(path, "_start")..5003)
            .take(1700)
            .map(|i| json!({"id": i.to_string()}))
            .collect();
        ok(&json!(songs).to_string()).replacen(
            "Connection:",
            "X-Total-Count: 5003\r\nConnection:",
            1,
        )
    });
    let songs = s.all_songs("name").await?;
    assert_eq!(songs.len(), 5003);
    assert!(in_order(songs.iter().map(|s| &s.id), 0));
    let s = fixture(false, |_| {
        ok(r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"a"}]}}}"#)
    });
    assert!(s.all_songs("name").await.is_err());
    assert!(s.everything().await.is_err());
    let s = fixture(true, |_| {
        ok("[]").replacen("Connection:", "X-Total-Count: 12\r\nConnection:", 1)
    });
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
    let t = (
        vec![],
        vec![],
        vec![
            song("a", "x", 100),
            song("b", "hot cafe", 9),
            song("c", "cafe two", 1),
            song("d", "Caf\u{e9}", 1),
            song("e", "Cafe", 1),
            song("f", "cafe", 2),
        ],
    );
    let h = api::hay(&t);
    let ids = |q, n| {
        api::find(&t, &h, q, n)
            .2
            .into_iter()
            .map(|s| s.id.as_ref().to_owned())
            .collect::<String>()
    };
    assert_eq!(ids("CAFE", 8), "fdecba");
    assert_eq!(ids("cafe", 2), "fd");
    assert_eq!(ids("cafe x", 20), "a");
    assert!(ids("?!", 3).is_empty() && ids("cafe", 0).is_empty());
}
