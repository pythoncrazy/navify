use super::*;

#[tokio::test]
async fn quit_stops_audio_and_exits_without_the_timeout() {
    use iced::keyboard::key::Code;
    let _input = INPUT.lock().await;
    let _disk = DISK.lock().await;
    for login in [true, false] {
        let mut a = App::new(Config::default());
        if !login {
            a.session = test_app().session;
            let _ = a.update(key("C+K"));
            assert!(a.modal.is_some());
        }
        a.window.id = Some(window::Id::unique());
        (a.cfg.settings.tray, a.tray_host) = (true, true);
        let msg = key_event(
            &Key::Character("q".into()),
            Physical::Code(Code::KeyQ),
            Modifiers::COMMAND,
            false,
            iced::event::Status::Ignored,
        );
        assert!(a.player.is_some());
        let actions = into_stream(a.update(msg.expect("a shortcut"))).expect("quit");
        assert!(a.player.is_none() && !a.window.in_tray);
        let exit = actions.any(|action| async move { matches!(action, Action::Exit) });
        assert!(
            tokio::time::timeout(Duration::from_secs(1), exit)
                .await
                .expect("prompt exit")
        );
    }
}

#[test]
fn full_screen_needs_a_song_and_ignores_key_repeat() {
    let mut a = test_app();
    let _ = a.update(key("F11"));
    assert!(!a.full);
    a.queue = songs("a").into();
    send(&mut a, [key("F11"), Message::Key("F11".into(), true)]);
    assert!(a.full);
    let _ = a.update(key("F11"));
    assert!(!a.full);
}

#[tokio::test]
async fn navigation_clears_page_controls_and_keeps_sidebar_hover() {
    let mut a = player_app();
    let nav = |route: &str| Message::Nav(route.into());
    send(
        &mut a,
        [
            nav("settings"),
            crate::app::with(App::library_menu, "liked".into()),
        ],
    );
    assert!(a.menu.is_none());
    a.search.songs = Some("x".into());
    let _ = a.update(Message::MenuClose);
    assert!(a.search.songs.is_none());
    let _ = a.update(Message::Panel(panel::ADD));
    a.search.songs = Some("y".into());
    let _ = a.update(Message::Panel(panel::ADD));
    assert!(a.panel == 0 && a.search.songs.is_none());
    a.selection.at = Some(("settings".into(), 1));
    let _ = a.update(star(SONG, &["a"], true));
    assert_eq!(a.selection.at, Some(("settings".into(), 1)));
    a.full = true;
    let _ = a.update(nav("liked"));
    assert!(!a.full && a.route == "liked");
    a.selection.at = Some(("liked".into(), 0));
    let _ = a.update(star(SONG, &["a"], false));
    assert!(a.selection.at.is_none());
    assert!(matches!(crate::view::go("album", ""), Message::Noop));
    put(&mut a, MIX, "Failed".to_string());
    put_mix(&mut a, "");
    a.hover = Some("lib:playlist:p".into());
    let _ = a.update(nav(MIX));
    assert!(a.pages.seed.as_ref().is_some_and(|(k, _)| k == MIX));
    assert_eq!(a.hover.as_deref(), Some("lib:playlist:p"));
    a.hover = Some("playlist:p#0".into());
    let _ = a.update(nav("liked"));
    assert!(a.hover.is_none());
    (a.full, a.panel, a.search.library) = (true, panel::QUEUE, Some("a".into()));
    let _ = a.update(Message::LogOut);
    assert!(!a.full && a.panel == 0 && a.search.library.is_none());
}

#[test]
fn the_now_playing_panel_loads_the_new_song_after_full_screen() {
    let mut a = test_app();
    let by = |id| with(song(id), |v| v.artist_id = "ar".into());
    (a.queue, a.panel) = (vec![by("a"), by("b")].into(), panel::PLAYING);
    let _ = a.set_full(true);
    let _ = a.update(Message::Next(true));
    assert!(!a.pages.is_loading("lyrics:b"));
    let _ = a.update(Message::MenuClose);
    assert!(!a.full && a.pages.is_loading("lyrics:b") && a.pages.is_loading("info:ar"));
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
    let song = with(song("a"), |v| v.album = "Album A".into());
    (a.queue, a.full) = (vec![song].into(), true);
    assert!(window_ui(&a).find("Album A").is_ok());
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
    assert!(!a.full && a.pages.is_loading("lyrics:b"));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_window_shows_when_the_tray_host_stops() {
    let mut a = App::default();
    (a.cfg.settings.tray, a.tray_host) = (true, true);
    send(&mut a, [Message::ShowWindow, task(App::close_window)]);
    assert!(a.hidden);
    send(&mut a, [task(|a| a.tray_host_changed(false))]);
    assert!(!a.hidden && !a.tray_host);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn start_minimized_waits_for_the_tray_host_reply() {
    let mut a = App::default();
    a.cfg.settings.tray = true;
    (a.window.id, a.window.stays, a.window.start_min, a.hidden) =
        (Some(window::Id::unique()), true, true, true);
    let _ = a.tray_host_changed(true);
    assert!(a.tray_host && a.hidden && a.window.in_tray && !a.window.start_min);

    let mut b = App::default();
    b.cfg.settings.tray = true;
    (b.window.id, b.window.stays, b.window.start_min, b.hidden) =
        (Some(window::Id::unique()), true, true, true);
    let _ = b.tray_host_changed(false);
    assert!(!b.tray_host && b.hidden && !b.window.in_tray && !b.window.start_min);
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
        [
            Message::Window(old, resize),
            task(move |a| a.minimized(old)),
        ],
    );
    assert_eq!(a.view_size(), size);
    assert!(!a.hidden);
}

#[test]
fn the_full_screen_cover_stays_square_in_a_small_window() {
    let mut a = small_app(1.5);
    (a.queue, a.full) = (songs("a").into(), true);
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
    (a.queue, a.full) = (songs("a").into(), true);
    a.source.name = "Words of a long playlist name ".repeat(12);
    let mut ui = window_ui(&a);
    let (_, at) = text_with(&mut ui, "Words");
    assert!(at.height < 2.0 * 14.0, "{at:?}");
}

#[tokio::test]
async fn full_screen_ends_when_the_window_manager_ends_it() {
    use iced_test::runtime::window::Action as W;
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
async fn a_resize_reply_from_a_closed_window_cannot_end_full_screen() {
    use iced_test::runtime::window::Action as W;
    let mut a = App::default();
    let id = window::Id::unique();
    a.window.id = Some(id);
    let _ = a.set_full(true);
    let resize = window::Event::Resized(iced::Size::new(1600.0, 900.0));
    let mut actions = into_stream(a.update(Message::Window(id, resize))).expect("resize");
    a.window.id = Some(window::Id::unique());
    while let Some(action) = actions.next().await {
        match action {
            Action::Window(W::GetMode(_, reply)) => drop(reply.send(window::Mode::Windowed)),
            Action::Window(W::GetMaximized(_, reply)) => drop(reply.send(false)),
            Action::Output(m) => drop(a.update(m)),
            _ => {}
        }
    }
    assert!(a.full);
    assert_eq!(a.cfg.settings.window, (1280.0, 800.0));
}

#[tokio::test]
async fn a_late_mode_reply_cannot_end_a_new_full_screen_and_full_screen_clears_hover() {
    use iced_test::runtime::window::Action as W;
    let mut a = App::default();
    let id = window::Id::unique();
    (a.window.id, a.hover) = (Some(id), Some("q1".into()));
    let _ = a.set_full(true);
    assert!(a.hover.is_none());
    let resize = window::Event::Resized(iced::Size::new(1280.0, 800.0));
    let mut actions = into_stream(a.update(Message::Window(id, resize))).expect("resize");
    let _ = a.set_full(false);
    let _ = a.set_full(true);
    while let Some(action) = actions.next().await {
        match action {
            Action::Window(W::GetMode(_, reply)) => drop(reply.send(window::Mode::Windowed)),
            Action::Window(W::GetMaximized(_, reply)) => drop(reply.send(false)),
            Action::Output(m) => drop(a.update(m)),
            _ => {}
        }
    }
    assert!(a.full);
}

#[tokio::test]
async fn a_late_reply_for_an_old_window_size_does_not_change_the_size() {
    use iced_test::runtime::window::Action as W;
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

#[test]
fn a_hidden_now_playing_panel_loads_the_artist_info_when_it_shows() {
    let mut a = test_app();
    let by = |id| with(song(id), |v| v.artist_id = "ar".into());
    (a.queue, a.panel) = (vec![by("a"), by("b")].into(), panel::PLAYING);
    let _ = a.resized(500.0, 800.0, false);
    let _ = a.update(Message::Next(true));
    assert!(a.side() == 0 && !a.pages.is_loading("info:ar"));
    assert!(!a.pages.is_loading("lyrics:b"));
    let _ = a.update(task(|a| a.resized(1600.0, 900.0, false)));
    assert!(a.side() == panel::PLAYING && a.pages.is_loading("info:ar"));
    assert!(a.pages.is_loading("lyrics:b"));
}

#[test]
fn a_resize_event_updates_the_view_size_at_once() {
    let mut a = App::default();
    let id = window::Id::unique();
    a.window.id = Some(id);
    a.cfg.settings.window = (1280.0, 800.0);
    let resize = window::Event::Resized(iced::Size::new(1000.0, 700.0));
    let _ = a.update(Message::Window(id, resize));
    assert_eq!(a.view_size(), (1000.0, 700.0));
    assert_eq!(a.cfg.settings.window, (1280.0, 800.0));
    let tiny = window::Event::Resized(iced::Size::new(0.0, 0.0));
    let _ = a.update(Message::Window(id, tiny));
    assert_eq!(a.view_size(), (1000.0, 700.0));
}

#[tokio::test]
async fn rapid_resize_events_debounce_window_queries_and_settle_cleanly() {
    use iced_test::runtime::window::Action as W;
    let mut a = App::default();
    let id = window::Id::unique();
    a.window.id = Some(id);
    let mut last = None;
    for width in [920.0, 960.0, 1040.0, 1200.0] {
        let resize = window::Event::Resized(iced::Size::new(width, 720.0));
        last = into_stream(a.update(Message::Window(id, resize)));
        assert!(a.window.resizing);
        assert_eq!(a.view_size(), (width, 720.0));
    }
    let mut queries = 0;
    let mut actions = last.expect("a settle task");
    while let Some(action) = actions.next().await {
        match action {
            Action::Window(W::GetMaximized(_, reply)) => {
                queries += 1;
                let _ = reply.send(false);
            }
            Action::Output(m) => drop(a.update(m)),
            _ => {}
        }
    }
    assert_eq!(queries, 1);
    assert!(!a.window.resizing);
    assert_eq!(a.cfg.settings.window, (1200.0, 720.0));
}

#[tokio::test]
async fn open_passes_maximized_setting_and_show_window_guards_fullscreen() {
    use iced_test::runtime::window::Action as W;
    for minimize in [false, true] {
        let mut a = App::default();
        a.cfg.settings.maximized = true;
        let mut actions = into_stream(a.open(minimize)).expect("an open task");
        let mut opened_max = None;
        while let Some(action) = actions.next().await {
            if let Action::Window(W::Open(_, settings, reply)) = action {
                opened_max = Some(settings.maximized);
                let _ = reply.send(window::Id::unique());
                break;
            }
        }
        assert_eq!(opened_max, Some(!minimize), "minimize={minimize}");
    }

    let mut a = App::default();
    let id = window::Id::unique();
    (
        a.window.id,
        a.window.stays,
        a.full,
        a.cfg.settings.maximized,
    ) = (Some(id), true, true, true);
    let mut actions = into_stream(a.show_window()).expect("show task");
    while let Some(action) = actions.next().await {
        assert!(
            !matches!(
                action,
                Action::Window(W::Maximize(_, true) | W::SetMode(_, window::Mode::Windowed))
            ),
            "fullscreen show_window must not maximize or leave fullscreen"
        );
    }

    #[cfg(target_os = "linux")]
    {
        let mut b = App::default();
        let id = window::Id::unique();
        (
            b.window.id,
            b.window.stays,
            b.window.focused,
            b.window.start_min,
        ) = (Some(id), false, true, true);
        let mut actions = into_stream(b.show_window()).expect("show task");
        let mut windowed = false;
        while let Some(action) = actions.next().await {
            if matches!(
                action,
                Action::Window(W::SetMode(_, window::Mode::Windowed))
            ) {
                windowed = true;
            }
        }
        assert!(windowed && !b.window.start_min);

        let mut c = App::default();
        let old_id = window::Id::unique();
        (c.window.id, c.window.stays, c.hidden) = (Some(old_id), false, true);
        let mut actions = into_stream(c.show_window()).expect("recreate task");
        let (mut closed, mut opened) = (false, false);
        while let Some(action) = actions.next().await {
            match action {
                Action::Window(W::Close(closed_id)) if closed_id == old_id => closed = true,
                Action::Window(W::Open(_, _, reply)) => {
                    opened = true;
                    let _ = reply.send(window::Id::unique());
                    break;
                }
                _ => {}
            }
        }
        assert!(closed && opened && c.window.id != Some(old_id) && !c.hidden);

        let mut d = App::default();
        (d.cfg.settings.tray, d.window.start_min, d.hidden) = (true, true, true);
        assert!(d.tray_host_changed(true).is_none());
        assert!(d.window.id.is_none() && d.hidden && d.window.in_tray && !d.window.start_min);
        let _ = d.show_window();
        assert!(d.window.id.is_some() && !d.hidden && !d.window.in_tray);

        let mut e = App::default();
        (e.cfg.settings.tray, e.window.start_min, e.hidden) = (true, true, true);
        assert!(e.tray_host_changed(false).is_some());
        assert!(e.window.id.is_some() && !e.window.in_tray && !e.window.start_min);
    }
}

#[tokio::test]
async fn zoom_change_updates_newest_size_for_future_resizes() {
    use iced_test::runtime::window::Action as W;
    let mut a = App::default();
    let id = window::Id::unique();
    a.window.id = Some(id);
    let resize = window::Event::Resized(iced::Size::new(1280.0, 800.0));
    let mut actions = into_stream(a.update(Message::Window(id, resize))).expect("resize task");
    while let Some(action) = actions.next().await {
        match action {
            Action::Window(W::GetMaximized(_, reply)) => drop(reply.send(false)),
            Action::Output(m) => drop(a.update(m)),
            _ => {}
        }
    }
    assert_eq!(a.view_size(), (1280.0, 800.0));
    let _ = a.update(set(|s, z| s.zoom = z, 1.25));
    assert_eq!(a.view_size(), (1024.0, 640.0));
    let _ = a.update(Message::Window(
        id,
        window::Event::Resized(iced::Size::new(1280.0, 800.0)),
    ));
    assert_eq!(a.view_size(), (1280.0, 800.0));
}

#[test]
fn unfocused_only_schedules_minimize_check_when_min_tray_host_and_platform_support_it() {
    let id = window::Id::unique();
    for (min_tray, tray_host, stays, expected) in [
        (false, false, true, false),
        (false, true, true, false),
        (true, false, true, false),
        (true, true, true, true),
        (true, true, false, !cfg!(target_os = "linux")),
    ] {
        let mut a = App::default();
        (
            a.window.id,
            a.window.stays,
            a.cfg.settings.min_tray,
            a.tray_host,
        ) = (Some(id), stays, min_tray, tray_host);
        let eff = a.window_event(id, window::Event::Unfocused);
        assert_eq!(eff.is_some(), expected, "{min_tray} {tray_host} {stays}");
    }
}

#[test]
fn history_and_scrolls_stay_bounded_and_keep_active_routes() {
    let mut a = test_app();
    for i in 0..320 {
        let route = format!("album:a{i}");
        let _ = a.nav(route);
        let _ = a.scrolled((i + 1) as f32 * 10.0, 600.0);
    }
    assert_eq!(a.history.routes.len(), MAX_HISTORY);
    assert_eq!(a.history.at, MAX_HISTORY - 1);
    assert_eq!(a.route, "album:a319");
    assert!(a.scrolls.len() <= MAX_SCROLLS);
    assert_eq!(a.scrolls.get("album:a319").map(|s| s.0), Some(3200.0));
    assert!(!a.scrolls.contains_key("album:a0"));
    for i in 0..300 {
        a.save_scroll(format!("search:q{i}"), (10.0, 600.0));
    }
    assert!(a.scrolls.len() <= MAX_SCROLLS);
    assert!(a.scrolls.contains_key("album:a319"));
}

#[tokio::test]
async fn hide_trims_off_screen_covers_to_idle_cap() {
    let mut a = test_app();
    (a.window.id, a.window.stays) = (Some(window::Id::unique()), true);
    a.covers.shown = vec![("shown#1".into(), 300)];
    a.covers.insert("shown#1".into(), 300, cover(200 << 10));
    for i in 0..6 {
        a.covers.insert(format!("off{i}"), 300, cover(512 << 10));
    }
    assert!(a.covers.bytes() > COVER_IDLE_CAP);
    let _ = a.hide();
    assert!(a.covers.bytes() <= COVER_IDLE_CAP);
    assert!(a.covers.get("shown#1", 300).is_some());
}
