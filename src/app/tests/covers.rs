use super::*;

fn png(image: &RgbImage) -> bytes::Bytes {
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, ImageFormat::Png).expect("a PNG");
    png.into_inner().into()
}

fn cover_server(kind: &'static str, cover: Vec<u8>) -> (Arc<AtomicU32>, String) {
    let asked = Arc::new(AtomicU32::new(0));
    let count = asked.clone();
    let url = serve_bytes(move |head| {
        count.fetch_add(u32::from(head.contains("getCoverArt")), Relaxed);
        ("200 OK", kind, cover.clone())
    });
    (asked, url)
}

async fn cover_downloads(a: &mut App) -> Effect {
    let read = a.show_covers().expect("a disk read");
    let mut read = into_stream(read).expect("a stream");
    loop {
        if let Some(Action::Output(m)) = read.next().await {
            break a.handle(m);
        }
    }
}

#[test]
fn the_now_playing_panel_asks_for_the_wide_artist_photo() {
    let mut a = test_app();
    a.queue = vec![with(song("a"), |v| v.artist_id = "ar".into())].into();
    a.panel = panel::PLAYING;
    draw_view(&a);
    let frame = a.covers.frame.borrow();
    assert!(
        frame.iter().any(|(id, _)| id.starts_with("w:")),
        "{frame:?}"
    );
}

fn pruned<const N: usize>(dir: &str, limit: u64, files: [(&str, u64); N]) -> [bool; N] {
    let dir = crate::config::dir("cache").join(dir);
    let server = dir.join("x");
    std::fs::create_dir_all(&server).expect("a folder");
    for (name, age) in files {
        let file = std::fs::File::create(server.join(name)).expect("a file");
        let time = std::time::SystemTime::now() - Duration::from_secs(age);
        let sized = file.set_len(1000).and_then(|()| file.set_modified(time));
        sized.expect("a size");
    }
    crate::api::prune(crate::api::cache_files(&dir), limit);
    let left = files.map(|(name, _)| server.join(name).exists());
    std::fs::remove_dir_all(&dir).expect("removed");
    left
}

#[test]
fn the_cover_prune_keeps_the_thumbnails() {
    let left = pruned("prune", 1500, [("al-1-192", 86400), ("al-2-640", 0)]);
    assert_eq!(left, [true, false]);
}

#[test]
fn the_cover_prune_removes_only_covers() {
    let files = [("colors", 86400), ("notes-x", 86400), ("al-2-640", 0)];
    assert_eq!(pruned("prune-colors", 500, files), [true, true, false]);
}

#[test]
fn compact_rows_and_recent_covers_follow_the_view() {
    let mut app = test_app();
    app.route = "songs".into();
    let song = |cover: &str| with(song(cover), |v| v.cover = cover.into());
    put(&mut app, "songs", (vec![song("c0"), song("")], 2usize));
    let draw = |app: &App| {
        draw_view(app);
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
        draw_view(&app);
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

#[test]
fn a_banner_in_a_narrow_pane_keeps_a_crop_with_pixels() {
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
    draw_view(&a);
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
    let png = png(&RgbImage::from_pixel(400, 400, Rgb([3, 141, 59])));
    let file = config::dir("cache").join("shared-scaled");
    let red = Some(Color::from_rgb8(200, 0, 0));
    for (id, color) in [("a", red), ("b", None), ("c", Some(Color::WHITE))] {
        let (got, ..) = decode(png.clone(), id, 192, color, &file).expect("a cover");
        assert_eq!(got, color, "{id}");
    }
}

#[tokio::test]
async fn covers_that_share_a_file_load_it_with_one_request() {
    use std::sync::atomic::AtomicUsize;
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    let _disk = DISK.lock().await;
    let png = png(&RgbImage::from_pixel(64, 64, Rgb([8, 120, 176])));
    let url = serve_bytes(move |head| {
        assert!(head.contains("getCoverArt"), "{head}");
        ASKED.fetch_add(1, Relaxed);
        std::thread::sleep(Duration::from_millis(100));
        ("200 OK", "image/png", png.to_vec())
    });
    let mut a = server_app(url, false);
    server_mut(&mut a).id = "shared-file".into();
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
    server_mut(&mut a).id = "away".into();
    let key = [("al#h".into(), 128)];
    let load = a.want_covers(&key);
    drain_all(&mut a, load, |a| a.covers.want.is_empty()).await;
    assert!(a.toast.is_some() && a.covers.failed.is_empty());
    assert!(a.want_covers(&key).is_some());
}

#[tokio::test]
async fn a_damaged_smaller_cover_on_disk_loads_each_size_one_time() {
    let _disk = DISK.lock().await;
    let png = png(&RgbImage::from_pixel(64, 64, Rgb([8, 120, 176])));
    let (asked, url) = cover_server("image/png", png.into());
    let mut a = server_app(url, false);
    server_mut(&mut a).id = "damaged-small".into();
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
    server_mut(&mut a).id = "prefetch".into();
    let _ = std::fs::remove_dir_all(crate::api::cache_dir("covers").join("prefetch"));
    let covers = (0..30).map(|id| json!({"id": id.to_string(), "coverArt": format!("c{id}")}));
    a.catalog = catalog(item(covers.collect()), vec![]);
    let mut load = into_stream(a.prefetch().expect("a prefetch"));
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
async fn a_server_change_stops_the_cover_downloads_that_wait() {
    let _disk = DISK.lock().await;
    let (asked, url) = cover_server("image/jpeg", vec![1]);
    let mut a = server_app(url, false);
    server_mut(&mut a).id = "old-covers".into();
    let _ = std::fs::remove_dir_all(crate::api::cache_dir("covers").join("old-covers"));
    a.cfg.servers = vec![Server {
        id: "y".into(),
        ..Default::default()
    }];
    a.covers.frame.borrow_mut().push(("c1".into(), 128));
    let downloads = cover_downloads(&mut a).await;
    let _ = a.update(use_server("y"));
    drain_all(&mut a, downloads, |_| false).await;
    assert_eq!(asked.load(Relaxed), 0);
}

#[tokio::test]
async fn a_cache_clear_keeps_the_stop_of_the_cover_downloads_that_wait() {
    let _disk = DISK.lock().await;
    let (asked, url) = cover_server("image/jpeg", vec![1]);
    let mut a = server_app(url, false);
    server_mut(&mut a).id = "cleared-covers".into();
    let _ = std::fs::remove_dir_all(crate::api::cache_dir("covers").join("cleared-covers"));
    a.covers.frame.borrow_mut().push(("c1".into(), 128));
    let downloads = cover_downloads(&mut a).await;
    drop(a.clear_cache());
    let _ = a.show_covers();
    drain_all(&mut a, downloads, |_| false).await;
    assert_eq!(asked.load(Relaxed), 0);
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
    draw_view(&a);
    let large = |a: &App, id: &str| a.covers.frame.borrow().contains(&(id.into(), LARGE));
    assert!(
        large(&a, "ca") && !large(&a, "cb"),
        "{:?}",
        a.covers.frame.borrow()
    );
}

#[test]
fn an_artist_cover_keeps_only_its_compressed_bytes() {
    let img = RgbImage::from_fn(192, 192, |x, y| Rgb([x as u8, y as u8, 120]));
    let mut jpeg = std::io::Cursor::new(Vec::new());
    img.write_to(&mut jpeg, ImageFormat::Jpeg).expect("a JPEG");
    let raw = bytes::Bytes::from(jpeg.into_inner());
    let file = config::dir("cache").join("artist-compressed");
    let (color, image, bytes) = decode(raw.clone(), "o:ar#h", 192, None, &file).expect("a cover");
    assert!(color.is_none());
    assert!(matches!(image, image::Handle::Bytes(..)) && bytes == raw.len());
    let (color, large, bytes) = decode(raw.clone(), "o:ar#h", LARGE, None, &file).expect("large");
    assert!(color.is_some());
    assert!(matches!(large, image::Handle::Bytes(..)) && bytes == raw.len());
}

#[tokio::test]
async fn prefetch_skips_cached_covers_and_downloads_each_id_once() {
    let _disk = DISK.lock().await;
    let (asked, url) = cover_server("image/jpeg", vec![1]);
    let mut a = server_app(url, true);
    server_mut(&mut a).id = "prefetch-dedup".into();
    let dir = crate::api::cache_dir("covers").join("prefetch-dedup");
    let _ = std::fs::remove_dir_all(&dir);
    let s = a.session.clone().expect("session");
    config::write(&s.cover_file("cached", crate::api::THUMB), &[1], false).expect("cached");
    let artists: Vec<Artist> = item(json!([
        {"id": "ar1", "coverArt": "dup"},
        {"id": "ar2", "coverArt": "cached"}
    ]));
    let albums: Vec<Album> = item(json!([
        {"id": "al1", "coverArt": "dup"},
        {"id": "al2", "coverArt": "dup"},
        {"id": "al3", "coverArt": "fresh"}
    ]));
    a.catalog = Some(Catalog::new("s".into(), (artists, albums, vec![])));
    let t = a.prefetch().expect("prefetch");
    drain_all(&mut a, t, |a| a.prefetch.is_none()).await;
    assert_eq!(asked.load(Relaxed), 2);
}

#[tokio::test]
async fn parallel_cover_decodes_write_each_new_color_once() {
    let _disk = DISK.lock().await;
    let s = Session::new(Server {
        id: "parallel-colors".into(),
        url: "http://127.0.0.1:9".into(),
        ..Default::default()
    });
    let dir = crate::api::cache_dir("covers").join("parallel-colors");
    let _ = std::fs::remove_dir_all(&dir);
    clear_colors();
    let palette = [
        [240, 184, 24],
        [8, 120, 176],
        [216, 48, 56],
        [40, 160, 72],
        [136, 200, 232],
        [180, 64, 200],
    ];
    let mut keys = Vec::new();
    for (i, rgb) in palette.into_iter().enumerate() {
        let id = format!("c{i}#h");
        let raw = png(&RgbImage::from_pixel(64, 64, Rgb(rgb)));
        config::write(&s.cover_file(&id, LARGE), &raw, false).expect("cover");
        keys.push((id, LARGE));
    }
    let mut a = App {
        session: Some(s.clone()),
        ..Default::default()
    };
    let load = a.want_covers(&keys);
    drain_all(&mut a, load, |a| a.covers.want.is_empty()).await;
    for (id, _) in &keys {
        assert!(a.covers.color(id).is_some(), "{id}");
    }
    let colors_path = s.cover_file("", 0).with_file_name("colors");
    let lines: Vec<String> = std::fs::read_to_string(&colors_path)
        .expect("colors file")
        .lines()
        .map(String::from)
        .collect();
    assert_eq!(lines.len(), keys.len(), "{lines:?}");
}

#[tokio::test]
async fn small_row_covers_reuse_192px_disk_thumbnails_without_reencoding() {
    let _disk = DISK.lock().await;
    let s = Session::new(Server {
        id: "reuse-192".into(),
        url: "http://127.0.0.1:9".into(),
        ..Default::default()
    });
    let dir = crate::api::cache_dir("covers").join("reuse-192");
    let _ = std::fs::remove_dir_all(&dir);
    let img = RgbImage::from_fn(192, 192, |x, y| Rgb([x as u8, y as u8, 80]));
    let mut jpeg = std::io::Cursor::new(Vec::new());
    img.write_to(&mut jpeg, ImageFormat::Jpeg).expect("a JPEG");
    let file_192 = s.cover_file("al1#h", crate::api::THUMB);
    let file_128 = s.cover_file("al1#h", 128);
    config::write(&file_192, jpeg.get_ref(), false).expect("192px file");
    let mut a = App {
        session: Some(s),
        ..Default::default()
    };
    let load = a.want_covers(&[("al1#h".into(), 128)]);
    drain_all(&mut a, load, |a| a.covers.want.is_empty()).await;
    assert!(a.covers.get("al1#h", 128).is_some());
    assert!(a.covers.get("al1#h", 192).is_some());
    assert!(
        !file_128.exists(),
        "should not re-encode and write a 128px copy"
    );
    assert!(a.want_covers(&[("al1#h".into(), 128)]).is_none());
    assert!(a.want_covers(&[("al1#h".into(), 192)]).is_none());
}

#[test]
fn crop_of_an_extreme_aspect_image_keeps_non_zero_dimensions() {
    let raw = png(&RgbImage::from_pixel(1, 64, Rgb([10, 20, 30])));
    let file = config::dir("cache").join("thin-crop");
    for id in ["w:thin", "b18:thin"] {
        let (_, handle, bytes) = decode(raw.clone(), id, LARGE, None, &file).expect("cropped");
        assert!(bytes > 0, "{id}");
        if let image::Handle::Rgba { width, height, .. } = handle {
            assert!(width >= 1 && height >= 1, "{id} {width}x{height}");
        }
    }
}

#[test]
fn cover_name_sanitizes_windows_characters_and_hashes_long_keys() {
    use crate::api::cover_name;
    let dirty = "https://img.example.com/a:b\\c#d?e=1*f\"g<h>i|j\x01k";
    let clean = cover_name(dirty, 192);
    assert!(clean.ends_with("-192"), "{clean}");
    assert!(
        !clean.chars().any(|c| c.is_control()
            || matches!(
                c,
                ':' | '/' | '\\' | '#' | '?' | '*' | '"' | '<' | '>' | '|'
            )),
        "{clean}"
    );

    let prefix = "https://cdn.example.com/covers/".to_string() + &"a".repeat(160);
    let long_a = format!("{prefix}?v=1");
    let long_b = format!("{prefix}?v=2");
    let name_a = cover_name(&long_a, 640);
    let name_b = cover_name(&long_b, 640);
    assert!(
        name_a.len() <= 64 && name_b.len() <= 64,
        "{name_a} {name_b}"
    );
    assert!(name_a.ends_with("-640") && name_b.ends_with("-640"));
    assert_ne!(name_a, name_b);
    assert_eq!(cover_name(&format!("o:{long_a}"), 640), name_a);
    assert_eq!(cover_name(&format!("w:{long_a}"), 640), name_a);
    assert_eq!(cover_name(&format!("b18:{long_a}"), 640), name_a);
    assert_eq!(pruned("prune-hash", 500, [(&name_a, 0)]), [false]);
}
