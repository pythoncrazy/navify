use super::*;

fn toggle<'a>(glyph: Text<'a>, lit: bool, label: &'static str, message: Message) -> El<'a> {
    let dot = theme::block(4, 4, ACCENT, 2.0);
    let dot = lit.then(|| container(dot).center_x(Fill).align_bottom(Fill));
    let content = stack![container(glyph).center(Fill), dot];
    let style = theme::link(either(lit, ACCENT, SUB));
    tip(square(content, 32.0, style, message), label, Top)
}

fn song_info<'a>(app: &'a App, song: &'a Song, width: f32) -> El<'a> {
    let on = app.is_starred(&song.id, song.starred);
    let label = either(on, "Remove from Liked Songs", "Add to Liked Songs");
    let like = Message::Star(SONG, vec![song.id.clone()], !on);
    let like = || toggle(theme::saved(on, 16.0), false, label, like);
    let like = song.url.is_empty().then(like);
    let art = cover(app, &song.cover, 56.0, false);
    let title = theme::ulink(&*song.title, width, 14.0, Medium, TEXT, album_of(song));
    let lines = across![12; down![2; title, artists_line(&song.artists, 12.0, width, SUB)], like];
    across![16; btn(art, Message::Panel(panel::PLAYING)), lines].into()
}

fn progress(app: &App, duration: f32) -> El<'_> {
    let length = duration.max(1.0);
    let remaining = app.cfg.settings.remaining;
    let build = move |position: f32| -> El<'_> {
        let known = duration > 0.0;
        let now = either(known, position.min(length), position);
        let position = either(known, now, 0.0);
        let (sign, total) = either(remaining && known, ("-", length - position), ("", duration));
        let total = format!("{sign}{}", fmt_dur(total));
        let flip = set(|s, v| s.remaining = v, !remaining);
        let total = link_btn(txt(total, 12.0), SUB, flip);
        let drag = move |to| {
            task(move |a| {
                let seeks = a.seek_preview.is_none() && !DOWN.load(Relaxed);
                a.seek_preview = (!seeks).then_some(to);
                iced::Task::batch(seeks.then(|| a.update(Message::Seek(to))))
            })
        };
        let release = task(|a| {
            iced::Task::batch(a.seek_preview.take().map(|to| a.update(Message::Seek(to))))
        });
        let seek = slider(0.0..=length, position, drag).step(0.01f32);
        let seek = seek.on_release(release).style(theme::seek);
        let seek = wrap(seek, Mode::Scrub(position, length));
        let now = txt(fmt_dur(now), 12.0).color(SUB).width(50);
        across![8; now.align_x(iced::Right), seek, total.width(50)].into()
    };
    let running = app.playing && !app.hidden && app.seek_preview.is_none();
    let clock = app.clock(app.seek_preview);
    let shown = clock();
    let content = build(shown);
    wrap(content, Mode::Live(clock, Box::new(build), running, shown))
}

fn controls(app: &App) -> El<'_> {
    let song = app.current_song();
    let glyph =
        |glyph| icon(glyph, 16.0).color_maybe(song.is_none().then_some(SUB.scale_alpha(0.3)));
    let label = either(app.playing, "Pause", "Play");
    let play = icon(either(app.playing, icon::PAUSE, icon::PLAY), 16.0);
    let style = theme::solid([either(song.is_some(), TEXT, tint(0.3)); 3], BG);
    let play = square(play.color(BG).center(), 32.0, style, Message::Toggle);
    let play = mouse_area(grow(play, 0.0)).on_enter(act(|a| a.ready(true)));
    let shuffles = app.shuffle.is_some();
    let shuffle = either(shuffles, "Disable shuffle", "Enable shuffle");
    let (repeat, repeat_label) = match app.repeat {
        0 => (icon::REPEAT, "Enable repeat"),
        1 => (icon::REPEAT, "Enable repeat one"),
        _ => (icon::REPEAT1, "Disable repeat"),
    };
    let repeats = app.repeat > 0;
    let buttons = across![8;
        toggle(glyph(icon::SHUFFLE), shuffles, shuffle, Message::Shuffle),
        toggle(glyph(icon::PREV), false, "Previous", Message::Prev),
        container(tip(play, label, Top)).padding([0, 8]),
        toggle(glyph(icon::NEXT), false, "Next", Message::Next(true)),
        toggle(glyph(repeat), repeats, repeat_label, act(App::repeat))
    ];
    let progress = match song.filter(|s| s.url.is_empty()) {
        Some(song) => progress(app, song.duration),
        None => {
            let rail = theme::block(Fill, 4, theme::TRACK, 2.0);
            let none = || sub("-:--", 12.0).width(50);
            let rail = across![8; none().align_x(iced::Right), rail, none()];
            container(rail).center_y(16).into()
        }
    };
    let controls = down![8; buttons, progress].align_x(Center);
    controls.max_width(722).into()
}

fn tools(app: &App, room: f32) -> El<'_> {
    let song = app.current_song();
    let glyph = |glyph| icon(glyph, 16.0);
    let panel = |glyph: Text<'static>, panel: u8, label| {
        toggle(glyph, app.panel == panel, label, Message::Panel(panel))
    };
    let on_lyrics = app.route == "lyrics";
    let flip_lyrics = match on_lyrics {
        false => Message::Nav("lyrics".into()),
        true if app.history_at > 0 => Message::Back,
        true => Message::Nav("home".into()),
    };
    let idle = either(hovered(app, "queue"), TEXT, SUB);
    let queue = glyph(icon::LINES).color(either(app.panel == panel::QUEUE, ACCENT, idle));
    let queue = mouse_area(panel(queue, panel::QUEUE, "Queue"));
    let pages = (!app.full).then(|| {
        let lyrics = song.map(|_| toggle(glyph(icon::LYRICS), on_lyrics, "Lyrics", flip_lyrics));
        row![lyrics, track_hover(queue, "queue".into(), None)]
    });
    let free = room - either(app.full, 108.0, 184.0);
    let has_device = free >= 56.0;
    let free = either(has_device, free, free + 36.0);
    let device = glyph(icon::DEVICE);
    let device = has_device.then(|| panel(device, panel::DEVICES, "Connect to a device"));
    let volume = either(app.muted, 0.0, app.volume);
    let speaker = match volume {
        0.5.. => icon::VOL2,
        v if v > 0.0 => icon::VOL1,
        _ => icon::MUTE,
    };
    let mute = either(app.muted, "Unmute", "Mute");
    let mute = toggle(glyph(speaker), false, mute, act(|a| a.muted = !a.muted));
    let volume = slider(0.0..=1.0, volume, Message::Volume).step(0.01f32);
    let volume = volume.width(free.min(93.0)).style(theme::seek);
    let volume = mouse_area(volume).on_scroll(|delta| match delta {
        ScrollDelta::Lines { y, .. } => Message::Step(true, y.clamp(-1.0, 1.0)),
        ScrollDelta::Pixels { y, .. } => Message::Step(true, y.clamp(-60.0, 60.0) / 60.0),
    });
    let flip_full = |glyph, label| toggle(glyph, false, label, task(|a| a.set_full(!a.full)));
    let full = match (app.full, song) {
        (true, _) => flip_full(glyph(icon::WINDOW), "Exit full screen"),
        (_, Some(_)) => flip_full(glyph(icon::FULL), "Full screen"),
        _ => container(glyph(icon::FULL).color(SUB.scale_alpha(0.3)))
            .center(32)
            .into(),
    };
    across![0; pages, device, mute, volume, Space::new().width(8), full].into()
}

pub(super) fn player_bar(app: &App) -> El<'_> {
    let room = (app.view_size().0 - 16.0) * 0.3 - 8.0;
    let song = app.current_song().filter(|_| !app.full);
    let info = song.map(|s| song_info(app, s, (room - 112.0).min(200.0)));
    let info = container(info).padding(padding::left(8));
    let bar = across![0;
        info.width(FillPortion(3)), container(controls(app)).center_x(FillPortion(4)),
        container(tools(app, room)).align_right(FillPortion(3))
    ];
    bar.padding([0, 8]).height(72).into()
}
