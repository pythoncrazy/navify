use super::*;

#[test]
fn replies_apply_once_and_only_to_the_original_session() {
    let mut app = test_app();
    let session = app.session.clone().expect("a session");
    let change = |a: &mut App| {
        a.queue.index += 1;
        None
    };
    let done = reply(session.guard(), change);
    let _ = app.handle(done.clone());
    let _ = app.handle(done);
    assert_eq!(app.queue.index, 1);
    let late = reply(session.guard(), change);
    app.session = Some(Session::new(session.server));
    let _ = app.handle(late);
    assert_eq!(app.queue.index, 1);
}

#[test]
fn renewal_keeps_other_queries_with_the_same_prefix() {
    let mut a = test_app();
    a.pages
        .pending
        .extend(["search:abc#100".into(), "search:abc#1#0".into()]);
    let _ = a.renew_session("search:abc".into(), Instant::now());
    assert!(!a.pages.pending.contains("search:abc#100"));
    assert!(a.pages.is_loading("search:abc#1"));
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
async fn an_expired_session_during_play_causes_a_new_login() {
    let url = serve(|_| ("401 Unauthorized", String::new()));
    let mut a = server_app(url, true);
    a.route = "songs:frequent".into();
    let then = |_: &mut App, _, _| None;
    let t = a.load_songs(a.route.clone(), true, false, "Could not play.", then);
    drain(&mut a, t, |a| a.toast.is_some()).await;
    assert_eq!(a.renewal.keys, ["songs:frequent"]);
    let toast = a.toast.map(|(_, text)| text);
    assert_eq!(
        toast.as_deref(),
        Some("Could not play. The server session expired.")
    );
}

#[tokio::test]
async fn a_late_expired_reply_after_a_failed_login_causes_no_new_login() {
    let mut a = server_app(serve(|_| ("200 OK", String::new())), false);
    assert!(
        a.renew_session("songs:frequent".into(), Instant::now())
            .is_some()
    );
    assert!(a.renewal.keys.is_empty() && a.pages.is_loading("songs:frequent"));
}

#[tokio::test]
async fn a_late_expired_reply_after_a_new_login_keeps_the_native_api() {
    let mut a = server_app(serve(|_| ("200 OK", String::new())), true);
    let sent = Instant::now() - Duration::from_millis(1);
    a.renewal.last = Some(Instant::now());
    let t = a.renew_session("lib".into(), sent);
    assert!(a.pages.is_loading("lib"), "{:?}", a.pages.pending);
    drop(t);
    assert!(a.session.as_ref().is_some_and(|s| s.server.native) && a.toast.is_none());
}

#[tokio::test]
async fn the_active_server_keeps_its_new_token() {
    let mut a = server_app(String::new(), true);
    let session = a.session.as_mut().expect("a session");
    a.cfg.servers = vec![session.server.clone()];
    session.renew(Server {
        jwt: "new".into(),
        ..session.server.clone()
    });
    let _ = a.update(use_server("x"));
    assert_eq!(a.session.expect("a session").jwt(), "new");
}

#[tokio::test]
async fn a_dropped_task_does_not_start_its_blocking_work() {
    let (tx, rx) = std::sync::mpsc::channel();
    drop(off(move || tx.send(())));
    assert!(rx.recv().is_err());
}

#[tokio::test]
async fn a_server_change_keeps_shuffle_and_repeat() {
    let mut a = test_app();
    a.cfg.servers = vec![server(&a)];
    (a.queue, a.queue.shuffle, a.cfg.settings.repeat) = (songs("ab").into(), Some(vec![1, 0]), 1);
    let _ = a.update(use_server("x"));
    assert!(a.queue.is_empty() && a.queue.shuffle == Some(Vec::new()));
    assert!(a.cfg.settings.shuffle && a.cfg.settings.repeat == 1);
}

#[tokio::test]
async fn a_new_server_shows_an_error_that_the_old_server_showed() {
    let mut a = test_app();
    a.cfg.servers = vec![server(&a)];
    let error = "Could not connect to the server.".to_string();
    let fail = |a: &mut App| drop(a.page_loaded("lib".into(), 0, Err(error.clone())));
    fail(&mut a);
    assert!(a.toast.take().is_some());
    let _ = a.update(use_server("x"));
    a.toast = None;
    fail(&mut a);
    assert!(a.toast.is_some());
}

#[test]
fn a_user_name_in_another_case_owns_its_playlists() {
    let server = Server {
        user: "Admin".into(),
        ..Default::default()
    };
    let a = App {
        session: Some(Session::new(server)),
        ..Default::default()
    };
    let mine = with(playlist("p", ""), |v| v.owner = "admin".into());
    let other = with(playlist("q", ""), |v| v.owner = "bob".into());
    assert!(a.owns(&mine) && !a.owns(&other));
}

#[tokio::test]
async fn log_out_clears_the_play_state() {
    let mut a = test_app();
    let mut songs = songs("abc");
    for song in &mut songs {
        (song.duration, song.play_count) = (0.5, 4);
    }
    for _ in 0..2 {
        let _ = a.update(Message::Play(songs.clone(), 1, "t".into(), 0.0));
        tokio::time::sleep(Duration::from_millis(300)).await;
        let _ = a.update(Message::Toggle);
    }
    assert!(!a.pages.is_loading("lyrics:b"));
    let _ = a.update(Message::Panel(panel::PLAYING));
    assert!(a.pages.is_loading("lyrics:b"));
    assert_eq!(a.edits.plays.get("b"), Some(&6));
    (a.source.page, a.queue_drag) = ("album:a1".into(), Some((1, 2)));
    let _ = a.clear_queue();
    assert!(a.source.page.is_empty() && a.source.name.is_empty() && a.queue_drag.is_none());
    let _ = a.update(task(App::toggle_shuffle));
    a.edits.stars[SONG].insert("a".into(), true);
    let _ = a.update(Message::LogOut);
    assert!(
        a.queue.is_empty() && a.queue.shuffle == Some(Vec::new()) && a.edits.stars[SONG].is_empty()
    );
    assert!(a.edits.plays.is_empty());
    assert!(a.current_song().is_none() && a.route == "login");
    let _ = a.update(key("C+,"));
    assert_eq!(a.route, "login");
}

#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn forget_with_no_credential_store_is_no_error() {
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent") };
    let forgot = config::forget("x");
    assert!(forgot.is_ok(), "{forgot:?}");
}

#[tokio::test]
async fn a_late_login_reply_after_a_new_submit_is_dropped() {
    let mut a = test_app();
    (a.login.url, a.login.user) = ("http://127.0.0.1:9".into(), "u".into());
    let first = a.submit_login();
    a.login.busy = false;
    let _second = a.submit_login();
    drain(&mut a, first, |_| false).await;
    assert!(
        a.login.busy && a.login.error.is_empty(),
        "{}",
        a.login.error
    );
}

#[tokio::test]
async fn a_login_ignores_the_spaces_around_the_username() {
    let url = serve(|head| {
        let status = either(head.contains("&u=u&"), "ok", "failed");
        subsonic(json!({"status": status, "error": {"code": 40}}))
    });
    let session = Session::login(&url, " u ", "").await.expect("a login");
    assert_eq!(session.server.user, "u");
}

#[tokio::test]
async fn a_saved_server_clears_the_login_form() {
    let mut a = test_app();
    a.cfg.servers = vec![a.session.take().expect("a session").server];
    a.login = Login {
        pass: "secret".into(),
        error: "The server reported error 40: Wrong username or password.".into(),
        ..Default::default()
    };
    send(&mut a, [use_server("x"), Message::LogOut]);
    assert!(a.login.pass.is_empty() && a.login.error.is_empty());
}

#[tokio::test]
async fn a_new_server_shows_the_top_of_the_library() {
    let mut a = test_app();
    a.cfg.servers = vec![server(&a)];
    a.lib_scroll.set(5000.0);
    let _ = a.update(use_server("x"));
    assert_eq!(a.lib_scroll.get(), 0.0);
}

#[tokio::test]
async fn a_song_on_a_new_server_gets_its_own_scrobble_state() {
    let mut a = test_app();
    a.cfg.settings.scrobble = true;
    let long = with(song("a"), |v| v.duration = 600.0);
    let _ = a.update(play(vec![long.clone()]));
    a.listening.heard = 250.0;
    drop(a.listen(true));
    assert!(a.listening.sent);
    let server = server(&a);
    let other = Server {
        id: "y".into(),
        user: "other".into(),
        ..server.clone()
    };
    a.cfg.servers = vec![server, other];
    let _ = a.update(use_server("y"));
    (a.queue, a.position) = (vec![long].into(), 100.0);
    let _ = a.update(Message::Toggle);
    assert!(a.playing && !a.listening.sent && a.listening.heard < 1.0);
}

#[tokio::test]
async fn the_user_menu_names_the_user_of_each_other_server() {
    let mut a = test_app();
    let server = |id: &str, user: &str| Server {
        id: id.into(),
        name: "m".into(),
        user: user.into(),
        ..Default::default()
    };
    a.cfg.servers = vec![server("x", "me"), server("a", "al"), server("b", "bo")];
    a.cfg.active = Some("x".into());
    let menu = Menu::default();
    let mut ui = ui(
        window::Settings::default().size,
        crate::pages::menu(&a, &menu, 0, f32::INFINITY).0,
    );
    for user in ["al", "bo"] {
        let label = format!("Switch to {user} on m");
        ui.find(label.as_str())
            .expect("a menu item for each server");
    }
}

#[tokio::test]
async fn a_maximized_window_keeps_its_size_after_a_server_change() {
    let mut a = test_app();
    a.cfg.servers = vec![server(&a)];
    (a.cfg.settings.window, a.cfg.settings.maximized) = ((1280.0, 800.0), true);
    a.window.size = Some((2560.0, 1400.0));
    let _ = a.update(use_server("x"));
    assert_eq!(a.window.size, Some((2560.0, 1400.0)));
}

#[tokio::test]
async fn an_empty_queue_save_on_a_server_that_needs_a_song_shows_no_error() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let url = serve(move |head| {
        let line = head.lines().next().unwrap_or_default().to_string();
        let refused = !line.contains("&id=");
        log.lock().expect("a log").push(line);
        let error = json!({"code": 10, "message": "please provide some `id` parameters"});
        let reply = match refused {
            true => json!({"subsonic-response": {"status": "failed", "error": error}}),
            false => json!({"subsonic-response": {"status": "ok"}}),
        };
        ("200 OK", reply.to_string())
    });
    let mut a = server_app(url, false);
    (a.cfg.settings.queue_sync, a.saving.dirty) = (true, true);
    let t = a.save_queue();
    drain(&mut a, t, |_| false).await;
    assert!(a.toast.is_none() && !a.saving.dirty, "{:?}", a.toast);
    let asked = asked.lock().expect("a log");
    assert!(
        asked.len() == 1 && !asked[0].contains("current"),
        "{asked:?}"
    );
}

#[tokio::test]
async fn a_login_with_the_api_path_in_the_address_reaches_the_server() {
    let url = serve(|head| match head.starts_with("GET /rest/ping?") {
        true => subsonic(json!({"status": "ok"})),
        false => ("404 Not Found", String::new()),
    });
    for path in ["/rest", "/rest/", "/rest/ping.view?u=me"] {
        let address = format!("{url}{path}");
        let s = Session::login(&address, "me", "pw").await.expect("a login");
        assert_eq!(s.server.url, url, "{address}");
    }
}

#[tokio::test]
async fn an_unknown_server_keeps_the_active_server() {
    let mut a = test_app();
    a.cfg.servers = vec![server(&a)];
    a.cfg.active = Some("x".into());
    let _ = a.update(use_server("gone"));
    assert_eq!(a.cfg.active.as_deref(), Some("x"));
}

#[test]
fn a_long_server_address_stays_clear_of_the_log_out_button() {
    let mut a = test_app();
    let server = Server {
        id: "x".into(),
        name: "Music server of the family in the house at the lake".into(),
        url: "https://music.a-very-long-host-name-for-a-server.example.com:4533".into(),
        user: "listener".into(),
        ..Default::default()
    };
    (a.cfg.servers, a.cfg.active) = (vec![server], Some("x".into()));
    a.cfg.settings.window = (800.0, 600.0);
    a.route = "settings".into();
    let mut ui = window_ui(&a);
    let (_, address) = text_with(&mut ui, "listener");
    let buttons = texts(&mut ui, |text| text == "Log out");
    let near = |at: &iced::Rectangle| (at.y - address.y).abs() < 40.0;
    let log_out = buttons.iter().find(|(_, at)| near(at));
    let (_, log_out) = log_out.expect("a Log out button");
    for (start, weight) in [("Music server", Medium), ("listener", Normal)] {
        let (content, text) = text_with(&mut ui, start);
        let right = text.x + width(&content, 14.0, weight);
        assert!(
            right <= log_out.x - 16.0 && text.height < 20.0,
            "{content} {text:?}"
        );
    }
}

#[test]
fn account_url_accepts_only_http_and_https_addresses() {
    assert_eq!(
        account_url("http://127.0.0.1:4533/a&b|c^d%20(e)"),
        Some("http://127.0.0.1:4533/a&b|c%5Ed%20(e)".into())
    );
    assert_eq!(
        account_url("HTTPS://music.example.com/a b\"c#\"d"),
        Some("https://music.example.com/a%20b%22c#%22d".into())
    );
    for bad in [
        "",
        "http://",
        "http://:80",
        "mailto:a@b",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "ftp://example.com",
        "-a Calculator",
        "https://example.com\ncalc",
        "https://example.com\tfoo",
    ] {
        assert_eq!(account_url(bad), None, "{bad}");
    }
    let mut a = server_app("file:///etc/passwd".into(), false);
    let _ = a.open_account();
    assert_eq!(
        a.toast.as_ref().map(|t| t.1.as_str()),
        Some("Could not open the browser. The server address is not valid.")
    );
}

#[tokio::test]
async fn log_out_clears_server_view_state() {
    let mut a = test_app();
    a.artist.popular_all = true;
    a.artist.chip = 2;
    a.artist.reversed = true;
    a.artist.by_name = true;
    a.lib_filter = 3;
    a.playlist_sort = 2;
    a.recent_tab = true;
    let _ = a.update(Message::LogOut);
    assert!(
        !a.artist.popular_all
            && a.artist.chip == 0
            && !a.artist.reversed
            && !a.artist.by_name
            && a.lib_filter == 0
            && a.playlist_sort == 0
            && !a.recent_tab
    );
}

#[tokio::test]
async fn an_invalid_server_url_returns_an_error_without_panicking() {
    let s = Session::new(Server {
        id: "bad-url".into(),
        url: String::new(),
        ..Default::default()
    });
    assert!(s.playlists().await.is_err());
    assert!(s.cover("al1", 128).await.is_err());
    assert_eq!(s.stream_url(&song("s1"), None, 0).0, "");
}

#[tokio::test]
async fn login_captures_redirect_base_url_for_ping_view() {
    let target = serve(|head| {
        assert!(head.starts_with("GET /sub/rest/ping.view?"), "{head}");
        subsonic(json!({"status": "ok"}))
    });
    let dest = target.clone();
    let origin = TcpListener::bind("127.0.0.1:0").expect("bind");
    let origin_url = format!("http://{}", origin.local_addr().expect("address"));
    std::thread::spawn(move || {
        for client in origin.incoming() {
            let (mut client, dest) = (client.expect("client"), dest.clone());
            std::thread::spawn(move || {
                let mut head = [0; 4096];
                let n = client.read(&mut head).expect("request");
                let req = String::from_utf8_lossy(&head[..n]);
                let line = req.lines().next().unwrap_or_default();
                let path = line.split_whitespace().nth(1).unwrap_or_default();
                let query = path.split_once('?').map_or("", |(_, q)| q);
                let loc = format!("{dest}/sub/rest/ping.view?{query}");
                let reply =
                    format!("HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\n\r\n");
                client.write_all(reply.as_bytes()).expect("reply");
            });
        }
    });
    let session = Session::login(&origin_url, "me", "pw")
        .await
        .expect("a login");
    assert_eq!(session.server.url, format!("{target}/sub"));
}

#[tokio::test]
async fn fresh_login_without_remember_skips_keyring_forget() {
    let url = serve(|_| subsonic(json!({"status": "ok"})));
    let run = |existing: Option<Server>| {
        let url = url.clone();
        async move {
            let mut a = App::default();
            if let Some(s) = existing {
                a.cfg.servers.push(s);
            }
            (a.login.url, a.login.user, a.login.pass, a.login.remember) =
                (url, "me".into(), "pw".into(), false);
            let task = a.submit_login().expect("login task");
            let mut stream = into_stream(task).expect("stream");
            let msg = loop {
                if let Some(Action::Output(m)) = stream.next().await {
                    break m;
                }
            };
            let units = a.handle(msg).map_or(0, |t| t.units());
            (a.cfg.active, units)
        }
    };
    let (fresh_id, fresh_units) = run(None).await;
    assert!(fresh_id.is_some());
    let saved = Server {
        id: "saved-id".into(),
        url: url.clone(),
        user: "me".into(),
        ..Default::default()
    };
    let (relogin_id, relogin_units) = run(Some(saved)).await;
    assert_eq!(relogin_id.as_deref(), Some("saved-id"));
    assert_eq!(relogin_units, fresh_units + 1);
}
