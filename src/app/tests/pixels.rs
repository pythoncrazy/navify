use iced::advanced::renderer::{Headless, Style};
use iced::mouse::Cursor;
use iced::widget::{Space, container, image, text_editor};
use iced::{Color, Point, Size, Theme};
use iced_test::runtime::user_interface::{Cache, UserInterface};
use serde_json::json;

use super::*;
use crate::pages::{PAD, art_px, columns, menu, queue_panel, track};
use crate::theme::{self, BG, El, MENU, TEXT, across, fill, icon};
use crate::view::{Mode, PLAYER_BAR, TOP_BAR, dialog, liked_art_r, player, top_bar, wrap};

fn render<'a>(size: (u32, u32), cursor: Cursor, bg: Color, content: impl Into<El<'a>>) -> Vec<u8> {
    let _ = ui((size.0 as f32, size.1 as f32), Space::new());
    let mut r = iced::futures::executor::block_on(iced::Renderer::new(
        theme::figtree(Normal),
        16.into(),
        Some("tiny-skia"),
    ))
    .expect("tiny-skia");
    let logical = Size::new(size.0 as f32, size.1 as f32);
    let mut ui = UserInterface::build(content, logical, Cache::default(), &mut r);
    ui.draw(&mut r, &Theme::Dark, &Style::default(), cursor);
    r.screenshot(Size::new(size.0, size.1), 1.0, bg)
}

fn logged_in(w: f32, h: f32) -> App {
    let mut app = test_app();
    server_mut(&mut app).user = "u".into();
    app.cfg.settings.window = (w, h);
    app
}

fn sample_song(id: &str, disc: u32, explicit: bool) -> Song {
    Song {
        id: id.into(),
        title: "BURN".into(),
        artist: "Ye".into(),
        album: "Vultures".into(),
        duration: 180.0,
        disc,
        track: 1,
        explicit,
        ..Default::default()
    }
}

#[test]
fn top_bar_snaps_divider_on_odd_and_even_widths() {
    for (w, h) in [(2209.0, 1093.0), (2208.0, 1092.0), (800.0, 600.0)] {
        let app = logged_in(w, h);
        let mut ui = ui((w, TOP_BAR), container(top_bar(&app)).style(fill(BG, 0.0)));
        let back = ui.find(icon::LEFT.to_string()).expect("back").bounds();
        let fwd = ui.find(icon::RIGHT.to_string()).expect("fwd").bounds();
        assert_eq!((fwd.center_x() - back.center_x()).round(), 34.0);
        let home = ui.find(icon::HOME.to_string()).expect("home").bounds();
        assert_eq!(home.x.fract(), 0.0, "{w} {home:?}");
        let rgba = render(
            (w as u32, TOP_BAR as u32),
            Cursor::Unavailable,
            BG,
            container(top_bar(&app)).style(fill(BG, 0.0)),
        );
        let row = (21 * w as usize) * 4;
        let px = |x: usize| &rgba[row + x * 4..row + x * 4 + 3];
        let hits: Vec<_> = (0..w as usize)
            .filter(|&x| px(x) == [0x7c, 0x7c, 0x7c])
            .collect();
        assert_eq!(hits.len(), 1, "{w} divider hits: {hits:?}");
        assert_eq!(px(hits[0] - 1), &[0x1f, 0x1f, 0x1f], "{w} left");
        assert_eq!(px(hits[0] + 1), &[0x1f, 0x1f, 0x1f], "{w} right");
    }
}

#[test]
fn chip_height_and_player_scrub_stay_in_bounds() {
    let chip_rgba = render(
        (80, 40),
        Cursor::Unavailable,
        BG,
        theme::chip_btn("All", false, Message::Noop),
    );
    let chip_h = (0..40)
        .filter(|&y| chip_rgba[(y * 80 + 20) * 4..][..3] != [0, 0, 0])
        .count();
    assert_eq!(chip_h, 32);
    let mut app = logged_in(1400.0, 900.0);
    let song = Song {
        id: "s".into(),
        title: "Track".into(),
        duration: 180.0,
        ..Default::default()
    };
    app.queue = vec![song].into();
    let make = || {
        let bar = container(player::player_bar(&app)).center_y(PLAYER_BAR);
        container(bar).style(fill(BG, 0.0))
    };
    let mut ui = ui((1400.0, PLAYER_BAR), make());
    let play = ui.find(icon::PLAY.to_string()).expect("play").bounds();
    assert_eq!((play.y, play.height), (16.0, 32.0));
    let rgba = render(
        (1400, PLAYER_BAR as u32),
        Cursor::Available(Point::new(700.0, 64.0)),
        BG,
        make(),
    );
    let rows: Vec<_> = (0..88)
        .filter(|&y| rgba[(y * 1400 + 700) * 4..][..3] == [0x2a, 0x2a, 0x2a])
        .collect();
    assert!(!rows.is_empty(), "scrub tooltip missing");
    assert!(rows[0] >= 68, "overlaps play/rail: {rows:?}");
    assert!(*rows.last().unwrap() < 88, "clipped at bottom: {rows:?}");
}

#[test]
fn glow_round_shadow_and_turned_render_cleanly() {
    let dot = image::Handle::from_rgba(4, 4, vec![255; 64]);
    let circle = wrap(theme::block(80, 80, TEXT, 40.0), Mode::Glow(true));
    let menu = wrap(theme::block(80, 80, MENU, 4.0), Mode::Shadow(4.0));
    let tile = wrap(
        theme::block(160, 90, theme::hue(0), 8.0),
        Mode::Turned(dot, 72.0),
    );
    let scene = container(across![24; circle, menu, tile])
        .padding(24)
        .style(fill(theme::PANEL, 0.0));
    let rgba = render((440, 160), Cursor::Unavailable, BG, scene);
    let px = |x: usize, y: usize| rgba[(y * 440 + x) * 4];
    assert!(px(64, 112) < 0x12, "GlowRound shadow missing");
    assert!(px(168, 112) < 0x12, "Shadow quad missing");
}

#[test]
fn playlist_pills_and_sticky_header_match_spotify_pixels() {
    let mut app = logged_in(2209.0, 1093.0);
    let pl = Playlist {
        id: "p".into(),
        name: "Mix".into(),
        owner: "u".into(),
        song_count: 2,
        duration: 360.0,
        ..Default::default()
    };
    let songs = vec![sample_song("a", 1, false), sample_song("b", 1, false)];
    put(&mut app, "lib", lib(vec![pl.clone()], vec![]));
    put(&mut app, "playlist:p", (pl, songs));
    app.route = "playlist:p".into();

    let (add, edit) = {
        let mut ui = ui((2209.0, 1093.0), crate::view::view(&app));
        (
            ui.find("Add").expect("add pill").bounds(),
            ui.find("Name & details").expect("edit pill").bounds(),
        )
    };
    assert_eq!(add.y, edit.y);

    let rgba = render(
        (2209, 1093),
        Cursor::Unavailable,
        theme::PANEL,
        crate::view::view(&app),
    );
    let px = |x: usize, y: usize| &rgba[(y * 2209 + x) * 4..][..3];
    let pill_x = add.x.round() as usize;
    let pill_rows: Vec<_> = (496..540).filter(|&y| px(pill_x, y)[0] > 0x20).collect();
    assert_eq!(
        (pill_rows[0], pill_rows.len()),
        (502, 32),
        "pill rows: {pill_rows:?}"
    );
    let rule_x = (add.x + 250.0) as usize;
    let rule_rows: Vec<_> = (572..584)
        .filter(|&y| px(rule_x, y) != [0x12, 0x12, 0x12])
        .collect();
    assert_eq!(rule_rows, vec![577], "rule rows: {rule_rows:?}");

    let _ = app.scrolled(600.0, 900.0);
    let sticky_rgba = render(
        (2209, 1093),
        Cursor::Unavailable,
        theme::PANEL,
        crate::view::view(&app),
    );
    let spx = |x: usize, y: usize| &sticky_rgba[(y * 2209 + x) * 4..][..3];
    assert_eq!(spx(rule_x, 64 + 64 + 10), &[0x18, 0x18, 0x18]);
}

#[test]
fn detail_headers_artist_glow_and_track_rows_match_spec() {
    let mut app = logged_in(1400.0, 900.0);
    let artist = Artist {
        id: "ar".into(),
        name: "Ye".into(),
        album_count: 1,
        song_count: 2,
        ..Default::default()
    };
    let album = Album {
        id: "al".into(),
        name: "Vultures".into(),
        artist: "Ye".into(),
        artist_id: "ar".into(),
        song_count: 2,
        duration: 360.0,
        ..Default::default()
    };
    let songs = vec![sample_song("a", 1, true), sample_song("b", 2, false)];
    let cols = columns(&app, true, false, &songs, 2);
    put(&mut app, "artist:ar", (artist, vec![album.clone()]));
    put(&mut app, "top:ar", songs.clone());
    put(&mut app, "album:al", (album, songs.clone()));
    app.cfg.settings.banners = false;
    app.route = "artist:ar".into();

    let ar_rgba = render(
        (1400, 900),
        Cursor::Unavailable,
        theme::PANEL,
        crate::view::view(&app),
    );
    let apx = |x: usize, y: usize| ar_rgba[(y * 1400 + x) * 4];
    {
        let mut ui = ui((1400.0, 900.0), crate::view::view(&app));
        let ye = ui.find("Ye").expect("artist title").bounds();
        let face_cx = (ye.x - 130.0) as usize;
        let face_below = (64.0 + 72.0 + art_px(&app) + 8.0) as usize;
        assert!(
            apx(face_cx, face_below) < apx(face_cx + 300, face_below),
            "artist avatar shadow missing"
        );
        let burn = ui.find("BURN").expect("track title").bounds();
        let badge = ui.find("E").expect("explicit badge").bounds();
        assert!(badge.y >= burn.y + burn.height + 1.5, "{burn:?} {badge:?}");
    }

    {
        let row = track(&app, &songs[1], (1, 2), "artist:ar", cols);
        let mut ui = ui((1000.0, 56.0), row);
        let title = ui.find("BURN").expect("single-line title").bounds();
        assert!((title.center_y() - 28.0).abs() < 0.5, "{title:?}");
    }

    app.route = "album:al".into();
    app.hover = Some("album:al#0".into());
    {
        let mut ui = ui((1400.0, 900.0), crate::view::view(&app));
        let disc = ui.find("Disc 1").expect("disc header").bounds();
        assert!(disc.height < 19.0, "disc label too tall: {disc:?}");
    }
    {
        let row = track(&app, &songs[0], (0, 1), "album:al", cols);
        let mut ui = ui((1000.0, 56.0), row);
        let play = ui.find(icon::PLAY.to_string()).expect("row play").bounds();
        assert!(play.height < 19.0, "row play too tall: {play:?}");
        assert!(ui.find(icon::DOTS.to_string()).is_ok(), "row DOTS missing");
    }

    let liked_rgba = render(
        (240, 240),
        Cursor::Unavailable,
        theme::PANEL,
        liked_art_r(232.0, 4.0),
    );
    let lpx = |x: usize, y: usize| &liked_rgba[(y * 240 + x) * 4..][..3];
    assert_eq!(lpx(0, 0), &[0x12, 0x12, 0x12]);
    assert_ne!(lpx(2, 1), &[0x12, 0x12, 0x12]);

    app.route = "discography:ar:all".into();
    app.cfg.settings.disc_grid = false;
    let disc_rgba = render(
        (1400, 900),
        Cursor::Unavailable,
        theme::PANEL,
        crate::view::view(&app),
    );
    let dpx = |x: usize, y: usize| &disc_rgba[(y * 1400 + x) * 4..][..3];
    let mut ui = ui((1400.0, 900.0), crate::view::view(&app));
    let name = ui.find("Vultures").expect("discography album").bounds();
    let art_x = (name.x - PAD - 136.0).round() as usize;
    let art_y = name.y.round() as usize;
    assert_eq!(dpx(art_x, art_y), &[0x12, 0x12, 0x12]);
    assert_eq!(dpx(art_x + 2, art_y + 1), &[0x1f, 0x1f, 0x1f]);
}

#[test]
fn queue_panel_tabs_align_and_source_link_navigates() {
    let mut app = logged_in(1400.0, 900.0);
    app.queue = songs("ab").into();
    (app.source.name, app.source.page) = ("My Album".into(), "album:a1".into());
    let mut ui = ui((app.right_w(), 700.0), queue_panel(&app));
    let tab = ui.find("Queue").expect("tab").bounds();
    let head = ui.find("Now playing").expect("heading").bounds();
    assert!((tab.x - head.x).abs() <= 1.0, "{tab:?} {head:?}");
    let _ = ui.click("My Album").expect("source link");
    let opened = ui
        .into_messages()
        .any(|m| matches!(m, Message::Nav(p) if p == "album:a1"));
    assert!(opened, "expected Nav(album:a1)");
}

#[test]
fn song_menu_uses_caret_right_for_submenus() {
    let app = App::default();
    let song = Song {
        id: "s1".into(),
        title: "Song".into(),
        ..Default::default()
    };
    let m = Menu {
        kind: MenuKind::Song(vec![song], None),
        ..Default::default()
    };
    let (el, size) = menu(&app, &m, 0, 600.0);
    let mut ui = ui((size.width, size.height), el);
    assert!(ui.find(icon::CARET_RIGHT.to_string()).is_ok());
    assert!(ui.find(icon::PLAY.to_string()).is_err());
}

#[test]
fn shortcuts_hint_and_confirm_and_edit_heights_match_spec() {
    let mut app = logged_in(1400.0, 900.0);
    {
        let mut ui = ui((600.0, 800.0), dialog::modal(&app, "", modal::SHORTCUTS));
        assert!(ui.find("?").is_ok());
        assert!(ui.find("to open or close this dialog.").is_ok());
    }
    app.cfg
        .settings
        .keys
        .insert("shortcuts".into(), "C+H".into());
    {
        let mut ui = ui((600.0, 800.0), dialog::modal(&app, "", modal::SHORTCUTS));
        assert!(ui.find("?").is_err());
        assert!(ui.find("to open or close this dialog.").is_ok());
    }

    let pl = Playlist {
        id: "p1".into(),
        name: "Mix".into(),
        ..Default::default()
    };
    put(&mut app, "lib", lib(vec![pl], vec![]));
    let rgba = render(
        (420, 220),
        Cursor::Unavailable,
        BG,
        dialog::modal(&app, "p1", modal::DELETE),
    );
    let red_rows = (0..220)
        .filter(|&y| {
            (0..420).any(|x| {
                let p = &rgba[(y * 420 + x) * 4..];
                p[0] > 0xd0 && p[1] < 0x30 && p[2] < 0x40
            })
        })
        .count();
    assert_eq!(red_rows, 46, "confirm pill height");

    app.form.name = "Mix".into();
    app.form.description = Some(text_editor::Content::new());
    let rgba = render(
        (524, 340),
        Cursor::Unavailable,
        BG,
        dialog::modal(&app, "p1", modal::EDIT),
    );
    let px = |x: usize, y: usize| &rgba[(y * 524 + x) * 4..][..3];
    let name_rows = (50..130)
        .filter(|&y| px(300, y) == [0x3e, 0x3e, 0x3e])
        .count();
    assert_eq!(name_rows, 40, "edit name input height");
    let save_rows = (240..340)
        .filter(|&y| (380..500).any(|x| px(x, y) == [0xff, 0xff, 0xff]))
        .count();
    assert_eq!(save_rows, 48, "edit save pill height");
    assert!(px(100, 260)[0] < 0x28, "edit cover shadow missing");
}

#[test]
fn song_details_artist_row_links_and_follows() {
    let mut app = logged_in(1400.0, 900.0);
    app.modal = Some(("s1".into(), modal::SONG));
    put(
        &mut app,
        "song:s1",
        json!({
            "id": "s1",
            "title": "Track",
            "artist": "The Beatles",
            "artistId": "ar1"
        }),
    );
    let mut ui = ui((500.0, 600.0), dialog::modal(&app, "s1", modal::SONG));
    assert!(ui.find("Follow").is_ok());
    let _ = ui.click("The Beatles").expect("artist link");
    let msgs: Vec<_> = ui.into_messages().collect();
    for m in msgs {
        let _ = app.update(m);
    }
    assert!(app.modal.is_none());
    assert_eq!(app.route, "artist:ar1");
}
