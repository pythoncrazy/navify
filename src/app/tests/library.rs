use super::*;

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

#[test]
fn an_unrelated_reply_keeps_the_album_preview() {
    let mut a = test_app();
    loaded(&mut a, "albums", (albums(0..2), 2usize));
    let _ = a.update(Message::Nav("album:1".into()));
    loaded(&mut a, "album:0", (albums(0..1).remove(0), songs("a")));
    let preview = a.data::<AlbumPage>("album:1").expect("the preview");
    assert_eq!(&*preview.0.id, "1");
    assert!(preview.1.is_empty());
    loaded(&mut a, "album:1", (albums(1..2).remove(0), songs("b")));
    assert!(a.pages.seed.is_none());
    assert_eq!(rows(&a, "album:1"), "b");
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
    assert_eq!(queue(send(&mut a, [play_at("songs", 1)])), "bca");
    assert_eq!(playing(&a), "c");
    assert!(std::ptr::eq(&a.queue[1], indexed_song(&a, 2)));
    let saved = a.queue.clone();
    let add = queue_message(songs("de"), true);
    assert_eq!(queue(send(&mut a, [add, remove_from_queue(2)])), "bcea");
    assert_eq!(ids(saved.iter()), "bca");
    a.queue_drag = Some((3, 2));
    let _ = a.drop_queue_row();
    assert_eq!(&*a.queue[2].id, "a");
    assert_eq!(playing(send(&mut a, [remove_from_queue(0)])), "c");
    a.cfg.settings.queue_skip = "A".into();
    assert_eq!(queue(send(&mut a, [play_at("songs", 2)])), "a");
    a.cfg.settings.queue_skip.clear();
    let _ = a.update(play_page("songs", 0));
    assert_eq!(a.queue.len(), 3);
}

#[tokio::test]
async fn library_loads_keep_the_playlists_that_did_not_change() {
    let mut a = index_app();
    assert_eq!(rows(send(&mut a, [Message::Nav(MIX.into())]), MIX), "bab");
    let old = a.pages.cache[MIX].page.clone();
    a.selection.at = Some((MIX.into(), 2));
    a.selection.rows.insert(2);
    let same = a.data::<Lib>("lib").expect("library").clone();
    loaded(&mut a, "lib", same.clone());
    assert!(Arc::ptr_eq(&old, &a.pages.cache[MIX].page));
    assert!(a.selection.rows.contains(&2));
    loaded(&mut a, "lib", lib(vec![playlist("p", "v2")], vec![]));
    assert!(a.pages.cache[MIX].stale && a.pages.is_loading("playlist:p"));
    assert!(a.selection.rows.contains(&2));
    a.pages.pending.remove("playlist:p#0");
    a.pages.asked.remove(MIX);
    loaded(&mut a, "lib", same);
    let dest = playlist("dest", "");
    a.edit::<Lib>("lib", |l| l.playlists.push(dest.clone()));
    let copy = || task(|a| a.add_page((MIX.into(), "dest".into())));
    let _ = a.update(copy());
    let p = a.playlist("dest").expect("destination");
    assert_eq!((p.song_count, p.duration), (3, 180.0));
    let key = "playlist:dest";
    assert!(!a.pages.cache.contains_key(key) && !a.edits.playlists[key].reload);
    put(&mut a, key, (dest, Vec::<Song>::new()));
    assert_eq!(rows(send(&mut a, [copy()]), key), "bab");
    let old = a.pages.cache[MIX].page.clone();
    drop(a.refresh_pages(true));
    assert!(!Arc::ptr_eq(&old, &a.pages.cache[MIX].page));
}

#[tokio::test]
async fn the_index_answers_searches_and_keeps_likes() {
    let mut a = index_app();
    let open = Message::Nav("songs".into());
    send(&mut a, [open, play_at("songs", 1)]);
    let _ = a.type_search("Z".into(), 1, false);
    let found = crate::pages::add_songs(&a).next().expect("local match");
    assert_eq!(&*found.id, "a");
    assert!(!a.pages.is_loading("search:Z"));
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
    a.edits.stars[SONG].insert(id.clone(), false);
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
        let rates = [3, 5].map(|n| a.update(crate::app::with(App::set_rating, (id.into(), n))));
        let all = Task::batch(toggles.into_iter().chain(rates));
        drain(&mut a, all, |_| false).await;
        assert_eq!(a.star_state(SONG, id).unwrap_or(!on), !on);
        assert!(a.edits.ratings.is_empty() && a.edits.items.is_empty());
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
        subsonic(json!({"status": status, "error": {"code": 0}}))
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

#[tokio::test]
async fn a_library_load_keeps_unchanged_playlists_without_an_index() {
    let mut a = test_app();
    let load = |a: &mut App, changed| loaded(a, "lib", lib(vec![playlist("p", changed)], vec![]));
    for (changed, again) in [("v1", false), ("", true)] {
        put(&mut a, MIX, (playlist("p", changed), songs("a")));
        let _ = a.update(Message::Nav(MIX.into()));
        load(&mut a, changed);
        assert!(a.pages.cache.contains_key(MIX), "{changed}");
        assert_eq!(a.pages.pending.remove("playlist:p#0"), again);
        load(&mut a, "v2");
        assert!(a.pages.cache[MIX].stale && a.pages.pending.remove("playlist:p#0"));
    }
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
    let _ = a.page_loaded("album:x".into(), 0, Err("down".into()));
    let page = a.data::<AlbumPage>("album:x");
    assert!(page.is_some_and(|p| p.1.len() == 1) && a.toast.is_some());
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
fn page_navigation_keeps_rows_and_artist_data() {
    let mut a = test_app();
    for rows in [0..100, 100..150] {
        loaded_at(&mut a, "albums", rows.start, (albums(rows), 150usize));
    }
    let (rows, _) = a.data::<Page<Album>>("albums").expect("merged page");
    assert!(rows.len() == 150 && &*rows[120].id == "120");
    let _ = a.update(Message::Nav("album:120".into()));
    assert!(a.pages.seed.as_ref().is_some_and(|(k, _)| k == "album:120"));
    let _ = a.update(Message::Nav("search:long".into()));
    assert!(a.pages.seed.is_none());
    assert_eq!(a.search.text, "long");
    let _ = a.update(task(|a| a.search(String::new())));
    assert_eq!(a.route, "search");
    let _ = a.update(Message::Back);
    assert!(a.search.text.is_empty());
    let artist = |mbid| item::<Artist>(json!({"id": "ar1", "mbzArtistId": mbid}));
    loaded(&mut a, "artists", (vec![artist("m1")], 1usize));
    let _ = a.update(Message::Nav("artist:ar1".into()));
    assert!(a.pages.is_loading("banner:mb:m1") && banner(&a) == Some(String::new()));
    loaded(&mut a, "artist:ar1", (artist(""), Vec::<Album>::new()));
    let known = a.find_artist("ar1").expect("the artist");
    assert_eq!(known.music_brainz_id, "m1");
    loaded(&mut a, "banner:mb:m1", String::new());
    assert!(banner(&a).is_none());
    send(
        &mut a,
        ["home", "artist:ar1"].map(|route| Message::Nav(route.into())),
    );
    assert!(!a.pages.is_loading("banner:mb:m1"));
}

#[test]
fn page_cache_evicts_old_entries_but_keeps_the_route_and_lib() {
    let mut a = test_app();
    loaded(&mut a, "songs:recent", (songs("a"), 1usize));
    loaded(&mut a, "lib", Lib::default());
    let _ = a.update(Message::Nav("album:a".into()));
    loaded(&mut a, "album:a", AlbumPage::default());
    for n in 0..100 {
        loaded(&mut a, &format!("album:{n:02}"), AlbumPage::default());
    }
    assert_eq!(a.pages.cache.len(), KEEP);
    for key in ["lib", "album:a", "songs:recent", "album:99"] {
        assert!(a.pages.cache.contains_key(key));
    }
    assert!(!a.pages.cache.contains_key("album:00"));
    for n in 0..20 {
        loaded(&mut a, &format!("search:{n:02}"), Trio::default());
    }
    let searches = a
        .pages
        .cache
        .keys()
        .filter(|k| k.starts_with("search:") || k.starts_with("words:"))
        .count();
    assert_eq!(searches, 8);
    assert!(a.pages.cache.contains_key("search:19"));
    assert!(!a.pages.cache.contains_key("search:00"));
}

#[test]
fn binary_index_round_trips_all_fields_and_shares_tables() {
    let artist = Artist {
        id: "ar1".into(),
        name: "Björk".into(),
        cover: "o:ar1#h1".into(),
        album_count: 2,
        song_count: 10,
        play_count: 42,
        starred: true,
        music_brainz_id: "mb-1".into(),
    };
    let shared_artists: Arc<[Artist]> = Arc::from([artist.clone()]);
    let album = Album {
        id: "al1".into(),
        name: "Homogenic".into(),
        artist: "Björk".into(),
        artist_id: "ar1".into(),
        year: 1997,
        song_count: 10,
        duration: 2612.5,
        play_count: 19,
        starred: true,
        cover: "al1#h2".into(),
        compilation: false,
        release_types: vec!["album".into()],
        release_date: "1997-09-22".into(),
        created: "2026-01-01".into(),
        genre: "Electronic".into(),
        genres: vec![crate::api::Genre {
            name: "Electronic".into(),
        }],
        labels: vec!["One Little Indian".into()],
        artists: shared_artists.clone(),
        album_artists: shared_artists.clone(),
    };
    let song1 = Song {
        id: "s1".into(),
        title: "Hunter".into(),
        track: 1,
        disc: 1,
        duration: 255.0,
        album: "Homogenic".into(),
        album_id: "al1".into(),
        artist: "Björk".into(),
        artist_id: "ar1".into(),
        genre: "Electronic".into(),
        year: 1997,
        sampling_rate: 44100,
        bit_rate: 320,
        suffix: "flac".into(),
        play_count: 9,
        user_rating: 5,
        starred: true,
        starred_at: "2026-02-01".into(),
        created: "2026-01-01".into(),
        cover: "al1#h2".into(),
        is_dir: false,
        explicit: true,
        artists: shared_artists.clone(),
        url: "".into(),
        rg: crate::api::Rg::new([Some(-6.5), Some(-5.2), Some(0.98), None]),
    };
    let song2 = Song {
        id: "s2".into(),
        title: "Jóga".into(),
        track: 2,
        rg: crate::api::Rg::default(),
        ..song1.clone()
    };
    let data: Trio = (vec![artist], vec![album], vec![song1, song2]);
    let raw = encode_index("srv1", 7, "scan\np\nr", &data);
    let (scan, back) = decode_index(&raw, "srv1", 7).expect("decoded index");
    assert_eq!(scan, "scan\np\nr");
    assert_eq!(back.0, data.0);
    assert_eq!(back.1.len(), 1);
    assert_eq!(back.1[0].name, data.1[0].name);
    assert_eq!(back.1[0].genres, data.1[0].genres);
    assert_eq!(back.1[0].labels, data.1[0].labels);
    assert_eq!(back.2.len(), 2);
    assert_eq!(back.2[0].rg, data.2[0].rg);
    assert_eq!(back.2[1].rg, data.2[1].rg);
    assert!(Arc::ptr_eq(&back.2[0].album, &back.2[1].album));
    assert!(Arc::ptr_eq(&back.2[0].created, &back.2[1].created));
    assert!(Arc::ptr_eq(&back.2[0].artists, &back.2[1].artists));
    assert!(decode_index(&raw, "other", 7).is_none());
    assert!(decode_index(&raw, "srv1", 6).is_none());
    assert!(decode_index(&[], "srv1", 7).is_none());
    for cut in 0..raw.len() {
        assert!(decode_index(&raw[..cut], "srv1", 7).is_none(), "cut={cut}");
    }
    let mut trailing = raw.clone();
    trailing.push(0);
    assert!(decode_index(&trailing, "srv1", 7).is_none());
    let bad_utf8 = [7, 4, b's', b'r', b'v', b'1', 0, 1, 1, 0xff, 0, 0, 0, 0];
    assert!(decode_index(&bad_utf8, "srv1", 7).is_none());
    let bad_str_idx = [
        7, 4, b's', b'r', b'v', b'1', 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    assert!(decode_index(&bad_str_idx, "srv1", 7).is_none());
    let bad_list_idx = [
        7, 4, b's', b'r', b'v', b'1', 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    assert!(decode_index(&bad_list_idx, "srv1", 7).is_none());
    let overlong = [0x87, 0x80, 0x80, 0x80, 0x80, 0x00];
    assert!(decode_index(&overlong, "srv1", 7).is_none());
    let mut huge = vec![7, 4, b's', b'r', b'v', b'1', 0];
    huge.extend([0xff, 0xff, 0xff, 0xff, 0x0f]);
    assert!(decode_index(&huge, "srv1", 7).is_none());

    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut s = data.2[0].clone();
        s.duration = bad;
        let bad_dur = encode_index("srv1", 7, "scan", &(vec![], vec![], vec![s]));
        assert!(decode_index(&bad_dur, "srv1", 7).is_none());
    }
    let one = encode_index(
        "srv1",
        7,
        "scan",
        &(vec![], vec![], vec![data.2[0].clone()]),
    );
    let tail = one.len();
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut bad_rg = one.clone();
        bad_rg[tail - 4..tail].copy_from_slice(&bad.to_le_bytes());
        assert!(decode_index(&bad_rg, "srv1", 7).is_none());
    }

    let mut oom = vec![7, 4, b's', b'r', b'v', b'1', 0, 0, 0, 0, 0];
    oom.extend([0xc0, 0x84, 0x3d]);
    oom.resize(oom.len() + 1_000_000, 0);
    assert!(decode_index(&oom, "srv1", 7).is_none());
}

#[test]
fn inflate_bytes_checks_nvx2_header_and_rejects_oversized_streams() {
    use std::io::Write;
    let payload = b"hello world".repeat(100);
    let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
    enc.write_all(&payload).expect("write");
    let compressed = enc.finish().expect("finish");

    let mut valid = Vec::from(*b"NVX2");
    valid.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    valid.extend_from_slice(&compressed);
    assert_eq!(
        inflate_bytes(&valid, b"NVX2").as_deref(),
        Some(payload.as_slice())
    );
    assert!(inflate_bytes(&valid, b"NVX1").is_none());
    assert!(inflate_bytes(&valid[..6], b"NVX2").is_none());

    let mut wrong_len = valid.clone();
    wrong_len[4..8].copy_from_slice(&((payload.len() + 1) as u32).to_le_bytes());
    assert!(inflate_bytes(&wrong_len, b"NVX2").is_none());

    let mut forged = Vec::from(*b"NVX2");
    forged.extend_from_slice(&u32::MAX.to_le_bytes());
    forged.extend_from_slice(&compressed);
    assert!(inflate_bytes(&forged, b"NVX2").is_none());

    let mut bomb = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
    let zeros = vec![0u8; 1 << 20];
    for _ in 0..257 {
        bomb.write_all(&zeros).expect("write bomb");
    }
    let bomb = bomb.finish().expect("finish bomb");
    assert!(inflate_bytes(&bomb, &[]).is_none());
}

#[test]
fn folders_track_meta_counts_subdirectories_without_rescanning() {
    let mut a = test_app();
    let mut rows = Vec::new();
    for i in 0..5 {
        rows.push(with(song(&format!("d{i}")), |s| s.is_dir = true));
    }
    for i in 0..3 {
        rows.push(with(song(&format!("s{i}")), |s| {
            s.duration = (i + 1) as f32 * 60.0
        }));
    }
    rows.push(with(song("d5"), |s| s.is_dir = true));
    rows.push(with(song("s3"), |s| s.duration = 400.0));
    put(&mut a, "folder:mix", (String::from("Mix"), rows));
    let songs = &a
        .data::<(String, Vec<Song>)>("folder:mix")
        .expect("folder")
        .1;
    let m1 = a.track_meta("folder:mix", songs).expect("meta");
    let m2 = a.track_meta("folder:mix", songs).expect("cached meta");
    assert!(Arc::ptr_eq(&m1, &m2));
    assert_eq!(m1.0, 400.0);
    assert_eq!(m1.3, vec![0, 1, 2, 3, 4, 8]);
    assert_eq!(5 + 1 - m1.3.partition_point(|&i| (i as usize) < 5), 1);
    assert_eq!(9 + 1 - m1.3.partition_point(|&i| (i as usize) < 9), 4);
    let sub = a
        .track_meta("folder:mix", &songs[..7])
        .expect("subslice meta");
    assert!(!Arc::ptr_eq(&m1, &sub));
    assert_eq!(sub.0, 120.0);
    a.route = "artist:ar1".into();
    put(
        &mut a,
        "top:ar1",
        vec![with(song("t1"), |s| s.duration = 999.0)],
    );
    let top = a.data::<Vec<Song>>("top:ar1").expect("top");
    assert!(a.track_meta("artist:ar1", top).is_none());
}

#[test]
fn batch_likes_keep_order_counts_and_shared_snapshots() {
    let mut a = test_app();
    loaded(&mut a, "songs", (songs("abc"), 3usize));
    loaded(&mut a, "lib", Lib::default());
    assert!(a.pages.cache.contains_key("songs"));
    let _ = a.update(Message::Nav("liked".into()));
    let old = a.pages.cache["lib"].page.clone();
    let likes = [(&["a", "b", "a", "c"][..], true), (&["b"], false)];
    send(&mut a, likes.map(|(ids, on)| star(SONG, ids, on)));
    let old = old.downcast_ref::<Lib>().expect("snapshot");
    assert!(old.songs.is_empty());
    assert_eq!(rows(&a, "liked"), "ca");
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

    let (the_band, bjork): (Arc<str>, Arc<str>) = ("The Band".into(), "Björk".into());
    let rows = [
        (the_band.clone(), true),
        (bjork.clone(), true),
        (the_band.clone(), false),
        (bjork.clone(), true),
        (the_band.clone(), true),
    ];
    let order = catalog::by_text(&rows, catalog::range(rows.len()), |(s, a)| (&**s, *a));
    assert_eq!(order, [0, 4, 1, 3, 2]);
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
    a.catalog = index_of("S\n1\n1", songs("abc"));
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
    server_mut(&mut a).native = false;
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
    a.catalog = index_of("S\n2\n2", songs("abc"));
    let t = a.check_index();
    drain(&mut a, t, |_| false).await;
    let asked = asked.lock().expect("the request log");
    assert_eq!(asked.len(), 2, "{asked:?}");
    let one_row = |line: &String| param(line, "_start") == 0 && param(line, "_end") == 1;
    assert!(asked.iter().all(one_row), "{asked:?}");
    assert_eq!(a.catalog.as_ref().map(|c| &*c.marks), Some("S\n2\n2"));
}

#[tokio::test]
async fn index_check_syncs_ratings_and_keeps_pending_rating_edits() {
    let url = serve(|head| {
        let reply = match head {
            _ if head.contains("getScanStatus") => scan_status("S"),
            _ if head.contains("rated_at") => {
                rows_in(head, &[json!({"id": "b", "rating": 4, "ratedAt": "2"})])
            }
            _ if head.contains("setRating") => json!({"subsonic-response": {"status": "ok"}}),
            _ => json!([]),
        };
        ("200 OK", reply.to_string())
    });
    let mut a = server_app(url.clone(), true);
    a.catalog = index_of("S\n1\n1", songs("abc"));
    a.edits.ratings.insert("b".into(), 5);
    a.edits.ratings.insert("c".into(), 0);
    let t = a.check_index();
    drain(&mut a, t, |a| {
        a.catalog.as_ref().map(|c| &*c.marks) == Some("S\n1\n2")
    })
    .await;
    assert!(!a.edits.ratings.contains_key("b"));
    assert_eq!(a.edits.ratings.get("c"), Some(&0));
    assert_eq!(a.rating_of(&song("b")), 4);
    assert_eq!(a.rating_of(&song("c")), 0);

    let mut b = server_app(url, true);
    b.catalog = index_of("S\n1\n1", songs("abc"));
    let check = b.check_index();
    let rate = b.set_rating(("b".into(), 5));
    drain(
        &mut b,
        Task::batch([check, rate].into_iter().flatten()),
        |a| a.catalog.as_ref().map(|c| &*c.marks) == Some("S\n1\n2") && a.edits.writes == 0,
    )
    .await;
    assert_eq!(b.edits.ratings.get("b"), Some(&5));
    assert_eq!(b.rating_of(&song("b")), 5);

    let full = serve(|head| {
        let reply = match head {
            _ if head.contains("getScanStatus") => scan_status("S2"),
            _ if head.contains("getArtists") => {
                json!({"subsonic-response": {"status": "ok", "artists": {"index": []}}})
            }
            _ if head.contains("getAlbumList2") => {
                json!({"subsonic-response": {"status": "ok", "albumList2": {"album": []}}})
            }
            _ if head.contains("search3") => {
                let list = either(
                    head.contains("songOffset=0"),
                    json!([{"id": "b", "userRating": 3}]),
                    json!([]),
                );
                json!({"subsonic-response": {"status": "ok", "searchResult3": {"song": list}}})
            }
            _ => json!([]),
        };
        ("200 OK", reply.to_string())
    });
    let mut c = server_app(full, true);
    c.catalog = index_of("S1\n1\n1", songs("ab"));
    c.edits.ratings.insert("b".into(), 5);
    let t = c.check_index();
    drain(&mut c, t, |a| {
        a.catalog
            .as_ref()
            .is_some_and(|c| c.marks.starts_with("S2"))
    })
    .await;
    assert!(c.edits.ratings.is_empty());
    assert_eq!(c.rating_of(&song("b")), 3);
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
async fn the_genres_from_the_server_are_in_name_order_as_from_the_index() {
    let url = serve(|_| {
        let genres = json!([{"value": "Pop"}, {"value": "rock"}, {"value": "Jazz"}]);
        subsonic(json!({"status": "ok", "genres": {"genre": genres}}))
    });
    let mut a = server_app(url, false);
    load(&mut a, "genres").await;
    let genres: &Vec<crate::api::Genre> = a.data("genres").expect("the genres");
    let names: Vec<_> = genres.iter().map(|g| g.name.as_str()).collect();
    assert_eq!(names, ["Jazz", "Pop", "rock"]);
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

#[test]
fn a_new_index_keeps_the_selection_on_the_same_songs() {
    let mut a = index_app();
    let _ = a.update(Message::Nav("songs".into()));
    assert_eq!(rows(&a, "songs"), "bca");
    let _ = a.update(act(|a| {
        a.selection.pick("songs".into(), 2, Modifiers::empty())
    }));
    let new = [("a", "Z"), ("b", "A"), ("c", "A"), ("d", "B")];
    let new = new.map(|(id, title)| with(song(id), |v| v.title = title.into()));
    let _ = a.set_catalog(catalog(vec![], new.into()).expect("an index"));
    assert_eq!(rows(&a, "songs"), "bcda");
    assert_eq!(a.selection.at, Some(("songs".into(), 3)));
}

#[test]
fn a_new_index_keeps_the_selection_in_a_sorted_playlist() {
    let mut a = index_app();
    let _ = a.update(Message::Nav(MIX.into()));
    let _ = a.update(act(|a| a.playlist_sort = 1));
    assert_eq!(rows(&a, MIX), "bba");
    a.selection.pick(MIX.into(), 2, Modifiers::empty());
    let _ = a.update(task(|a| {
        a.set_catalog(catalog(vec![], songs("abc")).expect("index"))
    }));
    assert_eq!(rows(&a, MIX), "abb");
    assert_eq!(a.selection.at, Some((MIX.into(), 0)));
}

#[tokio::test]
async fn home_loads_all_shelves_without_index_and_refreshes_from_index() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let url = serve(move |head| {
        let line = head.lines().next().unwrap_or_default().to_string();
        log.lock().expect("log").push(line.clone());
        let id = match line.as_str() {
            l if l.contains("_sort=play_date") => "rec",
            l if l.contains("_sort=play_count") => "freq",
            l if l.contains("_sort=recently_added") => "new",
            l if l.contains("_sort=random") => "rnd",
            _ => "other",
        };
        ("200 OK", json!([{"id": id}]).to_string())
    });
    let mut a = server_app(url.clone(), true);
    let home_task = a.request("home", 0);
    drain(&mut a, home_task, |_| false).await;
    assert_eq!(asked.lock().expect("log").len(), 4);
    let home = a.data::<Home>("home").expect("home");
    assert_eq!(
        [
            &*home[0][0].id,
            &*home[1][0].id,
            &*home[2][0].id,
            &*home[3][0].id
        ],
        ["rec", "new", "freq", "rnd"]
    );
    let _ = a.set_catalog(catalog(albums(10..15), vec![]).expect("index"));
    let home = a.data::<Home>("home").expect("home");
    assert_eq!(&*home[0][0].id, "rec");
    assert_eq!(home[1].len(), 5);
    assert_eq!(&*home[2][0].id, "freq");
    assert_eq!(home[3].len(), 5);

    asked.lock().expect("log").clear();
    let home_task = a.refetch("home");
    drain(&mut a, home_task, |_| false).await;
    let log = asked.lock().expect("log");
    assert_eq!(log.len(), 2, "{log:?}");
    assert!(log.iter().any(|l| l.contains("_sort=play_date")));
    assert!(log.iter().any(|l| l.contains("_sort=play_count")));
}

#[test]
fn parse_deduplicates_alias_pairs_across_models() {
    let album: Album = item(json!({
        "id": "al1",
        "name": "Rec",
        "artist": "Primary",
        "albumArtist": "Alias",
        "artistId": "",
        "albumArtistId": "ar1",
        "year": 2024,
        "maxYear": 2025,
        "compilation": false,
        "isCompilation": true,
        "created": "2026-01-01",
        "createdAt": "2026-02-02",
        "genres": [{"name": "Rock", "value": "AltRock"}]
    }));
    assert_eq!(
        (
            &*album.artist,
            &*album.artist_id,
            album.year,
            album.compilation,
            &*album.created
        ),
        ("Primary", "ar1", 2024, false, "2026-01-01")
    );
    assert_eq!(album.genres[0].name, "Rock");

    let pl: Playlist = item(json!({
        "id": "p1",
        "name": "Mix",
        "owner": "alice",
        "ownerName": "Alice",
        "changed": "",
        "updatedAt": "2026-03-03"
    }));
    assert_eq!(
        (pl.owner.as_str(), pl.changed.as_str()),
        ("alice", "2026-03-03")
    );

    let s: Song = item(json!({
        "trackGain": -5.0,
        "rgTrackGain": -2.0,
        "rgAlbumGain": -4.0
    }));
    assert_eq!(
        (s.rg.track_gain(), s.rg.album_gain()),
        (Some(-5.0), Some(-4.0))
    );
}

#[tokio::test]
async fn index_check_skips_full_download_and_retries_soon_while_scanning() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let url = serve(move |head| {
        let line = head.lines().next().unwrap_or_default().to_string();
        log.lock().expect("log").push(line);
        let status = json!({"scanning": true, "lastScan": "S"});
        subsonic(json!({"status": "ok", "scanStatus": status}))
    });
    let mut a = server_app(url, true);
    let t = a.check_index();
    let mut s = into_stream(t.expect("check task")).expect("stream");
    let retry = loop {
        if let Some(Action::Output(m)) = s.next().await {
            break a.handle(m);
        }
    };
    assert!(retry.is_some());
    assert!(a.catalog.is_none());
    let due = a.index_due.expect("index_due");
    assert!(due <= Instant::now() + catalog::SCAN_RETRY + Duration::from_secs(1));
    let log = asked.lock().expect("log");
    assert_eq!(log.len(), 1, "{log:?}");
    assert!(log[0].contains("getScanStatus"), "{log:?}");
}

#[test]
fn read_snapshot_accepts_tuple_format_only() {
    use std::io::Write;
    let write_snap = |name: &str, payload: &str| {
        let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(payload.as_bytes()).expect("write");
        let bytes = enc.finish().expect("finish");
        config::write(&crate::api::cache_dir(name), &bytes, false).expect("save");
    };
    write_snap("snap-tuple", r#"["srv1",{"home":[[],[],[],[]]}]"#);
    write_snap(
        "snap-legacy",
        r#"{"server":"srv1","v":1,"scan":"s","data":{"home":[[],[],[],[]]}}"#,
    );
    type RawMap = HashMap<String, Box<serde_json::value::RawValue>>;
    assert!(read_snapshot::<RawMap>("snap-tuple", "srv1").is_some());
    assert!(read_snapshot::<RawMap>("snap-tuple", "other").is_none());
    assert!(read_snapshot::<RawMap>("snap-legacy", "srv1").is_none());
    for name in ["snap-tuple", "snap-legacy"] {
        let _ = std::fs::remove_file(crate::api::cache_dir(name));
    }
}

#[test]
fn trim_cache_keeps_the_data_of_an_open_details_modal() {
    let mut a = test_app();
    put(&mut a, "song:s1", json!({"id": "s1", "title": "S1"}));
    put(
        &mut a,
        "artist:ar1",
        (Artist::default(), Vec::<Album>::new()),
    );
    put(&mut a, "info:ar1", Info::default());
    for i in 0..70 {
        put(
            &mut a,
            &format!("album:a{i}"),
            (Album::default(), Vec::<Song>::new()),
        );
    }
    a.modal = Some(("s1".into(), modal::SONG));
    let _ = a.update(Message::Noop);
    assert!(a.pages.cache.contains_key("song:s1"));

    put(
        &mut a,
        "artist:ar2",
        (Artist::default(), Vec::<Album>::new()),
    );
    put(&mut a, "info:ar2", Info::default());
    for i in 70..140 {
        put(
            &mut a,
            &format!("album:a{i}"),
            (Album::default(), Vec::<Song>::new()),
        );
    }
    a.modal = Some(("ar2".into(), modal::ARTIST));
    let _ = a.update(Message::Noop);
    assert!(a.pages.cache.contains_key("artist:ar2"));
    assert!(a.pages.cache.contains_key("info:ar2"));
}

#[test]
fn folders_and_nested_directories_persist_in_saved_pages_and_stay_in_cache() {
    let mut a = test_app();
    let root = vec![item::<Artist>(json!({"id": "d0", "name": "Rock"}))];
    let dir = (
        String::from("Rock"),
        vec![with(song("sub0"), |s| s.is_dir = true), song("t0")],
    );
    let radios = vec![with(song("r0"), |s| s.url = "http://radio".into())];
    loaded(&mut a, "folders", root.clone());
    loaded(&mut a, "folder:d0", dir.clone());
    loaded(&mut a, "radio", radios);
    for n in 0..80 {
        loaded(&mut a, &format!("album:{n:02}"), AlbumPage::default());
    }
    assert!(a.pages.cache.contains_key("folders"));
    let saved = saved_pages(a.pages.cache.clone());
    assert!(saved.contains_key("folders"));
    let dir_cache = HashMap::from([
        (
            "folders".into(),
            CachedPage::new(Arc::new(root) as AnyData, false),
        ),
        (
            "folder:d0".into(),
            CachedPage::new(Arc::new(dir) as AnyData, false),
        ),
    ]);
    let saved_dir = saved_pages(dir_cache);
    assert!(saved_dir.contains_key("folders") && saved_dir.contains_key("folder:d0"));
    a.catalog = catalog(vec![], vec![]);
    loaded(
        &mut a,
        "folder:d0",
        (String::from("Rock"), vec![song("t0")]),
    );
    drop(a.refresh_pages(true));
    assert!(a.pages.cache["folders"].stale && a.pages.cache["folder:d0"].stale);
}

#[test]
fn radio_page_renders_a_station_without_a_url() {
    let mut a = test_app();
    a.route = "radio".into();
    put(&mut a, "radio", vec![song("Silent FM")]);
    let mut sim = window_ui(&a);
    assert!(sim.find("Silent FM").is_ok());
}

#[tokio::test]
async fn streaming_folder_indexes_and_directories_match_normalized_models() {
    let artist_json = json!({
        "id": "d1",
        "name": "A\u{2029}Band",
        "coverArt": "ar-d1_h9",
        "albumCount": 3,
        "starred": "2026-01-01T00:00:00Z",
        "mbzArtistId": "mb-9",
        "ignoredField": {"nested": [1, 2, 3]}
    });
    let dir_json = json!({
        "id": "sub1",
        "title": "Disc 1",
        "isDir": true,
        "albumId": "al1",
        "coverArt": "al-sub1_h2"
    });
    let track_json = json!({
        "id": "s1",
        "title": "Song\u{85}One",
        "album": "Rec",
        "albumId": "al1",
        "artist": "J / K",
        "artistId": "j",
        "trackNumber": 2,
        "discNumber": 1,
        "duration": 185.5,
        "year": 2024,
        "genre": "Jazz",
        "sampleRate": 48000,
        "bitRate": 320,
        "suffix": "flac",
        "playCount": 7,
        "rating": 4,
        "starred": "2026-02-02",
        "createdAt": "2026-01-05",
        "coverArt": "mf-s1_h3",
        "explicitStatus": "explicit",
        "participants": {"artist": [{"id": "j", "name": "J"}, {"id": "k", "name": "K"}]},
        "replayGain": {"trackGain": -4.5, "trackPeak": 0.95}
    });
    let (a_j, d_j, t_j) = (artist_json.clone(), dir_json.clone(), track_json.clone());
    let url = serve(move |head| {
        if head.contains("getIndexes") {
            subsonic(
                json!({"status": "ok", "indexes": {"index": [{"name": "A", "artist": [a_j]}]}}),
            )
        } else {
            subsonic(
                json!({"status": "ok", "directory": {"id": "d1", "name": "A Band", "child": [d_j, t_j]}}),
            )
        }
    });
    let s = Session::new(crate::api::Server {
        id: "x".into(),
        url,
        native: true,
        ..Default::default()
    });
    let artists = s.indexes().await.expect("indexes");
    let expected_artist: Artist = item(artist_json);
    assert_eq!(artists, vec![expected_artist]);
    let (name, rows) = s.directory("d1").await.expect("directory");
    assert_eq!(name, "A Band");
    let want_dir: Song = item(dir_json);
    let want_track: Song = item(track_json);
    assert_eq!(rows.len(), 2);
    assert_eq!(
        (
            &*rows[0].id,
            &*rows[0].title,
            rows[0].is_dir,
            &*rows[0].cover
        ),
        (
            &*want_dir.id,
            &*want_dir.title,
            want_dir.is_dir,
            &*want_dir.cover
        )
    );
    assert_eq!(
        (
            &*rows[1].id,
            &*rows[1].title,
            &*rows[1].artist,
            &*rows[1].cover,
            rows[1].explicit,
            rows[1].starred,
            &*rows[1].starred_at,
            rows[1].rg,
            &*rows[1].artists,
        ),
        (
            &*want_track.id,
            &*want_track.title,
            &*want_track.artist,
            &*want_track.cover,
            want_track.explicit,
            want_track.starred,
            &*want_track.starred_at,
            want_track.rg,
            &*want_track.artists,
        )
    );
}

#[test]
fn ell_ascii_fast_path_preserves_short_text_and_truncates_long_text() {
    let before = crate::theme::shaped();
    let short = crate::theme::ell("Short ASCII folder title", 900.0, 16.0, Medium);
    assert_eq!(crate::theme::shaped(), before);
    let mut sim = ui([900.0, 40.0], short);
    assert!(sim.find("Short ASCII folder title").is_ok());
    let long = crate::theme::ell(
        "A very long folder name that must be truncated",
        80.0,
        16.0,
        Medium,
    );
    let mut sim = ui([80.0, 40.0], long);
    let (shown, _) = text_with(&mut sim, "A ");
    assert!(shown.ends_with('\u{2026}'), "{shown}");
}

#[tokio::test]
async fn failed_folder_warm_does_not_retry_while_hovered() {
    use iced::mouse::Cursor;
    use iced::window::Event::RedrawRequested;
    let _input = INPUT.lock().await;
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = hits.clone();
    let url = serve(move |head| {
        if head.contains("getMusicDirectory") {
            count.fetch_add(1, Relaxed);
        }
        ("500 Error", String::new())
    });
    let mut a = server_app(url, false);
    let _ = a.update(Message::Nav("folders".into()));
    put(
        &mut a,
        "folders",
        vec![item::<Artist>(json!({"id": "d1", "name": "Rock"}))],
    );
    let at = window_ui(&a)
        .find("Rock")
        .expect("folder row")
        .bounds()
        .center();
    let mut renderer = renderer().await;
    let (mut cache, size) = (Cache::default(), a.view_size());
    let mut tick = |a: &mut App, now: Instant| -> Vec<Message> {
        let view = a.view(window::Id::unique());
        let mut ui =
            UserInterface::build(view, size.into(), std::mem::take(&mut cache), &mut renderer);
        let (mut clipboard, mut messages) = (iced::advanced::clipboard::Null, Vec::new());
        let _ = ui.update(
            &[iced::Event::Window(RedrawRequested(now))],
            Cursor::Available(at),
            &mut renderer,
            &mut clipboard,
            &mut messages,
        );
        cache = ui.into_cache();
        messages
    };
    let t0 = Instant::now();
    assert!(tick(&mut a, t0).is_empty());
    let first = tick(&mut a, t0 + Duration::from_millis(120));
    assert_eq!(first.len(), 1);
    let mut tasks = Vec::new();
    for m in first {
        tasks.push(a.update(m));
    }
    assert!(a.pages.is_loading("folder:d1"));
    assert!(tick(&mut a, t0 + Duration::from_millis(130)).is_empty());
    drain(&mut a, Some(Task::batch(tasks)), |_| false).await;
    assert_eq!(hits.load(Relaxed), 1);
    assert!(!a.pages.is_loading("folder:d1"));
    let t1 = t0 + Duration::from_millis(200);
    assert!(tick(&mut a, t1).is_empty());
    let retry = tick(&mut a, t1 + Duration::from_millis(120));
    assert!(retry.is_empty(), "failed warm retried while still hovered");
}

#[test]
fn empty_now_playing_panel_shows_close_button() {
    let mut a = test_app();
    a.panel = panel::PLAYING;
    let mut ui = window_ui(&a);
    assert!(ui.find("Now playing").is_ok());
    assert!(ui.find("Find something to play").is_ok());
    let right_x = a.view_size().0 - a.right_w() - 8.0;
    let xs = texts(&mut ui, |t| t == crate::theme::icon::X.to_string());
    let close = xs
        .iter()
        .find(|(_, at)| at.x > right_x)
        .expect("close button in Now playing panel");
    click_at(&mut ui, close.1.center());
    for m in ui.into_messages() {
        let _ = a.update(m);
    }
    assert_eq!(a.panel, 0);
}

#[test]
fn empty_library_pages_stay_left_aligned() {
    let mut a = test_app();
    put(&mut a, "lib", lib(vec![], vec![]));
    let x_of = |a: &App, label: &str| {
        let pane = 16.0 + a.library_width();
        let mut ui = window_ui(a);
        let hits = texts(&mut ui, |t| t == label);
        hits.into_iter()
            .find(|(_, at)| at.x > pane)
            .expect("page label")
            .1
            .x
            .round()
    };

    a.route = "home".into();
    put(&mut a, "home", Home::default());
    let empty_home = x_of(&a, "Liked Songs");
    put(&mut a, "home", [albums(0..8), vec![], vec![], vec![]]);
    assert_eq!(empty_home, x_of(&a, "Liked Songs"));

    a.route = "albums".into();
    put(&mut a, "albums", (Vec::<Album>::new(), 0usize));
    let empty_albums = x_of(&a, "Albums");
    put(&mut a, "albums", (albums(0..4), 4usize));
    assert_eq!(empty_albums, x_of(&a, "Albums"));

    a.route = "artists".into();
    put(&mut a, "artists", (Vec::<Artist>::new(), 0usize));
    let empty_artists = x_of(&a, "Artists");
    let one = vec![item::<Artist>(json!({"id": "ar1", "name": "Band"}))];
    put(&mut a, "artists", (one, 1usize));
    assert_eq!(empty_artists, x_of(&a, "Artists"));

    a.route = "profile".into();
    put(
        &mut a,
        "profile",
        (Vec::<Artist>::new(), Vec::<Song>::new()),
    );
    let gear = crate::theme::icon::SETTINGS.to_string();
    let gear_y = 64.0 + crate::pages::hero_h(&a);
    let profile_gear = |a: &App| {
        let mut ui = window_ui(a);
        texts(&mut ui, |t| t == gear)
            .into_iter()
            .find(|(_, at)| at.y > gear_y)
            .expect("profile settings gear")
            .1
            .x
            .round()
    };
    let empty_profile = profile_gear(&a);
    put(&mut a, "profile", (Vec::<Artist>::new(), songs("abc")));
    assert_eq!(empty_profile, profile_gear(&a));
}

#[test]
fn large_play_count_clears_stars_and_skips_invisible_star_buttons() {
    let mut a = test_app();
    a.cfg.settings.ratings = true;
    a.cfg.settings.plays = true;
    let track = with(song("s1"), |s| {
        s.title = "Mega Hit".into();
        s.play_count = 1_234_567_890;
    });
    let mut pl = playlist("p", "v1");
    pl.song_count = 1;
    put(&mut a, "playlist:p", (pl, vec![track]));
    a.route = "playlist:p".into();
    let star = crate::theme::icon::STAR.to_string();

    {
        let mut ui = window_ui(&a);
        let stars = texts(&mut ui, |t| t == star);
        assert_eq!(stars.len(), 1, "only table header star when unhovered");
    }

    a.hover = Some("playlist:p#0".into());
    {
        let mut ui = window_ui(&a);
        let stars = texts(&mut ui, |t| t == star);
        assert_eq!(stars.len(), 6, "header star plus 5 row stars when hovered");
        let star_right = stars
            .iter()
            .map(|(_, at)| at.x + at.width)
            .fold(0.0f32, f32::max);
        let plays = ui.find("1,234,567,890").expect("play count").bounds();
        assert!(
            star_right < plays.x,
            "5th star {star_right} overlapped plays {plays:?}"
        );
    }

    a.hover = None;
    a.edits.ratings.insert("s1".into(), 3);
    {
        let mut ui = window_ui(&a);
        let stars = texts(&mut ui, |t| t == star);
        assert_eq!(stars.len(), 6, "rated row shows stars even when unhovered");
    }
}

#[test]
fn artist_about_card_wraps_unbroken_biography() {
    let mut a = test_app();
    a.cfg.settings.window = (1280.0, 1400.0);
    a.cfg.settings.banners = false;
    let bio = "W".repeat(200);
    let artist = item::<Artist>(json!({"id": "ar", "name": "Band"}));
    put(&mut a, "artist:ar", (artist, Vec::<Album>::new()));
    put(
        &mut a,
        "info:ar",
        Info {
            biography: bio.clone(),
            similar: vec![],
        },
    );
    a.route = "artist:ar".into();
    let mut ui = window_ui(&a);
    let (_, at) = text_with(&mut ui, "WWWW");
    assert!(
        at.height >= 2.0 * 16.0 && at.x + at.width <= pane_right(&a),
        "{at:?} pane_right={}",
        pane_right(&a)
    );
}

#[test]
fn empty_pages_hide_song_header_and_show_empty_notes() {
    let mut a = test_app();
    put(&mut a, "lib", lib(vec![], vec![]));

    a.route = "songs".into();
    put(&mut a, "songs", (Vec::<Song>::new(), 0usize));
    {
        let mut ui = window_ui(&a);
        assert!(ui.find("There are no songs to show.").is_ok());
        assert!(
            ui.find("Title").is_err(),
            "table header hidden on empty songs"
        );
    }

    a.route = "albums".into();
    put(&mut a, "albums", (Vec::<Album>::new(), 0usize));
    assert!(window_ui(&a).find("No albums found.").is_ok());

    a.route = "artists".into();
    put(&mut a, "artists", (Vec::<Artist>::new(), 0usize));
    assert!(window_ui(&a).find("No artists found.").is_ok());

    a.route = "folders".into();
    put(&mut a, "folders", Vec::<Artist>::new());
    assert!(window_ui(&a).find("No folders found.").is_ok());

    a.route = "folder:d0".into();
    put(
        &mut a,
        "folder:d0",
        (String::from("Empty"), Vec::<Song>::new()),
    );
    assert!(window_ui(&a).find("This folder is empty.").is_ok());
}

#[test]
fn trim_cache_evicts_expired_non_visible_keys_below_keep_cap() {
    let mut a = test_app();
    a.route = "home".into();
    let old = Instant::now()
        .checked_sub(STALE + Duration::from_secs(1))
        .expect("old instant");
    put(&mut a, "home", Home::default());
    put(&mut a, "lib", Lib::default());
    put(
        &mut a,
        "album:expired",
        (Album::default(), Vec::<Song>::new()),
    );
    put(
        &mut a,
        "album:fresh",
        (Album::default(), Vec::<Song>::new()),
    );
    put(&mut a, "search:old", Trio::default());
    for k in ["home", "lib", "album:expired", "search:old"] {
        a.pages.cache.get_mut(k).expect("cached").at = old;
    }
    assert!(a.pages.cache.len() <= KEEP);
    a.trim_cache();
    assert!(a.pages.cache.contains_key("home"));
    assert!(a.pages.cache.contains_key("lib"));
    assert!(a.pages.cache.contains_key("album:fresh"));
    assert!(!a.pages.cache.contains_key("album:expired"));
    assert!(!a.pages.cache.contains_key("search:old"));
}

#[test]
fn catalog_refresh_prunes_caught_up_plays_and_tracks_max_plays() {
    let mut a = test_app();
    let rows = vec![
        with(song("a"), |s| s.play_count = 5),
        with(song("b"), |s| s.play_count = 12),
    ];
    a.edits.plays.insert("a".into(), 5);
    a.edits.plays.insert("b".into(), 15);
    a.edits.plays.insert("gone".into(), 3);
    let _ = a.set_catalog(Catalog::new("s1".into(), (vec![], vec![], rows)));
    assert!(!a.edits.plays.contains_key("a"));
    assert_eq!(a.edits.plays.get("b"), Some(&15));
    assert!(!a.edits.plays.contains_key("gone"));
    assert_eq!(a.catalog.as_ref().expect("catalog").max_plays, 12);
    let m = track_meta_of(&a.catalog.as_ref().expect("catalog").data.2, false);
    assert_eq!(m.4, 12);
}

#[tokio::test]
async fn non_native_cover_resolve_preserves_exact_server_cover_ids() {
    let url = serve(|head| {
        if head.contains("getAlbum?") {
            subsonic(json!({
                "status": "ok",
                "album": {
                    "id": "al-42",
                    "name": "Rec",
                    "coverArt": "al-42_rev1",
                    "song": [{
                        "id": "s1",
                        "title": "Track",
                        "albumId": "al-42",
                        "coverArt": "mf-99_v1"
                    }]
                }
            }))
        } else if head.contains("getArtists?") {
            subsonic(json!({
                "status": "ok",
                "artists": {"index": [{"artist": [{"id": "ar-7", "name": "Band", "coverArt": "ar-7_xyz"}]}]}
            }))
        } else if head.contains("getPlaylists?") {
            subsonic(json!({
                "status": "ok",
                "playlists": {"playlist": [{"id": "pl-3", "name": "Mix", "coverArt": "pl-3_abc"}]}
            }))
        } else {
            subsonic(json!({
                "status": "ok",
                "searchResult3": {
                    "artist": [{"id": "ar-7", "name": "Band", "coverArt": "ar-7_xyz"}],
                    "album": [{"id": "al-42", "name": "Rec", "coverArt": "dc-1:2"}],
                    "song": [{"id": "s1", "title": "Track", "albumId": "al-42", "coverArt": "mf-99_v1"}]
                }
            }))
        }
    });
    let s = Session::new(Server {
        id: "gonic".into(),
        url,
        native: false,
        ..Default::default()
    });
    let (album, songs) = s.album("al-42").await.expect("album");
    assert_eq!(&*album.cover, "al-42_rev1");
    assert_eq!(&*songs[0].cover, "mf-99_v1");
    let (artists, _) = s.artists(0, 10).await.expect("artists");
    assert_eq!(&*artists[0].cover, "o:ar-7_xyz");
    let pls = s.playlists().await.expect("playlists");
    assert_eq!(&*pls[0].cover, "pl-3_abc");
    let (ar, al, so) = s.search("x", 5).await.expect("search");
    assert_eq!(
        (&*ar[0].cover, &*al[0].cover, &*so[0].cover),
        ("o:ar-7_xyz", "dc-1:2", "mf-99_v1")
    );
}

#[tokio::test]
async fn artist_info_keeps_similar_artists_without_album_count_on_non_native_servers() {
    let url = serve(|head| {
        let similar = if head.contains("id=mixed") {
            json!([{"id": "a1", "name": "In Lib", "albumCount": 2}, {"id": "a2", "name": "Missing"}])
        } else {
            json!([{"id": "a1", "name": "One"}, {"id": "a2", "name": "Two"}])
        };
        subsonic(
            json!({"status": "ok", "artistInfo2": {"biography": "Bio", "similarArtist": similar}}),
        )
    });
    let sub = Session::new(Server {
        id: "sub".into(),
        url: url.clone(),
        native: false,
        ..Default::default()
    });
    let info = sub.artist_info("plain").await.expect("plain info");
    let names: Vec<_> = info.similar.iter().map(|a| &*a.name).collect();
    assert_eq!(names, ["One", "Two"]);
    let mixed = sub.artist_info("mixed").await.expect("mixed info");
    let names: Vec<_> = mixed.similar.iter().map(|a| &*a.name).collect();
    assert_eq!(names, ["In Lib"]);

    let nd = Session::new(Server {
        id: "nd".into(),
        url,
        native: true,
        ..Default::default()
    });
    assert!(
        nd.artist_info("plain")
            .await
            .expect("nd info")
            .similar
            .is_empty()
    );
}

#[tokio::test]
async fn scan_status_includes_count_alongside_last_scan() {
    let step = Arc::new(AtomicU32::new(0));
    let n = step.clone();
    let url = serve(move |_| {
        let status = match n.fetch_add(1, Relaxed) {
            0 => json!({"scanning": false, "count": 42}),
            1 => json!({"scanning": false, "count": 43}),
            2 => json!({"scanning": false, "lastScan": "2026", "count": 43}),
            3 => json!({"scanning": false, "lastScan": "2026"}),
            _ => json!({"scanning": true, "lastScan": "2026", "count": 43}),
        };
        subsonic(json!({"status": "ok", "scanStatus": status}))
    });
    let s = Session::new(Server {
        id: "scan".into(),
        url,
        ..Default::default()
    });
    assert_eq!(
        s.scanned().await.expect("count only").as_deref(),
        Some("#42")
    );
    assert_eq!(
        s.scanned().await.expect("count bump").as_deref(),
        Some("#43")
    );
    assert_eq!(s.scanned().await.expect("both").as_deref(), Some("2026#43"));
    assert_eq!(
        s.scanned().await.expect("last only").as_deref(),
        Some("2026")
    );
    assert_eq!(s.scanned().await.expect("scanning"), None);
}

#[test]
fn non_native_settings_hides_lyrics_search_toggle() {
    let mut a = app_at("settings");
    a.cfg.settings.lyrics_search = true;
    assert!(
        window_ui(&a)
            .find("Search the lyrics (loads the lyrics of all songs)")
            .is_err()
    );
    server_mut(&mut a).native = true;
    assert!(
        window_ui(&a)
            .find("Search the lyrics (loads the lyrics of all songs)")
            .is_ok()
    );
}

#[tokio::test]
async fn non_native_search3_empty_query_stops_cleanly_on_repeated_pages() {
    let url = serve(|head| {
        assert!(head.contains("v=1.16.1"), "{head}");
        let rows: Vec<_> = (0..20)
            .map(|i| json!({"id": format!("s{i}"), "title": format!("Song {i}")}))
            .collect();
        subsonic(json!({"status": "ok", "searchResult3": {"song": rows}}))
    });
    let s = Session::new(Server {
        id: "rep".into(),
        url,
        native: false,
        ext: vec!["formPost".into()],
        ..Default::default()
    });
    let (page, total) = s.songs("name", 0, Some(100)).await.expect("bounded");
    assert_eq!((page.len(), total), (20, 20));
    assert!(s.all_songs("name").await.is_err());
}
