use super::*;
use crate::config::Settings;

pub(super) const BAR: f32 = 72.0;

fn bar_btn<'a>(
    glyph: Text<'a>,
    lit: bool,
    label: impl text::IntoFragment<'a>,
    message: Message,
) -> El<'a> {
    let dot = theme::block(4, 4, ACCENT, 2.0);
    let dot = lit.then(|| container(dot).center_x(Fill).align_bottom(Fill));
    let content = stack![container(glyph).center(Fill), dot];
    let style = theme::link(either(lit, ACCENT, SUB));
    let label = txt(label, 14.0).line_height(theme::line_height(20.0));
    let label = container(label).padding([4, 8]).style(fill(MENU, 4.0));
    tooltip(square(content, 32.0, style, message), label, Top)
        .gap(8)
        .padding(0)
        .delay(Duration::from_millis(200))
        .into()
}

pub(crate) fn player_bar(app: &App) -> El<'_> {
    let vw = app.view_size().0 - 16.0;
    let (slot3, slot4) = (vw * 0.3, vw * 0.4);
    let room = slot3 - 8.0;
    let song = app.current_song();
    let info = song.filter(|_| !app.full).map(|song| {
        let compact = room < 172.0;
        let art_sz = either(room < 140.0, 40.0, 56.0);
        let gap = either(room < 100.0, 4.0, either(compact, 8.0, 16.0));
        let ok = song.url.is_empty() && !compact;
        let like = ok.then(|| star_btn(app, SONG, &song.id, song.starred, 16.0));
        let width = (room - art_sz - gap - either(ok, 44.0, 0.0)).max(0.0);
        let art = cover(app, &song.cover, art_sz, false);
        let open = app.side() == panel::PLAYING;
        let cover_tip = either(open, "Hide Now Playing view", "Show Now Playing view");
        let art = tip(btn(art, Message::Panel(panel::PLAYING)), cover_tip, Top);
        let title = theme::ulink(&*song.title, width, 14.0, Medium, TEXT, album_of(song));
        let lines =
            across![12; down![2; title, artists_line(&song.artists, 12.0, width, SUB)], like];
        let row = across![gap; art, lines];
        match song.url.is_empty() {
            true => {
                let open = with(App::open_menu, MenuKind::Song(vec![song.clone()], None));
                El::from(mouse_area(row).on_right_press(open))
            }
            false => row.into(),
        }
    });
    let glyph = |g| icon(g, 16.0).color_maybe(song.is_none().then_some(OFF));
    let play = icon(either(app.playing, icon::PAUSE, icon::PLAY), 16.0);
    let style = theme::solid([either(song.is_some(), TEXT, tint(0.3)); 3], BG);
    let play = square(play.color(BG).center(), 32.0, style, Message::Toggle);
    let play = mouse_area(grow(play, 0.0)).on_enter(act(|a| a.warm_current()));
    let shuffles = app.queue.shuffled();
    let shuffle = either(shuffles, "Disable shuffle", "Enable shuffle");
    let (repeat, repeat_label) = match app.cfg.settings.repeat {
        0 => (icon::REPEAT, "Enable repeat"),
        1 => (icon::REPEAT, "Enable repeat one"),
        _ => (icon::REPEAT1, "Disable repeat"),
    };
    let show_extra = slot4 >= 164.0;
    let (btn_gap, play_pad) = match slot4 {
        ..176.0 => (0, 2),
        ..212.0 => (2, 2),
        _ => (8, 8),
    };
    let extra_btn = |g, lit, label, m| show_extra.then(|| bar_btn(glyph(g), lit, label, m));
    let buttons = across![btn_gap;
        extra_btn(icon::SHUFFLE, shuffles, shuffle, task(App::toggle_shuffle)),
        bar_btn(glyph(icon::PREV), false, "Previous", Message::Prev),
        container(tip(play, either(app.playing, "Pause", "Play"), Top)).padding([0, play_pad]),
        bar_btn(glyph(icon::NEXT), false, "Next", Message::Next(true)),
        extra_btn(repeat, app.cfg.settings.repeat > 0, repeat_label, act(App::repeat))
    ];
    let show_times = slot4 >= 140.0;
    let time_w = either(slot4 < 212.0, 36, 50);
    let progress = match song.filter(|s| s.url.is_empty()) {
        Some(song) => {
            let (duration, remaining) = (song.duration, app.cfg.settings.remaining);
            let (known, length) = (duration > 0.0, duration.max(1.0));
            let build = move |position: f32| -> El<'_> {
                let now = either(known, position.min(length), position);
                let position = either(known, now, 0.0);
                let (sign, total) =
                    either(remaining && known, ("-", length - position), ("", duration));
                let flip = set(|s, v| s.remaining = v, !remaining);
                let total = match known {
                    true => format!("{sign}{}", fmt_dur(total)),
                    false => "-:--".into(),
                };
                let total = txt(total, 12.0).font(theme::figtree(Normal));
                let total = show_times.then(|| match known {
                    true => El::from(link_btn(total, SUB, flip).width(time_w)),
                    false => total.color(SUB).width(time_w).into(),
                });
                let drag = move |to| {
                    task(move |a| {
                        let seeks = a.seek_preview.is_none() && !DOWN.load(Relaxed);
                        a.seek_preview = (!seeks).then_some(to);
                        seeks.then(|| a.seek(to)).flatten()
                    })
                };
                let release = task(|a| a.seek_preview.take().and_then(|to| a.seek(to)));
                let seek = slider(0.0..=length, position, drag).step(0.01f32);
                let seek = seek.on_release(release).style(theme::seek);
                let seek = wrap(seek, Mode::Scrub(position, either(known, length, 0.0)));
                let now =
                    show_times.then(|| sub(fmt_dur(now), 12.0).width(time_w).align_x(iced::Right));
                across![8; now, seek, total].into()
            };
            let running = app.playing && !app.hidden && app.seek_preview.is_none();
            let clock = app.clock(app.seek_preview);
            let shown = clock();
            let content = build(shown);
            wrap(content, Mode::Live(clock, Box::new(build), running, shown))
        }
        None => {
            let rail = theme::block(Fill, 4, theme::TRACK, 2.0);
            let none = || show_times.then(|| sub("-:--", 12.0).width(time_w));
            let rail = across![8; none().map(|t| t.align_x(iced::Right)), rail, none()];
            container(rail).center_y(16).into()
        }
    };
    let controls = down![8; buttons, progress].align_x(Center).max_width(722);
    let glyph = |g| icon(g, 16.0);
    let panel_btn = |g: Text<'static>, p, l| bar_btn(g, app.side() == p, l, Message::Panel(p));
    let on_lyrics = app.route == "lyrics";
    let flip_lyrics = match on_lyrics {
        false => Message::Nav("lyrics".into()),
        true if app.history.step(-1).is_some() => Message::Back,
        true => Message::Nav("home".into()),
    };
    let idle = either(hovered(app, "queue"), TEXT, SUB);
    let queue = glyph(icon::LINES).color(either(app.side() == panel::QUEUE, ACCENT, idle));
    let queue = mouse_area(panel_btn(queue, panel::QUEUE, "Queue"));
    let show_queue = !app.full && slot3 >= 120.0;
    let show_lyrics = show_queue && song.is_some() && slot3 >= 152.0;
    let show_playing = show_lyrics && app.side_room() && slot3 >= 184.0;
    let pages = show_queue.then(|| {
        let playing = show_playing
            .then(|| panel_btn(glyph(icon::NOW_PLAYING), panel::PLAYING, "Now Playing view"));
        let lyrics =
            show_lyrics.then(|| bar_btn(glyph(icon::LYRICS), on_lyrics, "Lyrics", flip_lyrics));
        row![playing, lyrics, track_hover(queue, "queue".into())]
    });
    let extra =
        32.0 * (u8::from(show_queue) + u8::from(show_lyrics) + u8::from(show_playing)) as f32;
    let fixed_tools = either(app.full, 108.0, 120.0 + extra);
    let device = (room - fixed_tools >= 56.0)
        .then(|| panel_btn(glyph(icon::DEVICE), panel::DEVICES, "Connect to a device"));
    let saved = app.cfg.settings.volume;
    let volume = either(app.muted, 0.0, saved);
    let speaker = match volume {
        0.5.. => icon::VOL2,
        v if v > 0.0 => icon::VOL1,
        _ => icon::MUTE,
    };
    let loud = either(app.loud > 0.0, app.loud, Settings::VOLUME);
    let unmute = Message::Volume(either(saved > 0.0, saved, loud));
    let mute = act(|a| a.muted = true);
    let (label, mute) = either(volume == 0.0, ("Unmute", unmute), ("Mute", mute));
    let mute = bar_btn(glyph(speaker), false, label, mute);
    let drag = |v| act(move |a| (a.cfg.settings.volume, a.muted) = (v, false));
    let release = task(|a| {
        a.handle(Message::Volume(a.cfg.settings.volume));
        a.persist()
    });
    let used = 72.0 + extra + either(device.is_some(), 32.0, 0.0);
    let sleep = app.sleep.filter(|_| slot3 - used >= 48.0).map(|(_, end)| {
        let label: Cow<'static, str> = match end {
            Some(end) => {
                let mins = end
                    .saturating_duration_since(std::time::Instant::now())
                    .as_secs()
                    .div_ceil(60)
                    .max(1);
                format!("Turn off sleep timer ({mins} min left)").into()
            }
            None => "Turn off sleep timer (End of track)".into(),
        };
        bar_btn(glyph(icon::CLOCK), true, label, task(|a| a.sleep(None)))
    });
    let width = (slot3 - used - either(sleep.is_some(), 32.0, 0.0)).clamp(16.0, 93.0);
    let vol = slider(0.0..=1.0, volume, drag).step(0.01f32);
    let vol = vol.on_release(release).width(width).style(theme::seek);
    let vol = mouse_area(vol).on_scroll(|delta| match delta {
        ScrollDelta::Lines { y, .. } => Message::Step(true, y.clamp(-1.0, 1.0)),
        ScrollDelta::Pixels { y, .. } => Message::Step(true, y.clamp(-60.0, 60.0) / 60.0),
    });
    let label = either(app.full, "Exit full screen", "Full screen");
    let full = glyph(either(app.full, icon::WINDOW, icon::FULL));
    let full = match app.full || song.is_some() {
        true => bar_btn(full, false, label, task(|a| a.set_full(!a.full))),
        false => El::from(container(full.color(OFF)).center(32)),
    };
    let tools = across![0; sleep, pages, device, mute, vol, Space::new().width(8), full];
    let info = container(info).padding(padding::left(8)).clip(true);
    let bar = across![0;
        info.width(FillPortion(3)), container(controls).center_x(FillPortion(4)),
        container(tools).align_right(FillPortion(3)).clip(true)
    ];
    bar.padding([0, 8]).height(BAR).into()
}
