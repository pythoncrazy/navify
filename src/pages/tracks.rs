use std::ops::Range;

use iced::widget::column;

use super::*;

pub(super) const ORDER: [&str; 7] = [
    "Custom order",
    "Title",
    "Artist",
    "Album",
    "Recently added",
    "Release date",
    "Duration",
];
pub(super) const SORT_KEY: u8 = 15;
pub(super) const SORT_DOWN: u8 = 16;
const COMPACT_ROW: f32 = 56.0;

#[derive(Clone, Copy)]
pub(super) struct Columns {
    pub(super) title: f32,
    pub(super) second: f32,
    pub(super) added: f32,
    pub(super) number: f32,
}

pub(super) fn in_album(app: &App) -> bool {
    matches!(route_kind(app), "album" | "discography")
}

fn has_plays(app: &App) -> bool {
    app.cfg.settings.plays && !in_album(app)
}

pub(super) fn columns(app: &App, second: bool, added: bool, count: usize) -> Columns {
    let number = 18.0 + 8.0 * count.max(1).ilog10().saturating_sub(1) as f32;
    let settings = &app.cfg.settings;
    let plays = has_plays(app) && route_kind(app) != "artist";
    let extra = 106.0 * f32::from(settings.ratings) + 80.0 * f32::from(plays)
        - 58.0 * f32::from(settings.hide_duration);
    let room = app.main_w() - 2.0 * PAD - 168.0 - number - extra;
    let hidden = if in_album(app) {
        settings.hide_plays
    } else {
        settings.hide_album
    };
    let second = f32::from(second && !hidden && room > 480.0);
    let added = f32::from(added && !settings.hide_added && room > 640.0);
    let room = room - 16.0 * (second + added);
    let part = room / (6.0 + 4.0 * second + 3.0 * added);
    Columns {
        title: room - part * (4.0 * second + 3.0 * added),
        second: part * 4.0 * second,
        added: part * 3.0 * added,
        number,
    }
}

pub(super) fn table_head<'a>(app: &App, columns: Columns, below: f32) -> El<'a> {
    let label =
        |label: &'static str, width: f32| (width > 0.0).then(|| sub(label, 14.0).width(width));
    let half = columns.title / 2.0 - 8.0;
    let title = match app.row_h() < COMPACT_ROW {
        true => row![label("Title", half), label("Artist", half)].spacing(16),
        false => row![label("Title", columns.title)],
    };
    let hide_duration = app.cfg.settings.hide_duration;
    let clock = (!hide_duration).then(|| icon(icon::CLOCK, 16.0).color(SUB));
    let clock = container(clock).align_right(if hide_duration { 44.0 } else { 102.0 });
    let number = container(sub("#", 16.0)).center_x(columns.number + 6.0);
    let second: Option<El> = match in_album(app) {
        true => label("Plays", columns.second).map(|plays| {
            let plays = container(plays.width(100).align_x(Right));
            plays.width(columns.second).into()
        }),
        false => label("Album", columns.second).map(Into::into),
    };
    let star = || container(icon(icon::STAR, 16.0).color(SUB)).width(90);
    let plays = || sub("Plays", 14.0).width(64).align_x(Right);
    let head = row![
        row![number, title].spacing(10),
        second,
        label("Date added", columns.added),
        app.cfg.settings.ratings.then(star),
        has_plays(app).then(plays),
        clock.padding(padding::right(32))
    ];
    let head = head.padding(padding::left(16).right(18).top(2));
    let head = head.spacing(16).height(37).align_y(Center);
    let head = mouse_area(head).on_right_press(open_menu(MenuKind::Columns));
    let around = Padding::new(PAD).top(0).bottom(below);
    container(column![head, rule()]).padding(around).into()
}

pub fn date(day: &str, full: bool) -> String {
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let parts = day.get(..10).unwrap_or(day).split('-');
    let parts: Vec<usize> = parts.filter_map(|part| part.parse().ok()).collect();
    let name = |month: usize| match full {
        true => MONTHS[month - 1],
        false => &MONTHS[month - 1][..3],
    };
    match parts[..] {
        [year, month @ 1..=12, day @ 1..=31] => format!("{} {day}, {year}", name(month)),
        [year, month @ 1..=12] => format!("{} {year}", name(month)),
        _ => String::new(),
    }
}

fn is_playing_row(app: &App, song: &Song, n: usize, key: &str) -> bool {
    let is_row = |(songs, _): (Rows<Song>, _)| app.queue.is_row(app.real_at(app.index), &songs, n);
    app.current_song().is_some_and(|s| s.id == song.id)
        && (app.ctx != key || app.songs_of(key).is_none_or(is_row))
}

fn rating_stars<'a>(app: &App, song: &Song, hot: bool) -> El<'a> {
    let rating = app.ratings.get(&song.id).copied();
    let rating = rating.unwrap_or(song.user_rating);
    let stars = (1..=5u8).map(|k| {
        let rate = Message::Rate(song.id.clone(), if k == rating { 0 } else { k });
        let color = match (k <= rating, hot) {
            (true, _) => ACCENT,
            (false, true) => SUB,
            (false, false) => Color::TRANSPARENT,
        };
        let star = theme::square(icon(icon::STAR, 14.0).center(), 18.0);
        star.style(theme::link(color)).on_press(rate).into()
    });
    Row::with_children(stars).into()
}

pub(super) fn track<'a>(
    app: &'a App,
    song: &'a Song,
    n: usize,
    key: &str,
    columns: Columns,
    has_numbers: bool,
) -> El<'a> {
    let settings = &app.cfg.settings;
    let tag = format!("{key}#{n}");
    let is_popular = key.starts_with("artist:");
    let is_album = key.starts_with("album:");
    let is_liked = key == "liked";
    let is_compact = app.row_h() < COMPACT_ROW;
    let has_menu = app.menu.as_ref().is_some_and(|menu| menu.row == tag);
    let hot = has_menu || hovered(app, &tag);
    let selected = app.sel.as_ref().is_some_and(|s| s.0 == key) && app.picked.contains(&n);
    let current = is_playing_row(app, song, n, key);
    let starred = app.is_starred(&song.id, song.starred);
    let dim = if hot || selected { TEXT } else { SUB };
    let play = Message::PlayAt(key.into(), n);

    let number: El = match (hot, current && app.playing) {
        (true, _) => {
            let toggle = if current {
                Message::Toggle
            } else {
                play.clone()
            };
            let glyph = icon(play_icon(app, current), 16.0).center();
            btn(glyph, toggle).width(columns.number).into()
        }
        (false, true) => {
            let bars = icon(icon::EQ, 16.0).color(ACCENT);
            bars.width(columns.number).center().into()
        }
        _ => {
            let number = if has_numbers {
                song.track as usize
            } else {
                n + 1
            };
            let number = sub(number, 16.0).color(if current { ACCENT } else { SUB });
            number.width(columns.number).center().into()
        }
    };

    let art = (!is_album && !is_compact).then(|| cover(app, &song.cover, 40.0, false));
    let room = columns.title - if art.is_some() { 52.0 } else { 0.0 };
    let room = if is_compact { room / 2.0 - 8.0 } else { room };
    let name = ell(&*song.title, room, 16.0, Medium);
    let name = name.color(if current { ACCENT } else { TEXT });
    let artists = (!is_popular).then(|| byline(song, room, dim));
    let title: El = match is_compact {
        true => {
            let line = row![name.width(room), artists].spacing(16);
            line.align_y(Center).into()
        }
        false => column![name, artists].padding(padding::top(2)).into(),
    };
    let title = row![art, title].spacing(12).align_y(Center);

    let plays = |width: f32| {
        let saved = app.plays.get(&song.id).copied().unwrap_or(0);
        let plays = sub(fmt_n(saved.max(song.play_count) as usize), 14.0);
        plays.width(width).align_x(Right)
    };
    let second = (columns.second > 0.0).then(|| -> El {
        if is_popular {
            return plays(columns.second).color(dim).into();
        }
        let second: El = match is_album {
            true => plays(100.0).color(dim).into(),
            false => {
                let open = go("album", &song.album_id);
                theme::ulink(&*song.album, columns.second, 14.0, Normal, dim, open)
            }
        };
        container(second).width(columns.second).into()
    });
    let added = (columns.added > 0.0).then(|| {
        let day = if is_liked {
            &song.starred_at
        } else {
            &song.created
        };
        sub(date(day, false), 14.0).width(columns.added)
    });
    let count = (settings.plays && !is_popular && !is_album).then(|| plays(64.0));

    let heart = (hot || starred && !is_liked).then(|| heart_btn(SONG, &song.id, starred, 16.0));
    let length = || sub(fmt_dur(song.duration), 14.0).width(46).align_x(Right);
    let more = hot.then(|| {
        let dot = || theme::block(3, 3, TEXT, 1.5);
        let open = Message::RowMenu(key.into(), n);
        let open = Message::MenuBelow(Box::new(open), 0.0, 8.0);
        let dots = container(row![dot(), dot(), dot()].spacing(3.5)).center_y(32);
        focusable(btn(dots, open.clone()), Some(open), 4.0, None)
    });
    let tail = row![
        container(heart).width(16),
        (!settings.hide_duration).then(length),
        container(more).width(16)
    ];
    let tail = container(tail.spacing(12).align_y(Center));
    let tail = if is_popular {
        tail.align_right(Fill)
    } else {
        tail
    };

    let line = row![
        number,
        title.width(columns.title),
        second,
        added,
        settings.ratings.then(|| rating_stars(app, song, hot)),
        count,
        tail
    ];
    let line = line.padding(padding::left(16).right(18)).spacing(16);
    let line = container(line.height(app.row_h()).align_y(Center));
    let wash = match (selected, hot) {
        (true, _) => 0.3,
        (false, true) => 0.1,
        (false, false) => 0.0,
    };
    let list = key.to_string();
    let line = mouse_area(line.style(theme::wash(wash)))
        .on_press(act(move |a| a.pick(list.clone(), n)))
        .on_double_click(play)
        .on_right_press(Message::RowMenu(key.into(), n));
    track_hover(line, tag, None).into()
}

pub(super) fn visible(
    app: &App,
    top: f32,
    height: f32,
    count: usize,
    extra: usize,
) -> Range<usize> {
    let (offset, view) = app.scroll();
    rows_between(offset - top, offset - top + view, height, count, extra)
}

pub(crate) fn rows_between(
    top: f32,
    bottom: f32,
    height: f32,
    count: usize,
    extra: usize,
) -> Range<usize> {
    let row_at = |y: f32| (y / height).max(0.0) as usize;
    let last = count.saturating_sub(row_at(bottom - top).max(1));
    let first = row_at(top).min(last + extra).saturating_sub(extra);
    let first = first.min(count);
    first..(row_at(bottom) + extra + 1).clamp(first, count)
}

pub(super) fn hot_row<'a>(app: &App, tag: String, line: Container<'a, Message>) -> El<'a> {
    let wash = if hovered(app, &tag) { 0.1 } else { 0.0 };
    let line = mouse_area(line.style(theme::wash(wash)));
    track_hover(line, tag, None).into()
}

pub(super) fn gaps<'a>(
    shown: Range<usize>,
    count: usize,
    height: f32,
    rows: impl Iterator<Item = El<'a>>,
) -> El<'a> {
    let gap = |rows: usize| Space::new().height(rows as f32 * height);
    let list = column![gap(shown.start)].extend(rows);
    virtual_rows(list.push(gap(count - shown.end)), shown.start)
}

pub(super) fn track_rows<'a>(
    app: &'a App,
    songs: &Rows<'a, Song>,
    key: &'a str,
    columns: Columns,
    top: f32,
) -> El<'a> {
    let headers = app.disc_headers(key);
    let (has_numbers, discs) = match headers.as_deref() {
        Some((has_numbers, discs)) => (*has_numbers, &discs[..]),
        None => (false, &[][..]),
    };
    let count = songs.len() + discs.len();
    let shown = visible(app, top, app.row_h(), count, 6);
    let rows = shown.clone().map(|line| {
        let first = match discs.binary_search_by_key(&line, |(line, _)| *line) {
            Err(before) => {
                let n = line - before;
                return track(app, songs.at(n), n, key, columns, has_numbers);
            }
            Ok(at) => discs[at].1,
        };
        let disc = songs.at(first).disc;
        let tag = format!("{key}#d{disc}");
        let play = || {
            btn(
                icon(icon::PLAY, 16.0).center(),
                Message::PlayAt(key.into(), first),
            )
        };
        let glyph: El = match hovered(app, &tag) {
            true => play().width(18).into(),
            false => icon(icon::ALBUM, 16.0).color(SUB).width(18).center().into(),
        };
        let label = bold(format!("Disc {disc}"), 16.0).color(SUB);
        let head = row![glyph, label].spacing(16).padding([0, 16]);
        let head = head.height(app.row_h()).align_y(Center);
        hot_row(app, tag, container(head).width(Fill))
    });
    let list = gaps(shown, count, app.row_h(), rows);
    container(list).padding(Padding::new(PAD).top(0)).into()
}
