use iced::advanced::renderer::{Headless, Style};
use iced::mouse::Cursor;
use iced::widget::{Space, container, text_editor};
use iced::{Color, Fill, Size, Theme};
use iced_test::runtime::user_interface::{Cache, UserInterface};
use serde_json::json;

use super::*;
use crate::theme::{self, BG, El, PANEL, fill};
use crate::view::{TOP_BAR, back, dialog, fmt_n, top_bar};

fn render_scaled<'a>(
    size: (u32, u32),
    scale: f32,
    bg: Color,
    content: impl Into<El<'a>>,
) -> Vec<u8> {
    let _ = ui((size.0 as f32, size.1 as f32), Space::new());
    let mut r = iced::futures::executor::block_on(iced::Renderer::new(
        theme::figtree(Normal),
        16.into(),
        Some("tiny-skia"),
    ))
    .expect("tiny-skia");
    let logical = Size::new(size.0 as f32, size.1 as f32);
    let mut ui = UserInterface::build(content, logical, Cache::default(), &mut r);
    ui.draw(&mut r, &Theme::Dark, &Style::default(), Cursor::Unavailable);
    let phys = Size::new(
        (size.0 as f32 * scale).round() as u32,
        (size.1 as f32 * scale).round() as u32,
    );
    r.screenshot(phys, scale, bg)
}

#[test]
fn bands_have_no_dark_seam_at_fractional_scale() {
    let stops = [
        (0.0, Color::from_rgb8(60, 100, 150)),
        (1.0, Color::from_rgb8(20, 30, 50)),
    ];
    for scale in [1.0f32, 1.5] {
        let w = (40.0 * scale).round() as usize;
        let h = (200.0 * scale).round() as usize;
        let scene = back(&stops, None, Space::new().width(Fill).height(Fill));
        let rgba = render_scaled((40, 200), scale, PANEL, scene);
        let px = |y: usize| &rgba[(y * w + w / 2) * 4..][..3];
        for y in 2..h - 2 {
            let (prev, cur, next) = (px(y - 1), px(y), px(y + 1));
            for c in 0..3 {
                assert!(
                    cur[c] <= prev[c].saturating_add(1) && cur[c] >= next[c].saturating_sub(1),
                    "scale={scale} y={y} ch={c} prev={prev:?} cur={cur:?} next={next:?}"
                );
            }
        }
    }
}

#[test]
fn modals_wrap_zero_space_text_inside_cards() {
    let long = "W".repeat(200);
    let mut a = test_app();
    let mut pl = playlist("p1", "c");
    pl.name = long.clone();
    put(&mut a, "lib", lib(vec![pl], vec![]));
    for kind in [modal::DELETE, modal::DUPLICATE] {
        if kind == modal::DUPLICATE {
            a.held_message = Some(Message::AddToPlaylist("p1".into(), vec!["s1".into()]));
        }
        let gray = Color::from_rgb8(0x40, 0x40, 0x40);
        let rgba = render_scaled(
            (600, 400),
            1.0,
            gray,
            container(dialog::modal(&a, "p1", kind)).center(Fill),
        );
        let spilled = (0..400).any(|y| {
            (515..600).any(|x| {
                let p = &rgba[(y * 600 + x) * 4..];
                p[0] != 0x40 || p[1] != 0x40 || p[2] != 0x40
            })
        });
        assert!(!spilled, "confirm modal {kind} spilled outside card");
        let card_rows = (0..400)
            .filter(|&y| rgba[(y * 600 + 100) * 4..][..3] == [0xff, 0xff, 0xff])
            .count();
        assert!(
            card_rows > 220,
            "confirm modal {kind} did not wrap: {card_rows}"
        );
    }

    put(
        &mut a,
        "artist:ar",
        (
            item::<Artist>(json!({"id": "ar", "albumCount": 2})),
            albums(0..2),
        ),
    );
    put(&mut a, "info:ar", item::<Info>(json!({"biography": long})));
    let mut ui = ui((800.0, 700.0), dialog::modal(&a, "ar", modal::ARTIST));
    let (_, bio) = text_with(&mut ui, "W");
    assert!(bio.x + bio.width <= 768.0 && bio.height > 40.0, "{bio:?}");
    drop(ui);

    a.form.name = "Mix".into();
    a.form.description = Some(text_editor::Content::with_text(&long));
    let rgba = render_scaled(
        (620, 400),
        1.0,
        BG,
        container(dialog::modal(&a, "p1", modal::EDIT)).center(Fill),
    );
    let edge_lit = (0..400).any(|y| {
        let p = &rgba[(y * 620 + 610) * 4..];
        p[0] > 0x20 || p[1] > 0x20 || p[2] > 0x20
    });
    assert!(!edge_lit, "edit playlist description spilled outside card");
}

#[test]
fn submenu_picks_wider_side_and_caps_width_on_narrow_window() {
    let mut a = test_app();
    (a.cfg.settings.window, a.cfg.settings.lib_collapsed) = ((800.0, 600.0), true);
    let mut pl = playlist("p1", "c");
    pl.name = "Very Long Playlist Name ".repeat(8);
    put(&mut a, "lib", lib(vec![pl], vec![]));
    let kind = MenuKind::Song(songs("a"), None);
    for (x, expect_right) in [(260.0, true), (340.0, false)] {
        a.menu = Some(Menu {
            x,
            y: 200.0,
            kind: kind.clone(),
            sub: 1,
            ..Default::default()
        });
        let mut ui = window_ui(&a);
        let parent = ui.find("Add to playlist").expect("parent item").bounds();
        let sub = ui.find("New playlist").expect("sub item").bounds();
        if expect_right {
            assert!(
                sub.x >= x + 240.0,
                "sub overlapped parent: {parent:?} {sub:?}"
            );
            assert!(
                sub.x + sub.width <= 800.0 - 8.0,
                "sub clipped right: {sub:?}"
            );
        } else {
            assert!(sub.x >= 8.0, "sub clipped left: {sub:?}");
            assert!(
                sub.x + sub.width <= x + 4.0,
                "sub overlapped parent: {parent:?} {sub:?}"
            );
        }
    }
}

#[test]
fn question_mark_toggles_shortcuts_dialog() {
    use iced::keyboard::key::Code;
    let q = Key::Character("?".into());
    let slash = Physical::Code(Code::Slash);
    let captured = key_event(
        &q,
        slash,
        Modifiers::SHIFT,
        false,
        iced::event::Status::Captured,
    );
    assert!(captured.is_none());
    let msg = key_event(
        &q,
        slash,
        Modifiers::SHIFT,
        false,
        iced::event::Status::Ignored,
    )
    .expect("question mark shortcut");

    let mut a = test_app();
    let _ = a.update(msg.clone());
    assert!(matches!(a.modal, Some((_, modal::SHORTCUTS))));
    let _ = a.update(msg);
    assert!(a.modal.is_none());

    for combo in ["?", "Shift+?", "Shift+/"] {
        let _ = a.update(key(combo));
        assert!(matches!(a.modal, Some((_, modal::SHORTCUTS))), "{combo}");
        let _ = a.update(key(combo));
        assert!(a.modal.is_none(), "{combo}");
    }

    a.modal = Some(("s1".into(), modal::SONG));
    let _ = a.update(key("Shift+/"));
    assert!(matches!(a.modal, Some((_, modal::SONG))));
    a.modal = None;

    a.cfg.settings.keys.insert("shortcuts".into(), "C+H".into());
    let _ = a.update(key("Shift+/"));
    assert!(a.modal.is_none());
}

#[test]
fn modals_clamp_to_small_and_zoomed_viewports() {
    for (win, zoom) in [((900.0, 650.0), 1.5), ((640.0, 480.0), 1.5)] {
        let mut a = test_app();
        (a.cfg.settings.window, a.cfg.settings.zoom) = (win, zoom);
        put_mix(&mut a, "c");
        put(
            &mut a,
            "artist:ar",
            (
                item::<Artist>(json!({"id": "ar", "albumCount": 3})),
                albums(0..3),
            ),
        );
        put(
            &mut a,
            "song:s1",
            json!({"id": "s1", "title": "Song", "artist": "Art"}),
        );
        let (vw, vh) = a.view_size();
        for (id, kind, probe) in [
            ("p", modal::SHORTCUTS, "Keyboard Shortcuts"),
            ("s1", modal::SONG, "Song details"),
            ("ar", modal::ARTIST, "Albums"),
            ("p", modal::EDIT, "Edit details"),
            ("p", modal::DELETE, "Delete from Your Library?"),
            ("p", modal::QUICK, "Navigate"),
        ] {
            let _ = a.update(open_modal(id, kind));
            let mut ui = window_ui(&a);
            let at = ui.find(probe).expect(probe).bounds();
            assert!(
                at.x >= 16.0 && at.x + at.width <= vw - 16.0,
                "{win:?} kind={kind} {at:?} vw={vw}"
            );
            assert!(
                at.y >= 16.0 && at.y + at.height <= vh - 16.0,
                "{win:?} kind={kind} {at:?} vh={vh}"
            );
        }
    }
}

#[test]
fn fullscreen_layout_scales_on_short_narrow_and_keeps_64px_on_desktop() {
    let make = |w, h, zoom| {
        let mut a = test_app();
        (a.cfg.settings.window, a.cfg.settings.zoom, a.full) = ((w, h), zoom, true);
        let mut s = song("s1");
        (s.title, s.album) = ("Track Number 00".into(), "Album Title 0".into());
        a.queue = vec![s].into();
        a
    };
    let big = make(1400.0, 900.0, 1.0);
    let mut ui = window_ui(&big);
    let big_title = ui.find("Track Number 00").expect("desktop title").bounds();
    assert!(
        big_title.height >= 70.0,
        "expected 64px title: {big_title:?}"
    );

    for (w, h, zoom) in [(640.0, 480.0, 1.0), (900.0, 650.0, 1.5)] {
        let a = make(w, h, zoom);
        let mut ui = window_ui(&a);
        let title = ui.find("Track Number 00").expect("full title").bounds();
        assert!(title.height < big_title.height, "{w}x{h} {title:?}");
        let src = ui.find("Album Title 0").expect("source").bounds();
        let glyph = ui
            .find(theme::icon::MUSIC.to_string())
            .expect("cover")
            .bounds();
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
        let cover = cover.expect("cover");
        assert!(
            cover.y - (src.y + src.height) >= 32.0,
            "{w}x{h} src={src:?} cover={cover:?}"
        );
    }
}

#[test]
fn narrow_window_hides_dead_right_strip() {
    let mut a = test_app();
    a.cfg.settings.window = (740.0, 600.0);
    assert!(!a.side_room());
    assert_eq!(a.pane_w(), 740.0 - 24.0 - a.library_width());
    assert_eq!(a.main_w(), a.pane_w());
    let rgba = render_scaled((740, 600), 1.0, PANEL, crate::view::view(&a));
    let px = |x: usize| &rgba[(300 * 740 + x) * 4..][..3];
    assert_eq!(px(735), &[0, 0, 0], "expected 8px right black border");
    assert_eq!(px(720), &[0x12, 0x12, 0x12], "expected main panel at x=720");
    assert_eq!(px(700), &[0x12, 0x12, 0x12], "no black gap at x=700");

    a.cfg.settings.window = (1280.0, 800.0);
    assert!(a.side_room());
    assert_eq!(a.pane_w(), 1280.0 - 24.0 - a.library_width() - 40.0);
}

#[test]
fn search_clear_x_gap_matches_spotify_15px() {
    for w in [1400usize, 2209] {
        let mut a = test_app();
        server_mut(&mut a).user = "u".into();
        (a.cfg.settings.window, a.search.text) = ((w as f32, 900.0), "test".into());
        let rgba = render_scaled(
            (w as u32, TOP_BAR as u32),
            1.0,
            BG,
            container(top_bar(&a)).style(fill(BG, 0.0)),
        );
        let px = |x: usize, y: usize| &rgba[(y * w + x) * 4..][..3];
        let divider = (0..w)
            .find(|&x| px(x, 21) == [0x7c, 0x7c, 0x7c])
            .expect("divider");
        let x_right = (divider.saturating_sub(45)..divider)
            .rfind(|&x| (20..44).any(|y| px(x, y)[0] > 0x30))
            .expect("clear X ink");
        let gap = divider - x_right - 1;
        assert_eq!(
            gap, 15,
            "w={w} divider={divider} x_right={x_right} gap={gap}"
        );
    }
}

#[tokio::test]
async fn broken_and_missing_covers_do_not_spam_toasts_and_toasts_collapse_newlines() {
    let _disk = DISK.lock().await;
    let url = serve_bytes(|head| {
        if head.contains("id=missing") {
            ("404 Not Found", "text/plain", b"not found".to_vec())
        } else if head.contains("id=corrupt") {
            ("200 OK", "image/jpeg", b"\xff\xd8\xff\x00bad".to_vec())
        } else {
            ("500 Internal Server Error", "text/plain", b"boom".to_vec())
        }
    });
    let mut a = server_app(url, false);
    server_mut(&mut a).id = "ux-covers".into();
    let _ = std::fs::remove_dir_all(crate::api::cache_dir("covers").join("ux-covers"));

    for id in ["missing#1", "corrupt#1"] {
        let load = a.want_covers(&[(id.into(), 128)]);
        drain_all(&mut a, load, |a| a.covers.want.is_empty()).await;
        assert!(
            a.toast.is_none(),
            "unexpected toast for {id}: {:?}",
            a.toast
        );
        assert!(a.covers.failed.contains(id), "{id} not marked failed");
    }

    let load = a.want_covers(&[("err500#1".into(), 128)]);
    drain_all(&mut a, load, |a| a.covers.want.is_empty()).await;
    assert!(a.toast.is_some(), "real 500 server error must still toast");

    drop(a.toast("Decode failed.\nBad SOI\n\n"));
    let mut ui = window_ui(&a);
    let (shown, at) = text_with(&mut ui, "Decode failed.");
    assert_eq!(shown, "Decode failed. Bad SOI");
    assert!(at.height < 25.0, "multi-line toast inflated height: {at:?}");
}

#[test]
fn fmt_n_formats_edge_values() {
    assert_eq!(fmt_n(0), "0");
    assert_eq!(fmt_n(7), "7");
    assert_eq!(fmt_n(999), "999");
    assert_eq!(fmt_n(1_000), "1,000");
    assert_eq!(fmt_n(12_345), "12,345");
    assert_eq!(fmt_n(1_000_000), "1,000,000");
    assert_eq!(fmt_n(1_234_567_890), "1,234,567,890");
    assert_eq!(fmt_n(u64::MAX as usize), "18,446,744,073,709,551,615");
}

#[test]
fn replaygain_sanitizes_nan_inf_and_extreme_values() {
    use crate::api::Rg;
    let mut a = test_app();
    let mut s = song("s1");

    a.cfg.settings.rg_clip = false;
    s.rg = Rg::new([Some(1000.0), None, None, None]);
    let g_hi = a.gain(&s);
    assert!(
        g_hi.is_finite() && (g_hi - 10f32.powf(30.0 / 20.0)).abs() < 1e-3,
        "{g_hi}"
    );

    s.rg = Rg::new([Some(-1000.0), None, None, None]);
    let g_lo = a.gain(&s);
    assert!(
        g_lo.is_finite() && (g_lo - 10f32.powf(-30.0 / 20.0)).abs() < 1e-4,
        "{g_lo}"
    );

    a.cfg.settings.rg_clip = true;
    for bad_peak in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        s.rg = Rg::new([Some(1000.0), None, Some(bad_peak), None]);
        assert_eq!(a.gain(&s), 1.0, "peak={bad_peak}");
    }

    for bad_gain in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        s.rg = Rg::new([Some(bad_gain), Some(-6.0), Some(1.0), None]);
        let g = a.gain(&s);
        assert!(
            g.is_finite() && (g - 10f32.powf(-6.0 / 20.0)).abs() < 1e-4,
            "{bad_gain} -> {g}"
        );
    }
    s.rg = Rg::new([Some(f32::NEG_INFINITY), Some(f32::NAN), Some(1.0), None]);
    assert_eq!(a.gain(&s), 1.0);
}

#[test]
fn settings_check_and_window_resize_enforce_finite_window_bounds() {
    let bad = [
        json!({"settings": {"window": [3e38, 3e38], "zoom": 0.8}}),
        json!({"settings": {"window": [100.0, 800.0]}}),
        json!({"settings": {"window": [20000.0, 800.0]}}),
        json!({"settings": {"window": [-500.0, 800.0]}}),
    ];
    for raw in bad {
        let cfg = serde_json::from_value::<Config>(raw).expect("sanitized window");
        assert!(cfg.settings.check().is_ok());
        assert!(config::Settings::WINDOW.contains(&cfg.settings.window.0));
        assert!(config::Settings::WINDOW.contains(&cfg.settings.window.1));
    }
    for bad_pair in [
        (f32::NAN, 800.0),
        (f32::INFINITY, 800.0),
        (800.0, f32::NEG_INFINITY),
    ] {
        let s = config::Settings {
            window: bad_pair,
            ..Default::default()
        };
        assert!(s.check().is_err(), "{bad_pair:?}");
    }
    let mut a = App::default();
    let _ = a.resized(f32::INFINITY, 800.0, false);
    assert!(a.cfg.settings.check().is_ok());
    let _ = a.resized(30000.0, 800.0, false);
    assert!(a.cfg.settings.check().is_ok());
    assert!(a.cfg.settings.window.0 <= 16384.0);
}

#[test]
fn history_remove_and_missing_editor_and_tiny_widths_do_not_panic() {
    let mut h = History::default();
    h.remove("playlist:1");
    assert_eq!(h.routes, ["home"]);
    assert_eq!(h.at, 0);

    let mut h = History::new("playlist:1");
    h.remove("playlist:1");
    assert_eq!(h.routes, ["home"]);
    assert_eq!(h.at, 0);

    let mut h = History {
        routes: vec!["playlist:1".into(), "album:2".into()],
        at: 0,
    };
    h.remove("playlist:1");
    assert_eq!(h.routes, ["home", "album:2"]);
    assert_eq!(h.at, 0);

    let (_, w) = theme::ell_fit("Hello world", -50.0, 14.0, Medium);
    assert!(w >= 0.0, "negative ell_fit width: {w}");

    let mut a = test_app();
    a.cfg.settings.window = (20.0, 20.0);
    a.form.description = None;
    for kind in [
        modal::EDIT,
        modal::QUICK,
        modal::SHORTCUTS,
        modal::ARTIST,
        modal::SONG,
        modal::DELETE,
        99,
    ] {
        let _ = ui((20.0, 20.0), dialog::modal(&a, "p1", kind));
    }

    let _ = later(f32::NAN, Message::Noop);
    let _ = later(f32::INFINITY, Message::Noop);
    let _ = later(-5.0, Message::Noop);

    let (tx, rx) = std::sync::mpsc::channel();
    drop(rx);
    a.power = Some(tx);
    a.playing = true;
    a.cfg.settings.awake = true;
    a.awake = false;
    let _ = a.update(Message::Noop);
    assert!(a.power.is_none());
    assert!(a.awake);
}

#[tokio::test]
async fn volume_release_persists_settings_without_reentrant_update() {
    let _disk = DISK.lock().await;
    let mut a = test_app();
    a.cfg.settings.volume = 0.42;
    let mut ui = window_ui(&a);
    let bar = ui
        .find(theme::icon::VOL1.to_string())
        .expect("speaker")
        .bounds();
    let slider_pt = iced::Point::new(bar.x + bar.width + 40.0, bar.center_y());
    click_at(&mut ui, slider_pt);
    let msgs: Vec<_> = ui.into_messages().collect();
    assert!(!msgs.is_empty());
    let mut tasks = Vec::new();
    for m in msgs {
        tasks.push(a.update(m));
    }
    let combined = Task::batch(tasks);
    assert!(
        into_stream(combined).is_some(),
        "volume release must return a persist task"
    );
}

#[test]
fn zero_duration_rows_and_headers_omit_zero_seconds() {
    let mut a = test_app();
    let zero = with(song("z"), |s| s.duration = 0.0);
    let known = with(song("k"), |s| s.duration = 125.0);

    let album = item::<Album>(
        json!({"id": "al", "name": "Zero", "artist": "Art", "songCount": 2, "duration": 0}),
    );
    put(
        &mut a,
        "album:al",
        (album, vec![zero.clone(), known.clone()]),
    );
    let _ = a.update(Message::Nav("album:al".into()));
    let mut ui = window_ui(&a);
    assert!(ui.find("-:--").is_ok());
    assert!(ui.find("2:05").is_ok());
    assert!(ui.find("0:00").is_err());
    let (facts, _) = text_with(&mut ui, crate::pages::DOT);
    assert!(
        facts.contains("2 songs") && !facts.contains("0 sec"),
        "{facts}"
    );
    drop(ui);

    let pl = with(playlist("p", "v1"), |p| {
        (p.song_count, p.duration) = (1, 0.0)
    });
    put(&mut a, "lib", lib(vec![pl.clone()], vec![zero.clone()]));
    put(&mut a, MIX, (pl, vec![zero.clone()]));
    let _ = a.update(Message::Nav(MIX.into()));
    let mut ui = window_ui(&a);
    assert!(ui.find("-:--").is_ok() && ui.find("0:00").is_err());
    let (facts, _) = text_with(&mut ui, crate::pages::DOT);
    assert!(
        facts.contains("1 song") && !facts.contains("0 sec"),
        "{facts}"
    );
    drop(ui);

    let _ = a.update(Message::Nav("liked".into()));
    let mut ui = window_ui(&a);
    let (facts, _) = text_with(&mut ui, crate::pages::DOT);
    assert!(
        facts.contains("1 song") && !facts.contains("0 sec"),
        "{facts}"
    );
}

#[test]
fn empty_profile_shows_centered_empty_state() {
    let mut a = test_app();
    put(
        &mut a,
        "profile",
        (Vec::<Artist>::new(), Vec::<Song>::new()),
    );
    let _ = a.update(Message::Nav("profile".into()));
    let mut ui = window_ui(&a);
    assert!(ui.find("Your profile is empty").is_ok());
    assert!(ui.find("Play songs or make a playlist public.").is_ok());
    let at = ui.find("Find songs").expect("Find songs").bounds().center();
    click_at(&mut ui, at);
    ui.into_messages().for_each(|m| drop(a.update(m)));
    assert_eq!(a.route, "search");

    let mut pl = playlist("p", "v1");
    pl.public = true;
    put(&mut a, "lib", lib(vec![pl], vec![]));
    let _ = a.update(Message::Nav("profile".into()));
    let mut ui = window_ui(&a);
    assert!(ui.find("Your profile is empty").is_err());
    assert!(ui.find("Public Playlists").is_ok());
}
