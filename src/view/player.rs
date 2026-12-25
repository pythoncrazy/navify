use super::*;
use crate::config::Settings;

pub(super) const BAR: f32 = 72.0;

fn bar_btn<'a>(glyph: Text<'a>, lit: bool, label: &'static str, message: Message) -> El<'a> {
    let dot = theme::block(4, 4, ACCENT, 2.0);
    let dot = lit.then(|| container(dot).center_x(Fill).align_bottom(Fill));
    let content = stack![container(glyph).center(Fill), dot];
    let style = theme::link(either(lit, ACCENT, SUB));
    tip(square(content, 32.0, style, message), label, Top)
}

fn song_info<'a>(app: &'a App, song: &'a Song, width: f32) -> El<'a> {
    let on = app.star_state(SONG, &song.id).unwrap_or(song.starred);
    let label = either(on, "Remove from Liked Songs", "Add to Liked Songs");
    let like = Message::Star(SONG, vec![song.id.clone()], !on);
    let like = || bar_btn(theme::saved(on, 16.0), false, label, like);
    let like = song.url.is_empty().then(like);
    let art = cover(app, &song.cover, 56.0, false);
    let cover_tip = either(
        app.side() == panel::PLAYING,
        "Hide Now Playing view",
        "Show Now Playing view",
    );
    let art = tip(btn(art, Message::Panel(panel::PLAYING)), cover_tip, Top);
    let title = theme::ulink(&*song.title, width, 14.0, Medium, TEXT, album_of(song));
    let lines = across![12; down![2; title, artists_line(&song.artists, 12.0, width, SUB)], like];
    across![16; art, lines].into()
}

fn progress(app: &App, duration: f32) -> El<'_> {
    let (known, length) = (duration > 0.0, duration.max(1.0));
    let remaining = app.cfg.settings.remaining;
    let build = move |position: f32| -> El<'_> {
        let now = either(known, position.min(length), position);
        let position = either(known, now, 0.0);
        let (sign, total) = either(remaining && known, ("-", length - position), ("", duration));
        let flip = set(|s, v| s.remaining = v, !remaining);
        let total = link_btn(txt(format!("{sign}{}", fmt_dur(total)), 12.0), SUB, flip);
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
    let glyph = |glyph| icon(glyph, 16.0).color_maybe(song.is_none().then_some(OFF));
    let play = icon(either(app.playing, icon::PAUSE, icon::PLAY), 16.0);
    let style = theme::solid([either(song.is_some(), TEXT, tint(0.3)); 3], BG);
    let play = square(play.color(BG).center(), 32.0, style, Message::Toggle);
    let play = mouse_area(grow(play, 0.0)).on_enter(act(|a| a.warm_current(true)));
    let shuffles = app.queue.shuffled();
    let shuffle = either(shuffles, "Disable shuffle", "Enable shuffle");
    let (repeat, repeat_label) = match app.repeat {
        0 => (icon::REPEAT, "Enable repeat"),
        1 => (icon::REPEAT, "Enable repeat one"),
        _ => (icon::REPEAT1, "Disable repeat"),
    };
    let buttons = across![8;
        bar_btn(glyph(icon::SHUFFLE), shuffles, shuffle, Message::Shuffle),
        bar_btn(glyph(icon::PREV), false, "Previous", Message::Prev),
        container(tip(play, either(app.playing, "Pause", "Play"), Top)).padding([0, 8]),
        bar_btn(glyph(icon::NEXT), false, "Next", Message::Next(true)),
        bar_btn(glyph(repeat), app.repeat > 0, repeat_label, act(App::repeat))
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
    let panel_btn = |glyph: Text<'static>, panel: u8, label| {
        bar_btn(glyph, app.side() == panel, label, Message::Panel(panel))
    };
    let on_lyrics = app.route == "lyrics";
    let flip_lyrics = match on_lyrics {
        false => Message::Nav("lyrics".into()),
        true if app.history.step(-1).is_some() => Message::Back,
        true => Message::Nav("home".into()),
    };
    let idle = either(hovered(app, "queue"), TEXT, SUB);
    let queue = glyph(icon::LINES).color(either(app.side() == panel::QUEUE, ACCENT, idle));
    let queue = mouse_area(panel_btn(queue, panel::QUEUE, "Queue"));
    let pages = (!app.full).then(|| {
        let lyrics = song.map(|_| bar_btn(glyph(icon::LYRICS), on_lyrics, "Lyrics", flip_lyrics));
        row![lyrics, track_hover(queue, "queue".into())]
    });
    let free = room - either(app.full, 108.0, 184.0);
    let has_device = free >= 56.0;
    let free = either(has_device, free, free + 36.0);
    let device = glyph(icon::DEVICE);
    let device = has_device.then(|| panel_btn(device, panel::DEVICES, "Connect to a device"));
    let label = either(app.full, "Exit full screen", "Full screen");
    let full = glyph(either(app.full, icon::WINDOW, icon::FULL));
    let full = match app.full || song.is_some() {
        true => bar_btn(full, false, label, task(|a| a.set_full(!a.full))),
        false => El::from(container(full.color(OFF)).center(32)),
    };
    let tools = across![0; pages, device].extend(volume_tools(app, free));
    tools.push(Space::new().width(8)).push(full).into()
}

fn volume_tools(app: &App, width: f32) -> [El<'_>; 2] {
    let volume = either(app.muted, 0.0, app.volume);
    let speaker = match volume {
        0.5.. => icon::VOL2,
        v if v > 0.0 => icon::VOL1,
        _ => icon::MUTE,
    };
    let loud = either(app.loud > 0.0, app.loud, Settings::default().volume);
    let unmute = Message::Volume(either(app.volume > 0.0, app.volume, loud));
    let mute = act(|a| a.muted = true);
    let (label, mute) = either(volume == 0.0, ("Unmute", unmute), ("Mute", mute));
    let mute = bar_btn(icon(speaker, 16.0), false, label, mute);
    let drag = |v| act(move |a| (a.volume, a.muted) = (v, false));
    let volume = slider(0.0..=1.0, volume, drag).step(0.01f32);
    let volume = volume.on_release(task(|a| a.update(Message::Volume(a.volume))));
    let volume = volume.width(width.clamp(16.0, 93.0)).style(theme::seek);
    let volume = mouse_area(volume).on_scroll(|delta| match delta {
        ScrollDelta::Lines { y, .. } => Message::Step(true, y.clamp(-1.0, 1.0)),
        ScrollDelta::Pixels { y, .. } => Message::Step(true, y.clamp(-60.0, 60.0) / 60.0),
    });
    [mute, volume.into()]
}

pub(super) fn player_bar(app: &App) -> El<'_> {
    let room = (app.view_size().0 - 16.0) * 0.3 - 8.0;
    let song = app.current_song().filter(|_| !app.full);
    let info = song.map(|s| song_info(app, s, (room - 112.0).max(80.0)));
    let info = container(info).padding(padding::left(8));
    let bar = across![0;
        info.width(FillPortion(3)), container(controls(app)).center_x(FillPortion(4)),
        container(tools(app, room)).align_right(FillPortion(3))
    ];
    bar.padding([0, 8]).height(BAR).into()
}
