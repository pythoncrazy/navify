use iced::widget::column;

use super::*;

fn toggle<'a>(
    glyph: impl Into<El<'a>>,
    lit: bool,
    label: &'static str,
    message: Message,
) -> El<'a> {
    let dot = theme::block(4, 4, ACCENT, 2.0);
    let dot = lit.then(|| container(dot).center_x(Fill).align_bottom(Fill));
    let button = theme::square(stack![container(glyph).center(Fill), dot], 32.0);
    let button = button.style(theme::link(if lit { ACCENT } else { SUB }));
    tip(button.on_press(message), label, Top)
}

fn song_info<'a>(app: &'a App, song: &'a Song, width: f32) -> El<'a> {
    let on = app.is_starred(&song.id, song.starred);
    let label = match on {
        true => "Remove from Liked Songs",
        false => "Add to Liked Songs",
    };
    let like = Message::Star(SONG, vec![song.id.clone()], !on);
    let like = song
        .url
        .is_empty()
        .then(|| toggle(theme::saved(on, 16.0), false, label, like));
    let art = cover(app, &song.cover, 56.0, false);
    let title = theme::ulink(&*song.title, width, 14.0, Medium, TEXT, album_of(song));
    let lines = column![title, artists_line(&song.artists, 12.0, width, SUB)].spacing(2);
    let lines = row![lines, like].spacing(12).align_y(Center);
    let info = row![btn(art, Message::Panel(PLAYING_PANEL)), lines];
    info.spacing(16).align_y(Center).into()
}

fn progress(app: &App, duration: f32) -> El<'_> {
    let length = duration.max(1.0);
    let remaining = app.cfg.settings.remaining;
    let build = move |position: f32| -> El<'_> {
        let known = duration > 0.0;
        let now = if known {
            position.min(length)
        } else {
            position
        };
        let position = if known { now } else { 0.0 };
        let total = match remaining && known {
            true => format!("-{}", fmt_dur(length - position)),
            false => fmt_dur(duration),
        };
        let total = link_btn(
            txt(total, 12.0),
            SUB,
            set(|s, v| s.remaining = v, !remaining),
        );
        let drag = move |to| {
            task(move |a| {
                if a.seek_preview.is_none() && !DOWN.load(Relaxed) {
                    return a.update(Message::Seek(to));
                }
                a.seek_preview = Some(to);
                iced::Task::none()
            })
        };
        let release = task(|a| {
            let target = a.seek_preview.take();
            iced::Task::batch(target.map(|to| a.update(Message::Seek(to))))
        });
        let seek = slider(0.0..=length, position, drag).step(0.01f32);
        let seek = seek.on_release(release).style(theme::seek);
        let seek = wrap(seek, Mode::Scrub { position, length });
        let now = txt(fmt_dur(now), 12.0).color(SUB).width(50);
        let line = row![now.align_x(iced::Right), seek, total.width(50)].spacing(8);
        line.align_y(Center).into()
    };
    let running = app.playing && !app.hidden && app.seek_preview.is_none();
    live(app.clock(app.seek_preview), running, build)
}

fn controls(app: &App) -> El<'_> {
    let song = app.current_song();
    let glyph = |glyph| {
        let faded = song.is_none().then_some(SUB.scale_alpha(0.3));
        icon(glyph, 16.0).color_maybe(faded)
    };
    let (play, label) = match app.playing {
        true => (icon::PAUSE, "Pause"),
        false => (icon::PLAY, "Play"),
    };
    let background = if song.is_some() { TEXT } else { tint(0.3) };
    let play = theme::square(icon(play, 16.0).color(BG).center(), 32.0);
    let play = play.style(theme::solid([background; 3], BG));
    let play = grow(play.on_press(Message::Toggle), 0.0);
    let play = mouse_area(play).on_enter(act(|a| a.ready(true)));
    let shuffles = app.shuffle.is_some();
    let shuffle = match shuffles {
        true => "Disable shuffle",
        false => "Enable shuffle",
    };
    let (repeat, repeat_label) = match app.repeat {
        0 => (icon::REPEAT, "Enable repeat"),
        1 => (icon::REPEAT, "Enable repeat one"),
        _ => (icon::REPEAT1, "Disable repeat"),
    };
    let repeats = app.repeat > 0;
    let buttons = row![
        toggle(glyph(icon::SHUFFLE), shuffles, shuffle, Message::Shuffle),
        toggle(glyph(icon::PREV), false, "Previous", Message::Prev),
        container(tip(play, label, Top)).padding([0, 8]),
        toggle(glyph(icon::NEXT), false, "Next", Message::Next(true)),
        toggle(glyph(repeat), repeats, repeat_label, act(App::repeat)),
    ];
    let progress = match song.filter(|s| s.url.is_empty()) {
        Some(song) => progress(app, song.duration),
        None => {
            let rail = theme::block(Fill, 4, theme::TRACK, 2.0);
            let none = || sub("-:--", 12.0).width(50);
            let line = row![none().align_x(iced::Right), rail, none()];
            let line = line.spacing(8).align_y(Center);
            container(line).center_y(16).into()
        }
    };
    let controls = column![buttons.spacing(8).align_y(Center), progress];
    let controls = controls.spacing(8).align_x(Center);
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
        true if app.hi > 0 => Message::Back,
        true => Message::Nav("home".into()),
    };
    let queue_color = match app.panel == QUEUE_PANEL {
        true => ACCENT,
        false if hovered(app, "queue") => TEXT,
        false => SUB,
    };
    let queue = glyph(icon::LINES).color(queue_color);
    let queue = mouse_area(panel(queue, QUEUE_PANEL, "Queue"));
    let pages = (!app.full).then(|| {
        let lyrics = song.map(|_| toggle(glyph(icon::LYRICS), on_lyrics, "Lyrics", flip_lyrics));
        row![lyrics, track_hover(queue, "queue".into(), None)]
    });
    let fixed = if app.full { 108.0 } else { 184.0 };
    let has_device = room - fixed >= 56.0;
    let device = glyph(icon::DEVICE);
    let device = has_device.then(|| panel(device, DEVICE_PANEL, "Connect to a device"));
    let volume = if app.muted { 0.0 } else { app.volume };
    let speaker = match volume {
        0.5.. => icon::VOL2,
        v if v > 0.0 => icon::VOL1,
        _ => icon::MUTE,
    };
    let mute = if app.muted { "Unmute" } else { "Mute" };
    let mute = toggle(glyph(speaker), false, mute, act(|a| a.muted = !a.muted));
    let free = if has_device {
        room - fixed
    } else {
        room - fixed + 36.0
    };
    let volume = slider(0.0..=1.0, volume, Message::Vol).step(0.01f32);
    let volume = volume.width(free.min(93.0)).style(theme::seek);
    let volume = mouse_area(volume).on_scroll(|delta| match delta {
        ScrollDelta::Lines { y, .. } => Message::Step(true, y.clamp(-1.0, 1.0)),
        ScrollDelta::Pixels { y, .. } => Message::Step(true, y.clamp(-60.0, 60.0) / 60.0),
    });
    let full = match app.full {
        true => Some((icon::WINDOW, "Exit full screen")),
        false => song.map(|_| (icon::FULL, "Full screen")),
    };
    let full = match full {
        Some((c, label)) => toggle(glyph(c), false, label, task(|a| a.set_full(!a.full))),
        None => {
            let faded = glyph(icon::FULL).color(SUB.scale_alpha(0.3));
            container(faded).center(32).into()
        }
    };
    let gap = Space::new().width(8);
    let tools = row![pages, device, mute, volume, gap, full];
    tools.align_y(Center).into()
}

pub(super) fn player_bar(app: &App) -> El<'_> {
    let room = (app.view_size().0 - 16.0) * 0.3 - 8.0;
    let song = app.current_song().filter(|_| !app.full);
    let info = song.map(|s| song_info(app, s, (room - 112.0).min(200.0)));
    let info = container(info).padding(padding::left(8));
    let bar = row![
        info.width(FillPortion(3)),
        container(controls(app)).center_x(FillPortion(4)),
        container(tools(app, room)).align_right(FillPortion(3)),
    ];
    bar.align_y(Center).padding([0, 8]).height(72).into()
}
