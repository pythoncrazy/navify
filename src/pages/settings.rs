use super::*;
use iced::widget::column;

pub(super) fn pick<'a, T: Clone + Send + Sync + 'static>(
    opts: impl IntoIterator<Item = (T, impl Into<String>)>,
    cur: impl PartialEq<T>,
    f: fn(&mut Settings, T),
) -> El<'a> {
    let opts: Vec<(T, String)> = opts.into_iter().map(|(v, l)| (v, l.into())).collect();
    let on = opts.iter().find(|o| cur == o.0).map(|o| o.1.clone());
    let labels: Vec<String> = opts.iter().map(|o| o.1.clone()).collect();
    let find = move |l: String| opts.iter().find(|o| o.1 == l).expect("an option").0.clone();
    let p = pick_list(labels, on, move |l| set(f, find(l)));
    let p = p.placeholder("The saved value is not available");
    let p = p.text_size(14).padding(Padding::from([7, 12]).left(16));
    let p = p.handle(pick_list::Handle::Static(pick_list::Icon {
        font: theme::LUCIDE,
        code_point: i::DOWN,
        size: Some(16.into()),
        line_height: Default::default(),
        shaping: Default::default(),
    }));
    let p = p.width(271).style(theme::pick(false));
    p.menu_style(theme::pick_menu).into()
}

pub(super) fn devices(app: &App) -> Vec<(String, String)> {
    let found = app.data::<Vec<(String, String)>>("devices");
    let found = found.into_iter().flatten().cloned();
    std::iter::once((String::new(), "System default".into()))
        .chain(found)
        .collect()
}

pub(super) fn settings<'a>(app: &'a App) -> El<'a> {
    let st = &app.cfg.settings;
    let num = |v: f32, r: RangeInclusive<f32>, f: fn(&mut Settings, f32), unit: &str| {
        let step = [0.1f32, 1.0][usize::from(*r.start() >= 1.0)];
        let label = match *r.start() < 0.0 {
            true => format!("{v:+.1}{unit}"),
            false => format!("{v:.p$}{unit}", p = usize::from(step < 1.0)),
        };
        let s = slider(r, v, move |x| set(f, x)).step(step);
        let label = sub(label, 14.0).width(56).align_x(Right);
        let r = row![s.width(200).style(theme::seek), label];
        El::from(r.spacing(12).align_y(Center))
    };
    let q = app.pl_find.as_deref().unwrap_or_default().to_lowercase();
    let matches = |label: &str| contains(label, &q);
    let mut visible: Vec<El<'a>> = Vec::new();
    let mut section = Some("Playback");
    let mut push = |section: &mut Option<&'static str>, row: El<'a>| {
        if let Some(t) = section.take() {
            let h = bold(t, 16.0).line_height(text::LineHeight::Absolute(22.0.into()));
            visible.push(
                container(h)
                    .padding(padding::top(PAD - 4.0).bottom(4))
                    .into(),
            );
        }
        visible.push(row);
    };
    macro_rules! line {
        ($label:expr, $control:expr $(,)?) => {{
            let label = $label;
            if matches(&label) {
                let t = sub(label, 14.0).width(Fill).height(24);
                let r = row![t.align_y(Center), $control].align_y(Center);
                push(&mut section, r.padding([4, 0]).into());
            }
        }};
    }
    macro_rules! num {
        ($label:expr, $f:ident, $r:expr, $unit:expr) => {
            line!($label, num(st.$f, $r, |s, v| s.$f = v, $unit))
        };
    }
    macro_rules! pick {
        ($label:expr, $o:expr, $f:ident) => {
            line!($label, pick($o, st.$f.clone(), |s, v| s.$f = v.into()))
        };
    }
    macro_rules! on {
        ($label:expr, $f:ident) => {
            line!($label, theme::switch(st.$f, set(|s, b| s.$f = b, !st.$f)))
        };
    }
    let formats = [
        ("", "Original"),
        ("mp3", "MP3"),
        ("opus", "Opus"),
        ("aac", "AAC"),
    ];
    let modes = [
        (0u8, "Play now"),
        (3, "Add next"),
        (2, "Add to the end"),
        (1, "Shuffle"),
    ];
    let gain = [("off", "Off"), ("track", "Track"), ("album", "Album")];
    let by = [(false, "Part of the track"), (true, "Time played")];
    pick!("Output device", devices(app), device);
    pick!("ReplayGain", gain, replaygain);
    num!("Preamp", preamp_db, -15.0..=15.0, " dB");
    num!(
        "Gain for tracks without ReplayGain",
        fallback_db,
        -15.0..=15.0,
        " dB"
    );
    on!("Limit the gain to stop clipping", rg_clip);
    num!("Crossfade", crossfade_secs, 0.0..=12.0, " s");
    num!(
        "Seek step for keys and media controls",
        seek_secs,
        1.0..=30.0,
        " s"
    );
    num!(
        "Volume step for keys and the mouse wheel",
        vol_step,
        1.0..=25.0,
        "%"
    );
    pick!(
        "Action of the play buttons and double-click",
        modes,
        play_mode
    );
    section = Some("Queue");
    on!("Ask before you replace the queue", confirm_queue);
    line!("Do not add songs with these words (use commas)", {
        let skip = text_input("live, remix, intro", &st.queue_skip);
        let skip = skip.on_input(|v| set(|s, v| s.queue_skip = v, v));
        let skip = skip.on_submit(Message::Noop).width(271);
        let skip = skip.style(theme::input([ELEVATED; 2], [GREY; 2], [0.0, 1.0], 4.0));
        skip.padding([7, 12]).size(14)
    });
    let rates = [0u32, 320, 256, 192, 128, 96].into_iter().map(|b| match b {
        0 => (b, "No limit".into()),
        b => (b, format!("{b} kbps")),
    });
    section = Some("Streaming");
    pick!("Transcode format", formats, transcode_format);
    pick!("Maximum bitrate", rates, transcode_max_bitrate);
    section = Some("Library");
    on!("Sync the play queue with the server", queue_sync);
    on!("Send played tracks to the server (scrobble)", scrobble);
    pick!("Scrobble by", by, scrobble_by_time);
    if st.scrobble_by_time {
        num!("Scrobble after", scrobble_secs, 10.0..=600.0, " s");
    } else {
        num!("Scrobble after", scrobble_pct, 10.0..=100.0, "%");
    }
    section = Some("Display");
    let zooms = Settings::ZOOMS
        .into_iter()
        .map(|z| (z, format!("{:.0}%", z * 100.0)));
    pick!("Zoom", zooms, zoom);
    on!(
        "Show artist banners from TheAudioDB (this sends artist names to TheAudioDB)",
        banners
    );
    on!("Show the rating column", ratings);
    on!("Show the play count column", plays);
    on!("Smooth scrolling", smooth);
    on!("Scroll the lyrics with the track", lyrics_follow);
    num!(
        "Lyrics offset (positive shows the lines later)",
        lyrics_offset,
        -5.0..=5.0,
        " s"
    );
    num!(
        "Lyrics text size in a narrow window",
        lyrics_size,
        20.0..=48.0,
        " px"
    );
    pick!(
        "Lyrics alignment",
        [(0u8, "Left"), (1, "Center"), (2, "Right")],
        lyrics_align
    );
    let none = [" (no system tray found)", ""][usize::from(app.tray_host)];
    on!(
        format!("Keep Navify in the system tray when you close the window{none}"),
        tray
    );
    on!("Start minimized", start_min);
    on!("Show a notification when a new track starts", notify);
    on!("Keep the computer awake while music plays", awake);
    on!("Hide in the tray when you minimize the window", min_tray);
    section = Some("Keyboard shortcuts");
    for &(id, name, ..) in &crate::app::KEYS {
        line!(name, {
            let on = app.recording == Some(id);
            let label = match crate::app::key_label(app.binding(id)) {
                _ if on => "Press a key".to_string(),
                c if c.is_empty() => "Not set".to_string(),
                c => c,
            };
            let idle = [ELEVATED, theme::MENU_HOVER, theme::MENU_HOVER];
            let bg = [idle, [ACCENT; 3]][usize::from(on)];
            let b = button(bold(label, 12.0)).padding([6, 12]);
            let b = b.style(theme::solid(bg, [TEXT, BG][usize::from(on)]));
            b.on_press(act(move |a| a.recording = (!on).then_some(id)))
        });
    }
    let reset = pill(bold("Reset", 14.0), set(|s, ()| s.keys.clear(), ()));
    line!("Use the default shortcuts", reset);
    section = Some("Servers");
    for s in &app.cfg.servers {
        if !q.is_empty() && !matches(&format!("{} {}", s.name, s.url)) {
            continue;
        }
        let active = app.cfg.active.as_ref() == Some(&s.id);
        let who = sub(format!("{}{DOT}{}", s.user, s.url), 14.0);
        let info = column![txt(&s.name, 14.0), who].spacing(2).width(Fill);
        let out = active.then(|| pill(bold("Log out", 14.0), Message::LogOut));
        push(
            &mut section,
            row![info, out].align_y(Center).height(56).into(),
        );
    }
    let mb = |b: u64| b as f32 / 1_048_576.0;
    let disk = mb(app.data::<u64>("disk").copied().unwrap_or(0));
    let memory = mb(app.covers.bytes as u64);
    let cache = format!("{disk:.1} MB on disk, {memory:.1} MB in memory");
    let cache = sub(cache, 14.0);
    let clear = pill(bold("Clear", 14.0), Message::ClearCache);
    let cache = row![cache, clear].spacing(16).align_y(Center);
    let version = sub(env!("CARGO_PKG_VERSION"), 14.0);
    let copy = task(|a| {
        let json = serde_json::to_string_pretty(&a.cfg.settings).expect("settings are JSON");
        iced::Task::batch([
            iced::clipboard::write(json),
            a.toast("Copied the settings to the clipboard."),
        ])
    });
    let paste = task(|_| {
        iced::clipboard::read().map(|t| {
            task(move |a| {
                use serde_json::{Map, Value, from_str, from_value, to_value};
                let old = to_value(&a.cfg.settings).expect("settings are JSON");
                let new = from_str::<Map<String, Value>>(t.as_deref().unwrap_or_default());
                let new = new.map_err(|e| e.to_string()).and_then(|m| {
                    match m.keys().any(|k| old.get(k).is_some()) {
                        true => from_value::<Settings>(m.into()).map_err(|e| e.to_string()),
                        false => Err("The text has no known setting.".into()),
                    }
                });
                match new.and_then(|n| n.check().map(|()| n).map_err(String::from)) {
                    Ok(mut new) => {
                        let s = &a.cfg.settings;
                        (new.window, new.device) = (s.window, s.device.clone());
                        a.volume = new.volume;
                        let old = std::mem::replace(&mut a.cfg.settings, new);
                        iced::Task::batch([
                            a.settings(old),
                            a.toast("Applied the settings from the clipboard."),
                        ])
                    }
                    Err(e) => a.toast(&format!(
                        "The clipboard does not contain Navify settings. {e}"
                    )),
                }
            })
        })
    });
    let copy = pill(bold("Copy", 14.0), copy);
    let io = row![copy, pill(bold("Paste", 14.0), paste)].spacing(8);
    section = Some("Storage");
    line!("Cover cache", cache);
    line!("Copy the settings to the clipboard, or paste them", io);
    section = Some("About");
    line!("Version", version);
    let bottom = iced::widget::tooltip::Position::Bottom;
    let shut = |m| tip(icon_btn(i::SEARCH, 16.0, m), "Search settings", bottom);
    let find = find_box(app, "Search settings", "setfind", 240.0, shut);
    let title = row![bold("Settings", 32.0), Space::new().width(Fill), find];
    let title = container(title.height(55)).padding(padding::bottom(4));
    let none = visible.is_empty().then(|| {
        let t = sub(format!("No settings match \"{q}\""), 16.0);
        container(t).padding(padding::top(PAD)).into()
    });
    let col = column![title].extend(visible).extend(none).max_width(836);
    container(col).padding(32).center_x(Fill).into()
}

pub fn login(app: &App) -> El<'_> {
    let l = &app.login;
    const W: f32 = 324.0;
    let field = |label: &'static str, v: &str, n: u8, f: fn(&mut Login, String)| -> El<'_> {
        let style = theme::input([theme::PANEL; 2], [theme::FIELD, TEXT], [1.0, 2.0], 4.0);
        let input = text_input("", v).id(format!("login{n}"));
        let input = input.on_input(move |s| act(move |a| f(&mut a.login, s.clone())));
        let input = input.on_submit(Message::LSubmit).secure(n == 2);
        let input = input.style(style).padding(13).size(16);
        let input = input.line_height(text::LineHeight::Absolute(20.0.into()));
        column![bold(label, 14.0), input].spacing(8).into()
    };
    let saved = app.cfg.servers.iter().map(|s| -> El<'_> {
        let avatar = avatar(&s.user, 40.0);
        let drop = Message::DropServer(s.id.clone());
        let drop = focusable(icon_btn(i::X, 14.0, drop.clone()), Some(drop), 14.0, None);
        let body = media(avatar.into(), &s.name, &s.user, W - 120.0, TEXT).push(drop);
        let pick = Message::UseServer(s.id.clone());
        let b = button(body).padding(8).width(Fill);
        let b = b.style(theme::track(0.0));
        focusable(b.on_press(pick.clone()), Some(pick), 4.0, None)
    });
    let error = (!l.error.is_empty()).then(|| {
        let r = row![i(i::X, 16.0), txt(&l.error, 14.0)].spacing(12);
        let r = container(r.align_y(Center)).padding(12).width(Fill);
        r.style(fill(theme::RED, 4.0))
    });
    let has = !app.cfg.servers.is_empty();
    let saved = column![bold("Saved servers", 14.0)].extend(saved);
    let saved = saved.spacing(4).width(W);
    let flip = || act(|a| a.login.remember = !a.login.remember);
    let label = txt("Remember password", 14.0);
    let remember = row![theme::switch(l.remember, flip()), label].spacing(12);
    let remember = btn(remember.align_y(Center), flip());
    let go = (!l.busy).then_some(Message::LSubmit);
    let label = bold(if l.busy { "Wait…" } else { "Log In" }, 16.0).color(BG);
    let submit = button(label.center().width(Fill)).style(theme::accent);
    let submit = submit.width(Fill).padding(14).on_press_maybe(go.clone());
    let form = column![
        field("Server address", &l.url, 0, |l, v| l.url = v),
        field("Username", &l.user, 1, |l, v| l.user = v),
        field("Password", &l.pass, 2, |l, v| l.pass = v),
        focusable(remember, Some(flip()), 4.0, None),
        focusable(submit, go, 500.0, None),
    ];
    let title = bold("Log in to navify", 48.0).line_height(1.1);
    let title = title.align_x(Center);
    let logo = container(i(i::MUSIC, 36.0)).padding(8);
    let card = column![logo, title, error, has.then_some(saved), has.then(rule)];
    let card = card.push(form.spacing(16).width(W)).spacing(32);
    let width = (app.view_size().0 - 64.0).clamp(W + 64.0, 734.0);
    let card = container(card.align_x(Center)).padding([40, 32]);
    let card = card.width(width).center_x(Fill);
    let card = card.max_width(734).style(fill(theme::PANEL, 8.0));
    let page = container(card).center_x(Fill).padding(32);
    let page = scroll(page).height(Fill);
    back(&[(0.0, color!(0x2a2a2a)), (1.0, BG)], 0.0, page)
}
