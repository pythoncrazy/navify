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
pub(crate) const SORT_KEY: u8 = 15;
pub(crate) const SORT_DOWN: u8 = 16;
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
pub(super) const COMPACT_ROW: f32 = 56.0;
const STARS_W: f32 = 90.0;
const PLAYS_W: f32 = 64.0;

#[derive(Clone, Copy)]
pub struct Columns {
    pub(super) title: f32,
    pub(super) second: f32,
    pub(super) added: f32,
    pub(super) number: f32,
    length: f32,
    has_numbers: bool,
    ratings: bool,
    plays: bool,
}

pub(super) fn in_album(app: &App) -> bool {
    matches!(route_kind(app), "album" | "discography")
}

pub fn columns(app: &App, second: bool, added: bool, songs: &[Song], count: usize) -> Columns {
    let is_album = in_album(app);
    let rows = count.max(songs.len());
    let is_cat = |c: &&crate::app::Catalog| std::ptr::eq(songs, c.data.2.as_slice());
    let cat = app.catalog.as_ref().filter(is_cat);
    let meta = cat
        .is_none()
        .then(|| app.track_meta(&app.route, songs))
        .flatten();
    let (has_numbers, top, longest) = if let Some(c) = cat {
        (false, rows, c.max_duration)
    } else if let Some(m) = meta.as_deref() {
        let has_numbers = is_album && m.all_numbered;
        (
            has_numbers,
            either(has_numbers, rows.max(m.max_track), rows),
            m.max_duration,
        )
    } else {
        let has_numbers = is_album && songs.iter().all(|s| s.track > 0);
        let top = match has_numbers {
            true => songs
                .iter()
                .map(|s| s.track as usize)
                .fold(rows, usize::max),
            false => rows,
        };
        (
            has_numbers,
            top,
            songs.iter().map(|s| s.duration).fold(0.0, f32::max),
        )
    };
    let number = 18.0 + 8.0 * top.max(1).ilog10().saturating_sub(1) as f32;
    let length = theme::width(&fmt_dur(longest), 14.0, Normal).max(46.0);
    let s = &app.cfg.settings;
    let base = app.main_w() - 2.0 * PAD - 122.0 - number - either(s.hide_duration, -12.0, length);
    let ratings = s.ratings && base - (STARS_W + 16.0) >= 120.0;
    let room = base - (STARS_W + 16.0) * f32::from(ratings);
    let plays =
        s.plays && !is_album && route_kind(app) != "artist" && room - (PLAYS_W + 16.0) >= 120.0;
    let room = room - (PLAYS_W + 16.0) * f32::from(plays);
    let hide = either(is_album, s.hide_plays, s.hide_album);
    let shows_second = f32::from(second && !hide && room > 480.0);
    let shows_added = f32::from(added && !s.hide_added && room > 640.0);
    let room = room - 16.0 * (shows_second + shows_added);
    let part = room / (6.0 + 4.0 * shows_second + 3.0 * shows_added);
    let (second, added) = (part * 4.0 * shows_second, part * 3.0 * shows_added);
    let title = (room - second - added).max(0.0);
    Columns {
        title,
        second,
        added,
        number,
        length,
        has_numbers,
        ratings,
        plays,
    }
}

pub(super) fn table_head<'a>(app: &App, c: Columns, below: f32) -> El<'a> {
    let (s, is_album) = (&app.cfg.settings, in_album(app));
    let label = |l, w: f32| (w > 0.0).then(|| sub(l, 14.0).width(w));
    let half = c.title / 2.0 - 8.0;
    let title = match app.row_h() < COMPACT_ROW {
        true => row![label("Title", half), label("Artist", half)].spacing(16),
        false => row![label("Title", c.title)],
    };
    let hidden = s.hide_duration;
    let clock = (!hidden).then(|| icon(icon::CLOCK, 16.0).color(SUB));
    let clock = container(clock).align_right(either(hidden, 44.0, 56.0 + c.length));
    let number = container(sub("#", 16.0)).center_x(c.number + 6.0);
    let second = label(either(is_album, "Plays", "Album"), c.second);
    let second = second.map(|l| match is_album {
        true => container(l.width(100).align_x(Right)).width(c.second),
        false => container(l),
    });
    let star = || container(icon(icon::STAR, 16.0).color(SUB)).width(STARS_W);
    let plays = || sub("Plays", 14.0).width(PLAYS_W).align_x(Right);
    let plays = c.plays.then(plays);
    let head = across![16;
        row![number, title].spacing(10), second, label("Date added", c.added),
        c.ratings.then(star), plays, clock.padding(padding::right(32))
    ];
    let head = head.padding(padding::left(16).right(18).top(2)).height(37);
    let head = mouse_area(head).on_right_press(open_menu(MenuKind::Columns));
    let pad = Padding::new(PAD).top(0).bottom(below);
    down![0; head, rule()].padding(pad).into()
}

pub fn date(day: &str, full: bool) -> String {
    let mut parts = day
        .get(..10)
        .unwrap_or(day)
        .split('-')
        .filter_map(|part| part.parse::<usize>().ok());
    let (Some(year), Some(month @ 1..=12)) = (parts.next(), parts.next()) else {
        return String::new();
    };
    let name = MONTHS[month - 1];
    let name = either(full, name, &name[..3]);
    match (parts.next(), parts.next()) {
        (Some(day @ 1..=31), None) => format!("{name} {day}, {year}"),
        (None, None) => format!("{name} {year}"),
        _ => String::new(),
    }
}

pub(super) fn stars<'a>(app: &App, song: &Song, off: Color, menu: bool) -> Row<'a, Message> {
    let rating = *app.edits.ratings.get(&song.id).unwrap_or(&song.user_rating);
    let (size, width) = either(menu, (20.0, 36.0), (14.0, 18.0));
    Row::with_children((1..=5).map(|n| {
        let (id, value) = (song.id.clone(), either(n == rating, 0, n));
        let rate = task(move |a| a.set_rating(id.clone(), value));
        let style = theme::link(either(n <= rating, ACCENT, off));
        let star = square(icon(icon::STAR, size).center(), width, style, None);
        match menu {
            true => focus_btn(star, rate, 18.0, true),
            false => star.on_press(rate).into(),
        }
    }))
}

pub fn track<'a>(
    app: &'a App,
    song: &'a Song,
    (row, shown): (usize, usize),
    key: &str,
    c: Columns,
) -> El<'a> {
    let s = &app.cfg.settings;
    let tag = format!("{key}#{row}");
    let (is_popular, is_album) = (key.starts_with("artist:"), key.starts_with("album:"));
    let is_compact = app.row_h() < COMPACT_ROW;
    let hot = hovered(app, &tag) || app.menu.as_ref().is_some_and(|menu| menu.row == tag);
    let selected = app.selection.is_in(key) && app.selection.rows.contains(&row);
    let is_row = |(songs, ..): (Rows<Song>, _, _)| app.queue.is_row(&songs, row);
    let current = app.current_song().is_some_and(|cur| cur.id == song.id)
        && (app.source.page != key || app.songs_of(key).is_none_or(is_row));
    let starred = app.star_state(SONG, &song.id).unwrap_or(song.starred);
    let dim = either(hot || selected, TEXT, SUB);
    let play = Message::PlayAt(key.into(), row);
    let number: El = if hot {
        let toggle = either(current, Message::Toggle, play.clone());
        let glyph = icon(play_icon(app, current), 16.0).center();
        btn(glyph, toggle).width(c.number).into()
    } else {
        let glyph = match current && app.playing {
            true => icon(icon::EQ, 16.0),
            false => sub(either(c.has_numbers, song.track as usize, shown), 16.0),
        };
        let glyph = glyph.color(either(current, ACCENT, SUB));
        glyph.width(c.number).center().into()
    };
    let art = (!is_album && !is_compact).then(|| cover(app, &song.cover, 40.0, false));
    let room = c.title - either(art.is_some(), 52.0, 0.0);
    let room = either(is_compact, room / 2.0 - 8.0, room);
    let name = ell(&*song.title, room, 16.0, Medium).color(either(current, ACCENT, TEXT));
    let artists = match is_popular {
        false => Some(byline(song, room, dim)),
        true => song.explicit.then(explicit_badge),
    };
    let title: El = match is_compact {
        true => across![16; name.width(room), artists].into(),
        false => down![0; name, artists].padding(padding::top(2)).into(),
    };
    let plays = |width: f32| {
        let saved = app.edits.plays.get(&song.id).copied().unwrap_or(0);
        let plays = sub(fmt_n(saved.max(song.play_count) as usize), 14.0);
        plays.width(width).align_x(Right)
    };
    let second = (c.second > 0.0).then(|| {
        let second = match (is_popular, is_album) {
            (true, _) => plays(c.second).color(dim).into(),
            (_, true) => plays(100.0).color(dim).into(),
            _ => {
                let open = go("album", &song.album_id);
                theme::ulink(&*song.album, c.second, 14.0, Normal, dim, open)
            }
        };
        container(second).width(c.second)
    });
    let added = (c.added > 0.0).then(|| {
        let day = either(key == "liked", &song.starred_at, &song.created);
        sub(date(day, false), 14.0).width(c.added)
    });
    let off = either(hot, SUB, CLEAR);
    let ratings = c.ratings.then(|| stars(app, song, off, false));
    let count = c.plays.then(|| plays(PLAYS_W));
    let heart = (hot || starred).then(|| heart_btn(app, SONG, &song.id, song.starred, 16.0));
    let length = (!s.hide_duration).then(|| sub(fmt_dur(song.duration), 14.0));
    let length = length.map(|l| l.width(c.length).align_x(Right));
    let more = hot.then(|| {
        let dot = || theme::block(3, 3, TEXT, 1.5);
        let open = Message::MenuBelow(Box::new(Message::RowMenu(key.into(), row)), 0.0, 8.0);
        let dots = across![3.5; dot(), dot(), dot()].height(32);
        focus_btn(btn(dots, None), open, 4.0, false)
    });
    let tail = across![12; container(heart).width(16), length, container(more).width(16)];
    let tail = container(tail).align_right(either(is_popular, Fill, Shrink));
    let line = across![16; number, across![12; art, title].width(c.title), second, added, ratings, count, tail];
    let line = line.padding(padding::left(16).right(18));
    let alpha = either(selected, 0.3, either(hot, 0.1, 0.0));
    let line = hot_row(tag, alpha, line.height(app.row_h()));
    let line = line.on_right_press(Message::RowMenu(key.into(), row));
    let list = key.to_string();
    let pick = act(move |a| a.pick_row(list.clone(), row, pressed_mods()));
    line.on_press(pick).on_double_click(play).into()
}

pub(crate) fn long_list<'a>(
    (offset, view): (f32, f32),
    h: f32,
    count: usize,
    extra: usize,
    overlays: bool,
    row: impl Fn(usize) -> El<'a>,
) -> El<'a> {
    let at = |y: f32| (y / h).max(0.0) as usize;
    let max_first = count.saturating_sub(at(view).max(1)) + extra;
    let first = at(offset).min(max_first).saturating_sub(extra);
    let end = (at(offset + view) + extra + 1).clamp(first, count);
    let rows = down![0; Space::new().height(first as f32 * h)].extend((first..end).map(row));
    let rows = rows.push(Space::new().height((count - end) as f32 * h));
    wrap(rows, Mode::Rows(first, overlays))
}

pub(super) fn hot_row<'a>(tag: String, alpha: f32, l: impl Into<El<'a>>) -> MouseArea<'a, Message> {
    let mut style = container::Style::default().border(border::rounded(4));
    style.background = (alpha > 0.0).then(|| tint(alpha).into());
    track_hover(mouse_area(container(l).style(move |_| style)), tag)
}

pub fn song_rows<'a>(app: &'a App, songs: &'a [Song], columns: Columns) -> Column<'a, Message> {
    let rows = songs.iter().enumerate();
    Column::with_children(rows.map(|(n, song)| track(app, song, (n, n + 1), &app.route, columns)))
}

pub(super) fn track_rows<'a>(app: &'a App, songs: &Rows<'a, Song>, columns: Columns) -> El<'a> {
    let (key, top) = (app.route.as_str(), list_y(app));
    let headers = app.disc_headers(key);
    let discs = headers.as_deref().map_or(&[][..], Vec::as_slice);
    let count = songs.len() + discs.len();
    let extra = either(app.row_h() < COMPACT_ROW, 5, 3);
    let list = long_list(
        app.list_window(top),
        app.row_h(),
        count,
        extra,
        true,
        |line| {
            let before = discs.partition_point(|(at, _)| *at < line);
            let Some(&(_, first)) = discs.get(before).filter(|(at, _)| *at == line) else {
                let n = line - before;
                return track(app, songs.at(n), (n, n + 1), key, columns);
            };
            let disc = songs.at(first).disc;
            let tag = format!("{key}#d{disc}");
            let hot = hovered(app, &tag);
            let glyph: El = if hot {
                let play = Message::PlayAt(key.into(), first);
                btn(icon(icon::PLAY, 16.0).center(), play).width(18).into()
            } else {
                icon(icon::ALBUM, 16.0).color(SUB).width(18).center().into()
            };
            let label = bold(format!("Disc {disc}"), 16.0).color(SUB);
            let head = across![16; glyph, label].padding([0, 16]).width(Fill);
            hot_row(tag, either(hot, 0.1, 0.0), head.height(app.row_h())).into()
        },
    );
    container(list).padding(Padding::new(PAD).top(0)).into()
}
