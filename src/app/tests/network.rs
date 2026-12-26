use std::sync::atomic::AtomicUsize;

use flate2::{Compression, write::GzEncoder};

use super::*;

struct Spy {
    requests: Arc<Mutex<Vec<String>>>,
    bytes: Arc<AtomicUsize>,
    raw_bytes: Arc<AtomicUsize>,
    waves: Arc<AtomicUsize>,
    url: String,
}

impl Spy {
    fn new(
        rtt_ms: u64,
        reply: impl Fn(&str) -> (&'static str, Vec<(&'static str, String)>, Vec<u8>)
        + Send
        + Clone
        + 'static,
    ) -> Self {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let bytes = Arc::new(AtomicUsize::new(0));
        let raw_bytes = Arc::new(AtomicUsize::new(0));
        let waves = Arc::new(AtomicUsize::new(0));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let (req_log, byte_cnt, raw_cnt, wave_cnt, active) = (
            requests.clone(),
            bytes.clone(),
            raw_bytes.clone(),
            waves.clone(),
            in_flight.clone(),
        );
        let server = TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("http://{}", server.local_addr().expect("address"));
        std::thread::spawn(move || {
            for client in server.incoming() {
                let Ok(mut client) = client else { break };
                let (reply, req_log, byte_cnt, raw_cnt, wave_cnt, active) = (
                    reply.clone(),
                    req_log.clone(),
                    byte_cnt.clone(),
                    raw_cnt.clone(),
                    wave_cnt.clone(),
                    active.clone(),
                );
                std::thread::spawn(move || {
                    let mut head = [0; 4096];
                    let Ok(n) = client.read(&mut head) else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&head[..n]).into_owned();
                    let line = req.lines().next().unwrap_or_default().to_string();
                    if active.fetch_add(1, Relaxed) == 0 {
                        wave_cnt.fetch_add(1, Relaxed);
                    }
                    req_log.lock().expect("log").push(line);
                    if rtt_ms > 0 {
                        std::thread::sleep(Duration::from_millis(rtt_ms));
                    }
                    let (status, headers, body) = reply(&req);
                    raw_cnt.fetch_add(body.len(), Relaxed);
                    let accept_gz = req.lines().any(|l| {
                        l.to_ascii_lowercase().starts_with("accept-encoding:") && l.contains("gzip")
                    });
                    let (body, gz) = if accept_gz && body.len() > 256 {
                        let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
                        enc.write_all(&body).expect("gzip");
                        (enc.finish().expect("gzip"), true)
                    } else {
                        (body, false)
                    };
                    byte_cnt.fetch_add(body.len(), Relaxed);
                    let mut out = format!(
                        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n",
                        body.len()
                    );
                    if gz {
                        out.push_str("Content-Encoding: gzip\r\n");
                    }
                    for (k, v) in headers {
                        out.push_str(&format!("{k}: {v}\r\n"));
                    }
                    out.push_str("\r\n");
                    let _ = client.write_all(out.as_bytes());
                    let _ = client.write_all(&body);
                    active.fetch_sub(1, Relaxed);
                });
            }
        });
        Self {
            requests,
            bytes,
            raw_bytes,
            waves,
            url,
        }
    }

    fn count(&self) -> usize {
        self.requests.lock().expect("log").len()
    }

    fn count_matching(&self, needle: &str) -> usize {
        self.requests
            .lock()
            .expect("log")
            .iter()
            .filter(|r| r.contains(needle))
            .count()
    }

    fn waves(&self) -> usize {
        self.waves.load(Relaxed)
    }

    fn bytes(&self) -> usize {
        self.bytes.load(Relaxed)
    }

    fn raw_bytes(&self) -> usize {
        self.raw_bytes.load(Relaxed)
    }
}

fn query_num(req: &str, key: &str) -> usize {
    req.split(&format!("{key}="))
        .nth(1)
        .and_then(|s| s.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

fn json_reply(body: Value) -> (&'static str, Vec<(&'static str, String)>, Vec<u8>) {
    (
        "200 OK",
        vec![("Content-Type", "application/json".into())],
        body.to_string().into_bytes(),
    )
}

#[tokio::test]
async fn cold_index_requests_gzip_and_handles_capped_pages() {
    let spy = Spy::new(15, |req| {
        if req.contains("getArtists") {
            let artists: Vec<_> = (0..50)
                .map(|i| json!({"id": format!("ar{i}"), "name": format!("Artist {i}")}))
                .collect();
            return json_reply(
                json!({"subsonic-response": {"status": "ok", "artists": {"index": [{"artist": artists}]}}}),
            );
        }
        if req.contains("getAlbumList2") {
            let (off, size) = (query_num(req, "offset"), query_num(req, "size").min(500));
            let rows: Vec<_> = (off..(off + size).min(900))
                .map(|i| json!({"id": format!("al{i}"), "name": format!("Album {i}")}))
                .collect();
            return json_reply(
                json!({"subsonic-response": {"status": "ok", "albumList2": {"album": rows}}}),
            );
        }
        let (off, size) = (
            query_num(req, "songOffset"),
            query_num(req, "songCount").min(5000),
        );
        let rows: Vec<_> = (off..(off + size).min(4950))
            .map(|i| {
                json!({"id": format!("s{i}"), "title": format!("Song {i}"), "album": "Album", "artist": "Artist"})
            })
            .collect();
        json_reply(json!({"subsonic-response": {"status": "ok", "searchResult3": {"song": rows}}}))
    });
    let s = Session::new(Server {
        id: "idx-gz".into(),
        url: spy.url.clone(),
        native: true,
        ..Default::default()
    });
    let (ar, al, so) = s.everything().await.expect("everything");
    assert_eq!((ar.len(), al.len(), so.len()), (50, 900, 4950));
    assert!(
        spy.bytes() * 4 < spy.raw_bytes(),
        "wire={} raw={}",
        spy.bytes(),
        spy.raw_bytes()
    );
}

#[tokio::test]
async fn incremental_index_sync_grows_its_page_step() {
    let spy = Spy::new(10, |req| {
        let start = query_num(req, "_start");
        let end = query_num(req, "_end").min(200);
        let rows: Vec<_> = (start..end)
            .map(|i| {
                json!({
                    "id": format!("s{i}"),
                    "playCount": 3,
                    "playDate": format!("2026-12-{:04}", 1000 - i)
                })
            })
            .collect();
        (
            "200 OK",
            vec![
                ("Content-Type", "application/json".into()),
                ("X-Total-Count", "200".into()),
            ],
            json!(rows).to_string().into_bytes(),
        )
    });
    let s = Session::new(Server {
        id: "newer-step".into(),
        url: spy.url.clone(),
        native: true,
        ..Default::default()
    });
    let (mark, rows) = s
        .newer("play_date", "playDate", "2026-01-01", false)
        .await
        .expect("newer");
    assert_eq!((mark.as_str(), rows.len()), ("2026-12-1000", 200));
    assert_eq!((spy.count(), spy.waves()), (5, 5));

    let same = s
        .newer("play_date", "playDate", "2026-12-1000", false)
        .await
        .expect("same");
    assert!(same.1.is_empty());
    assert_eq!(spy.count(), 6);
}

#[tokio::test]
async fn native_all_songs_loads_pages_in_parallel() {
    let spy = Spy::new(20, |req| {
        let start = query_num(req, "_start");
        let end = query_num(req, "_end").min(start + 5000).min(15000);
        let rows: Vec<_> = (start..end)
            .map(|i| json!({"id": format!("s{i}"), "title": format!("Song {i}"), "playCount": 1}))
            .collect();
        (
            "200 OK",
            vec![
                ("Content-Type", "application/json".into()),
                ("X-Total-Count", "15000".into()),
            ],
            json!(rows).to_string().into_bytes(),
        )
    });
    let s = Session::new(Server {
        id: "native-all".into(),
        url: spy.url.clone(),
        native: true,
        ..Default::default()
    });
    let all = s.all_songs("frequent").await.expect("all_songs");
    assert_eq!(all.len(), 15000);
    assert_eq!((spy.count(), spy.waves()), (3, 2));

    let capped = Spy::new(15, |req| {
        let start = query_num(req, "_start");
        let end = query_num(req, "_end").min(start + 200).min(2000);
        let rows: Vec<_> = (start..end)
            .map(|i| json!({"id": format!("s{i}"), "title": format!("Song {i}"), "playCount": 1}))
            .collect();
        (
            "200 OK",
            vec![
                ("Content-Type", "application/json".into()),
                ("X-Total-Count", "2000".into()),
            ],
            json!(rows).to_string().into_bytes(),
        )
    });
    let s = Session::new(Server {
        id: "native-cap".into(),
        url: capped.url.clone(),
        native: true,
        ..Default::default()
    });
    let all = s.all_songs("name").await.expect("capped all_songs");
    assert_eq!(all.len(), 2000);
    assert_eq!((capped.count(), capped.waves()), (10, 4));
}

#[tokio::test]
async fn subsonic_artist_page_and_play_avoid_a_second_artist_request() {
    let handler = |req: &str| {
        if req.contains("getArtistInfo2") {
            json_reply(
                json!({"subsonic-response": {"status": "ok", "artistInfo2": {"biography": "Bio"}}}),
            )
        } else if req.contains("getArtist") {
            json_reply(
                json!({"subsonic-response": {"status": "ok", "artist": {"id": "ar1", "name": "Miles", "album": []}}}),
            )
        } else if req.contains("getTopSongs") {
            json_reply(
                json!({"subsonic-response": {"status": "ok", "topSongs": {"song": [{"id": "s1", "title": "So What"}]}}}),
            )
        } else {
            json_reply(json!({"subsonic-response": {"status": "ok"}}))
        }
    };

    let from_album = Spy::new(20, handler);
    let mut a = server_app(from_album.url.clone(), false);
    a.cfg.settings.banners = false;
    put(&mut a, "lib", Lib::default());
    let al: Album =
        item(json!({"id": "al1", "name": "Kind of Blue", "artistId": "ar1", "artist": "Miles"}));
    put(&mut a, "album:al1", (al, vec![song("s1")]));
    let nav = a.nav("artist:ar1".into());
    drain_all(&mut a, nav, |a| {
        a.data::<ArtistPage>("artist:ar1").is_some()
            && a.data::<Vec<Song>>("top:ar1").is_some()
            && a.data::<Info>("info:ar1").is_some()
    })
    .await;
    assert_eq!(from_album.count(), 3);
    assert_eq!(from_album.count_matching("getArtist?"), 1);
    assert_eq!(from_album.waves(), 1);

    let cold = Spy::new(20, handler);
    let mut b = server_app(cold.url.clone(), false);
    b.cfg.settings.banners = false;
    put(&mut b, "lib", Lib::default());
    let nav = b.nav("artist:ar1".into());
    drain_all(&mut b, nav, |a| {
        a.data::<ArtistPage>("artist:ar1").is_some()
            && a.data::<Vec<Song>>("top:ar1").is_some()
            && a.data::<Info>("info:ar1").is_some()
    })
    .await;
    assert_eq!(cold.count(), 3);
    assert_eq!(cold.count_matching("getArtist?"), 1);

    let play = Spy::new(20, handler);
    let mut c = server_app(play.url.clone(), false);
    let al: Album =
        item(json!({"id": "al1", "name": "Kind of Blue", "artistId": "ar1", "artist": "Miles"}));
    put(&mut c, "album:al1", (al, vec![song("s1")]));
    let loaded = c.load_songs("artist:ar1".into(), true, false, "fail", |a, songs, _| {
        a.queue = songs.into();
        None
    });
    drain_all(&mut c, loaded, |a| !a.queue.is_empty()).await;
    assert_eq!(play.count(), 1);
    assert_eq!(play.count_matching("getTopSongs"), 1);
    assert_eq!(play.count_matching("getArtist?"), 0);
}

#[tokio::test]
async fn native_relogin_uses_one_request_and_ignores_stale_jwt_headers() {
    let spy = Spy::new(10, |req| {
        if req.contains("/auth/login") {
            return json_reply(json!({
                "token": "fresh-jwt",
                "subsonicSalt": "salt2",
                "subsonicToken": "tok2"
            }));
        }
        (
            "200 OK",
            vec![
                ("Content-Type", "application/json".into()),
                ("X-Total-Count", "0".into()),
                ("x-nd-authorization", "stale-refresh".into()),
            ],
            b"[]".to_vec(),
        )
    });
    let s = Session::new(Server {
        id: "relogin".into(),
        url: spy.url.clone(),
        user: "me".into(),
        jwt: "old-jwt".into(),
        native: true,
        ..Default::default()
    });
    let renewed = s
        .native_login("pw")
        .await
        .expect("relogin")
        .expect("native server");
    assert_eq!(renewed.jwt, "fresh-jwt");
    assert_eq!(spy.count(), 1);
    assert_eq!(spy.count_matching("/auth/login"), 1);

    let slow = Spy::new(80, |_| {
        (
            "200 OK",
            vec![
                ("Content-Type", "application/json".into()),
                ("X-Total-Count", "0".into()),
                ("x-nd-authorization", "stale-refresh".into()),
            ],
            b"[]".to_vec(),
        )
    });
    let mut s = Session::new(Server {
        id: "jwt-race".into(),
        url: slow.url.clone(),
        jwt: "old-jwt".into(),
        native: true,
        ..Default::default()
    });
    let inflight = s.clone();
    let req = tokio::spawn(async move { inflight.playlists().await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    s.renew(Server {
        jwt: "newer-jwt".into(),
        ..s.server.clone()
    });
    req.await.expect("join").expect("playlists");
    assert_eq!(s.jwt(), "newer-jwt");
}

#[tokio::test]
async fn rapid_scroll_cancels_off_screen_and_superseded_cover_downloads() {
    let _disk = DISK.lock().await;
    let img = ::image::RgbImage::from_pixel(32, 32, ::image::Rgb([8, 120, 176]));
    let mut png = std::io::Cursor::new(Vec::new());
    img.write_to(&mut png, ImageFormat::Png).expect("png");
    let png = png.into_inner();
    let spy = Spy::new(30, move |_| {
        (
            "200 OK",
            vec![("Content-Type", "image/png".into())],
            png.clone(),
        )
    });
    let mut a = server_app(spy.url.clone(), false);
    server_mut(&mut a).id = "scroll-cancel".into();
    let _ = std::fs::remove_dir_all(crate::api::cache_dir("covers").join("scroll-cancel"));

    for i in 0..20 {
        a.covers.frame.borrow_mut().push((format!("c{i}"), 128));
    }
    let first = a.show_covers();
    a.covers.frame.borrow_mut().push(("c20".into(), 128));
    let second = a.show_covers();
    drain_all(&mut a, batch![first, second], |a| a.covers.want.is_empty()).await;
    assert_eq!(spy.count(), 1);
    assert_eq!(spy.count_matching("id=c20"), 1);

    a.covers.frame.borrow_mut().push(("pl#v1".into(), 128));
    let old = a.show_covers();
    a.covers.frame.borrow_mut().push(("pl#v2".into(), 128));
    let new = a.show_covers();
    drain_all(&mut a, batch![old, new], |a| a.covers.want.is_empty()).await;
    assert_eq!(spy.count(), 2);
}

#[tokio::test]
async fn unchanged_config_and_snapshots_skip_disk_writes() {
    let _disk = DISK.lock().await;
    let mut cfg = Config::default();
    cfg.save().expect("first save");
    let cfg_path = config::dir("config").join("navify/config.json");
    let old_time = std::time::SystemTime::now() - Duration::from_secs(120);
    std::fs::File::options()
        .write(true)
        .open(&cfg_path)
        .expect("open")
        .set_modified(old_time)
        .expect("mtime");
    cfg.save().expect("same save");
    let after_same = std::fs::metadata(&cfg_path)
        .expect("meta")
        .modified()
        .expect("mtime");
    assert_eq!(after_same, old_time);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let public = std::fs::Permissions::from_mode(0o644);
        std::fs::set_permissions(&cfg_path, public).expect("change the mode");
        cfg.save().expect("save the same settings");
        let mode = cfg_path
            .metadata()
            .expect("config file")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    cfg.settings.compact = true;
    cfg.save().expect("changed save");
    let after_change = std::fs::metadata(&cfg_path)
        .expect("meta")
        .modified()
        .expect("mtime");
    assert!(after_change > old_time);

    let mut a = test_app();
    put(&mut a, "home", [albums(0..2), vec![], vec![], vec![]]);
    put(&mut a, "lib", Lib::default());
    let data_path = crate::api::cache_dir("data");
    let cache = a.pages.cache.clone();
    let save1 = a.save_snapshot("data", move || saved_pages(cache));
    drain(&mut a, save1, |_| false).await;
    std::fs::File::options()
        .write(true)
        .open(&data_path)
        .expect("open")
        .set_modified(old_time)
        .expect("mtime");
    let cache = a.pages.cache.clone();
    let save2 = a.save_snapshot("data", move || saved_pages(cache));
    drain(&mut a, save2, |_| false).await;
    let after_snap = std::fs::metadata(&data_path)
        .expect("meta")
        .modified()
        .expect("mtime");
    assert_eq!(after_snap, old_time);
}
