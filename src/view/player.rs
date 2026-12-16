use super::*;
use iced::widget::column;

pub(super) fn player_bar(app: &App) -> El<'_> {
    let song = app.current_song();
    fn side(t: impl Into<El<'static>>, on: bool, label: &'static str, m: Message) -> El<'static> {
        let dot = theme::block(4, 4, ACCENT, 2.0);
        let dot = on.then(|| container(dot).center_x(Fill).align_bottom(Fill));
        let b = theme::sq(stack![container(t).center(Fill)].push(dot), 32.0);
        let b = b.style(theme::link(if on { ACCENT } else { SUB }));
        tip(b.on_press(m), label, Top)
    }
    let room = (app.view_size().0 - 16.0) * 0.3 - 8.0;
    let tw = (room - 112.0).min(200.0);
    let left = song.filter(|_| !app.full).map(|s| {
        let on = app.is_starred(&s.id, s.starred);
        let radio = !s.url.is_empty();
        let title = theme::ulink(&*s.title, tw, 14.0, Medium, TEXT, album_of(s));
        let label = ["Add to Liked Songs", "Remove from Liked Songs"][usize::from(on)];
        let like = Message::Star(2, vec![s.id.clone()], !on);
        let art = btn(cover(app, &s.cover, 56.0, false), Message::Panel(1));
        let lines = column![title, artists_line(&s.artists, 12.0, tw, SUB)].spacing(2);
        let heart = (!radio).then(|| side(theme::saved(on, 16.0), false, label, like));
        let text = row![lines, heart].spacing(12).align_y(Center);
        row![art, text].spacing(16).align_y(Center)
    });
    let len = song.map_or(0.0, |s| s.duration);
    let dur = len.max(1.0);
    let rest = app.cfg.settings.remaining;
    let bar = move |pos: f32| -> El<'_> {
        let (now, pos) = match len > 0.0 {
            true => (pos.min(dur), pos.min(dur)),
            false => (pos, 0.0),
        };
        let total = match rest && len > 0.0 {
            true => format!("-{}", fmt_dur(dur - pos)),
            false => fmt_dur(len),
        };
        let total = button(txt(total, 12.0)).width(50).padding(0);
        let total = total.style(theme::link(SUB));
        let total = total.on_press(set(|s, b| s.remaining = b, !rest));
        let seek = slider(0.0..=dur, pos, |v| {
            task(move |a| {
                match a.seek_preview.is_some()
                    || crate::app::DOWN.load(std::sync::atomic::Ordering::Relaxed)
                {
                    true => {
                        a.seek_preview = Some(v);
                        iced::Task::none()
                    }
                    false => a.update(Message::Seek(v)),
                }
            })
        });
        let seek = seek
            .step(0.01f32)
            .on_release(task(|a| {
                iced::Task::batch(a.seek_preview.take().map(|v| a.update(Message::Seek(v))))
            }))
            .style(theme::seek);
        let seek = wrap(seek, Mode::Scrub(pos, dur));
        let at = txt(fmt_dur(now), 12.0)
            .color(SUB)
            .width(50)
            .align_x(iced::Right);
        row![at, seek, total].spacing(8).align_y(Center).into()
    };
    let run = app.playing && !app.hidden && app.seek_preview.is_none();
    let progress: El = match song.filter(|s| s.url.is_empty()) {
        None => {
            let rail = theme::block(Fill, 4, theme::TRACK, 2.0);
            let none = || sub("-:--", 12.0).width(50);
            let row = row![none().align_x(iced::Right), rail, none()].spacing(8);
            container(row.align_y(Center)).center_y(16).into()
        }
        Some(_) => live(app.clock(app.seek_preview), run, bar),
    };
    let playing = usize::from(app.playing);
    let glyph = i([i::PLAY, i::PAUSE][playing], 16.0);
    let bg = song.map_or(TEXT.scale_alpha(0.3), |_| TEXT);
    let play = theme::sq(glyph.color(BG).center(), 32.0).style(theme::solid([bg; 3], BG));
    let play = grow(play.on_press(Message::Toggle), 0.0);
    let play = mouse_area(play).on_enter(act(|a| a.ready(true)));
    let play = tip(play, ["Play", "Pause"][playing], Top);
    let ic = |c| i(c, 16.0);
    let dim = song.is_none().then_some(SUB.scale_alpha(0.3));
    let dic = |c| ic(c).color_maybe(dim);
    let (on, rep) = (app.shuffle.is_some(), usize::from(app.repeat));
    let shuffle = ["Enable shuffle", "Disable shuffle"][usize::from(on)];
    let repeat = ["Enable repeat", "Enable repeat one", "Disable repeat"][rep];
    let repeat_icon = dic([i::REPEAT, i::REPEAT, i::REPEAT1][rep]);
    let controls = row![
        side(dic(i::SHUFFLE), on, shuffle, Message::Shuffle),
        side(dic(i::PREV), false, "Previous", Message::Prev),
        container(play).padding([0, 8]),
        side(dic(i::NEXT), false, "Next", Message::Next(true)),
        side(repeat_icon, rep > 0, repeat, act(App::repeat)),
    ];
    let center = column![controls.spacing(8).align_y(Center), progress];
    let center = center.spacing(8).align_x(Center).max_width(722);
    let vol = if app.muted { 0.0 } else { app.volume };
    let level = usize::from(vol > 0.0) + usize::from(vol >= 0.5);
    let vol_icon = ic([i::MUTE, i::VOL1, i::VOL2][level]);
    let lyrics = app.route == "lyrics";
    let fixed = [184.0, 108.0][usize::from(app.full)];
    let device = room - fixed >= 56.0;
    let vw = (room - fixed + [36.0, 0.0][usize::from(device)]).min(93.0);
    let volume = slider(0.0..=1.0, vol, Message::Vol).step(0.01f32).width(vw);
    let volume = mouse_area(volume.style(theme::seek)).on_scroll(|d| match d {
        ScrollDelta::Lines { y, .. } => Message::Step(true, y.clamp(-1.0, 1.0)),
        ScrollDelta::Pixels { y, .. } => Message::Step(true, y.clamp(-60.0, 60.0) / 60.0),
    });
    let words = match (lyrics, app.hi > 0) {
        (false, _) => Message::Nav("lyrics".into()),
        (true, true) => Message::Back,
        (true, false) => Message::Nav("home".into()),
    };
    let mute = if app.muted { "Unmute" } else { "Mute" };
    let hot = app.hover.as_deref() == Some("queue");
    let (p2, p3) = (app.panel == 2, app.panel == 3);
    let q = [[SUB, TEXT][usize::from(hot)], ACCENT][usize::from(p2)];
    let queue = side(ic(i::LINES).color(q), p2, "Queue", Message::Panel(2));
    let panels = row![
        song.map(|_| side(ic(i::LYRICS), lyrics, "Lyrics", words)),
        hov(mouse_area(queue), "queue".into(), None),
    ];
    let connect = Message::Panel(3);
    let device = device.then(|| side(ic(i::DEVICE), p3, "Connect to a device", connect));
    let right = row![
        (!app.full).then_some(panels),
        device,
        side(vol_icon, false, mute, act(|a| a.muted = !a.muted)),
        volume,
        Space::new().width(8),
        match (app.full, song) {
            (false, None) => container(dic(i::FULL)).center(32).into(),
            (full, _) => side(
                ic([i::FULL, i::WINDOW][usize::from(full)]),
                false,
                ["Full screen", "Exit full screen"][usize::from(full)],
                task(move |a| a.set_full(!full)),
            ),
        },
    ];
    let right = container(right.align_y(Center)).align_right(FillPortion(3));
    let left = container(left).padding(padding::left(8));
    let left = left.width(FillPortion(3));
    let bar = row![left, container(center).center_x(FillPortion(4)), right];
    bar.align_y(Center).padding([0, 8]).height(72).into()
}
