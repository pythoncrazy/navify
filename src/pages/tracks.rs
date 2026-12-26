use super::*;

pub(super) const ORDER: &str =
    "Custom order,Title,Artist,Album,Recently added,Release date,Duration,Plays,Rating";
pub(crate) const SORT_KEY: u8 = 15;
pub(crate) const SORT_DOWN: u8 = 16;

pub(super) fn sort_next(saved: u8, sort: u8) -> u8 {
    let on = (saved & SORT_KEY) == sort;
    let base = sort | either(matches!(sort, 4 | 7 | 8), SORT_DOWN, 0);
    either(sort == 0, 0, either(on, saved ^ SORT_DOWN, base))
}
const MONTHS: &str =
    "January February March April May June July August September October November December";
pub(super) const COMPACT_ROW: f32 = 56.0;
const STARS_W: f32 = 90.0;
const PLAYS_W: f32 = 64.0;

#[derive(Clone, Copy)]
pub struct Columns(pub(super) [f32; 6], [bool; 3]);

pub(super) fn in_album(app: &App) -> bool {
    matches!(route_kind(app), "album" | "discography")
}

pub fn columns(app: &App, second: bool, added: bool, songs: &[Song], count: usize) -> Columns {
    let (is_album, rows) = (in_album(app), count.max(songs.len()));
    let is_cat = |c: &&crate::app::Catalog| std::ptr::eq(songs, c.data.2.as_slice());
    let cat = app.catalog.as_ref().filter(is_cat);
    let (has_numbers, top, longest, max_plays) = match cat {
        Some(c) => (false, rows, c.max_duration, c.max_plays),
        None => {
            let m = app
                .track_meta(&app.route, songs)
                .unwrap_or_else(|| Arc::new(crate::app::track_meta_of(songs, false)));
            let n = is_album && m.2;
            (n, either(n, rows.max(m.1), rows), m.0, m.4)
        }
    };
    let number = 18.0 + 8.0 * top.max(1).ilog10().saturating_sub(1) as f32;
    let length = theme::width(&fmt_dur(longest), 14.0, Normal).max(46.0);
    let s = &app.cfg.settings;
    let base = (app.main_w() - 2.0 * PAD - 122.0 - number - either(s.hide_duration, -12.0, length))
        .max(0.0);
    let ratings = s.ratings && base - (STARS_W + 16.0) >= 120.0;
    let room = base - (STARS_W + 16.0) * f32::from(ratings);
    let want_plays = s.plays && !is_album && route_kind(app) != "artist";
    let plays_w = if want_plays {
        let edited = app.edits.plays.values().copied().max().unwrap_or(0);
        theme::width(&fmt_n(max_plays.max(edited) as usize), 14.0, Normal)
            .ceil()
            .max(PLAYS_W)
    } else {
        PLAYS_W
    };
    let plays = want_plays && room - (plays_w + 16.0) >= 120.0;
    let room = room - (plays_w + 16.0) * f32::from(plays);
    let hide = either(is_album, s.hide_plays, s.hide_album);
    let shows_second = f32::from(second && !hide && room > 480.0);
    let shows_added = f32::from(added && !s.hide_added && room > 640.0);
    let room = (room - 16.0 * (shows_second + shows_added)).max(0.0);
    let part = room / (6.0 + 4.0 * shows_second + 3.0 * shows_added);
    let (second, added) = (part * 4.0 * shows_second, part * 3.0 * shows_added);
    let title = (room - second - added).max(0.0);
    let widths = [title, second, added, number, length, plays_w];
    Columns(widths, [has_numbers, ratings, plays])
}

pub(super) fn table_head<'a>(app: &App, c: Columns, below: f32) -> El<'a> {
    let ([cw, sw, aw, nw, lw, pw], [_, has_ratings, has_plays]) = (c.0, c.1);
    let (hidden, is_album, kind) = (
        app.cfg.settings.hide_duration,
        in_album(app),
        route_kind(app),
    );
    let is_pl = matches!(kind, "playlist" | "liked");
    let song_sort = (kind == "songs" && app.native()).then(|| {
        let s = app.route.strip_prefix("songs:").unwrap_or("");
        either(s.is_empty(), "name", s)
    });
    let col = |body: Text<'a>, pl: u8, nd: (&'static str, bool)| -> El<'a> {
        let (down, click) = if is_pl && pl > 0 {
            let saved = app.playlist_sort;
            let on = (saved & SORT_KEY) == pl;
            let next = sort_next(saved, pl);
            (
                on.then_some(saved & SORT_DOWN != 0),
                Some(act(move |a| (a.menu, a.playlist_sort) = (None, next))),
            )
        } else if let Some(cur) = song_sort
            && !nd.0.is_empty()
        {
            ((cur == nd.0).then_some(nd.1), Some(go("songs", nd.0)))
        } else {
            (None, None)
        };
        match click {
            Some(msg) => {
                let caret = down.map(|d| {
                    let g = either(d, theme::fill::CARET, theme::fill::CARET_UP);
                    theme::filled(g, 12.0).color(ACCENT)
                });
                link_btn(across![4; body, caret], SUB, msg).into()
            }
            None => body.color(SUB).into(),
        }
    };
    let plain = |l| txt(l, 14.0).font(theme::figtree(Normal));
    let label = |l, w: f32, pl, nd| (w > 0.0).then(|| container(col(plain(l), pl, nd)).width(w));
    let half = (cw / 2.0 - 8.0).max(0.0);
    let title = match app.row_h() < COMPACT_ROW {
        true => row![
            label("Title", half, 1, ("name", false)),
            label("Artist", half, 2, ("artist", false)),
        ]
        .spacing(16),
        false => row![label("Title", cw, 1, ("name", false))],
    };
    let clock = (!hidden).then(|| col(icon(icon::CLOCK, 16.0), 6, ("", false)));
    let clock = container(clock).align_right(either(hidden, 44.0, 56.0 + lw));
    let number = container(sub("#", 16.0)).center_x(nw + 6.0);
    let second = (sw > 0.0).then(|| match is_album {
        true => container(sub("Plays", 14.0).width(100).align_x(Right)).width(sw),
        false => container(col(plain("Album"), 3, ("album", false))).width(sw),
    });
    let star = || container(col(icon(icon::STAR, 16.0), 8, ("rating", true))).width(STARS_W);
    let plays =
        has_plays.then(|| container(col(plain("Plays"), 7, ("frequent", true))).align_right(pw));
    let head = across![16;
        row![number, title].spacing(10), second, label("Date added", aw, 4, ("newest", true)),
        has_ratings.then(star), plays, clock.padding(padding::right(32))
    ];
    let head = head.padding(padding::left(16).right(18).top(2)).height(37);
    let cols = with(App::open_menu, MenuKind::Columns);
    let head = mouse_area(head).on_right_press(cols);
    let pad = Padding::new(PAD).top(0).bottom(below);
    down![0; head, rule()].padding(pad).into()
}

pub fn date(day: &str, full: bool) -> String {
    let raw = day.get(..10).unwrap_or(day);
    let mut parts = raw.split('-').filter_map(|p| p.parse::<usize>().ok());
    let (Some(year), Some(month @ 1..=12)) = (parts.next(), parts.next()) else {
        return String::new();
    };
    let name = MONTHS.split(' ').nth(month - 1).expect("a month");
    let name = either(full, name, &name[..3]);
    match (parts.next(), parts.next()) {
        (Some(day @ 1..=31), None) => format!("{name} {day}, {year}"),
        (None, None) => format!("{name} {year}"),
        _ => String::new(),
    }
}

pub(super) fn stars<'a>(app: &App, song: &Song, off: Color, menu: bool) -> Row<'a, Message> {
    let rating = app.rating_of(song);
    let (size, width) = either(menu, (20.0, 36.0), (14.0, 18.0));
    Row::with_children((1..=5).map(|n| {
        let args = (song.id.clone(), either(n == rating, 0, n));
        let rate = with(App::set_rating, args);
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
    let ([cw, sw, aw, nw, lw, pw], [has_num, has_ratings, has_plays]) = (c.0, c.1);
    let tag = format!("{key}#{row}");
    let (is_popular, is_album) = (key.starts_with("artist:"), key.starts_with("album:"));
    let is_compact = app.row_h() < COMPACT_ROW;
    let dragging = app.is_dragging_tracks();
    let over = hovered(app, &tag);
    let hot = !dragging && (over || app.menu.as_ref().is_some_and(|menu| menu.row == tag));
    let selected = app.selection.is_in(key) && app.selection.rows.contains(&row);
    let is_row = |(songs, ..): (Rows<Song>, _, _)| app.queue.is_row(&songs, row);
    let current = app.current_song().is_some_and(|cur| cur.id == song.id)
        && (app.source.page != key || app.songs_of(key).is_none_or(is_row));
    let starred = app.star_state(SONG, &song.id).unwrap_or(song.starred);
    let dim = either(hot || selected, TEXT, SUB);
    let play = Message::PlayFrom(key.into(), 0, Some(row));
    let number: El = if hot {
        let toggle = either(current, Message::Toggle, play.clone());
        let glyph = icon(play_icon(app, current), 14.0).center();
        btn(glyph, toggle).width(nw).into()
    } else {
        let glyph = match current && app.playing {
            true => icon(icon::EQ, 16.0),
            false => sub(either(has_num, song.track as usize, shown), 16.0),
        };
        let glyph = glyph.color(either(current, ACCENT, SUB));
        glyph.width(nw).center().into()
    };
    let art = (!is_album && !is_compact).then(|| cover(app, &song.cover, 40.0, false));
    let room = (cw - either(art.is_some(), 52.0, 0.0)).max(0.0);
    let room = either(is_compact, (room / 2.0 - 8.0).max(0.0), room);
    let name = ell(&*song.title, room, 16.0, Medium).color(either(current, ACCENT, TEXT));
    let artists = match is_popular {
        false => Some(byline(song, room, dim)),
        true => song.explicit.then(explicit_badge),
    };
    let top = either(artists.is_some(), 1, 0);
    let title: El = match is_compact {
        true => across![16; name.width(room), artists].into(),
        false => down![2; name, artists].padding(padding::top(top)).into(),
    };
    let plays = |width: f32| {
        let saved = app.edits.plays.get(&song.id).copied().unwrap_or(0);
        let plays = sub(fmt_n(saved.max(song.play_count) as usize), 14.0);
        plays.width(width).align_x(Right)
    };
    let second = (sw > 0.0).then(|| {
        let second = match is_popular || is_album {
            true => plays(either(is_popular, sw, 100.0)).color(dim).into(),
            false => {
                let open = go("album", &song.album_id);
                theme::ulink(&*song.album, sw, 14.0, Normal, dim, open)
            }
        };
        container(second).width(sw)
    });
    let added = (aw > 0.0).then(|| {
        let day = either(key == "liked", &song.starred_at, &song.created);
        sub(date(day, false), 14.0).width(aw)
    });
    let ratings: Option<El> = has_ratings.then(|| match hot || app.rating_of(song) > 0 {
        true => stars(app, song, either(hot, SUB, CLEAR), false).into(),
        false => Space::new().width(STARS_W).into(),
    });
    let count = has_plays.then(|| plays(pw));
    let heart = (hot || starred).then(|| star_btn(app, SONG, &song.id, song.starred, 16.0));
    let length = (!app.cfg.settings.hide_duration).then(|| {
        let dur = either(song.duration > 0.0, fmt_dur(song.duration), "-:--".into());
        sub(dur, 14.0)
    });
    let length = length.map(|l| l.width(lw).align_x(Right));
    let row_open = with(App::open_row_menu, (key.into(), row));
    let more = hot.then(|| {
        let open = menu_below(row_open.clone(), 0.0, 8.0);
        let dots = icon(icon::DOTS, 16.0).color(TEXT).center().height(32);
        focus_btn(btn(dots, None), open, 4.0, false)
    });
    let tail = across![12; container(heart).width(16), length, container(more).width(16)];
    let tail = container(tail).align_right(either(is_popular, Fill, Shrink));
    let line =
        across![16; number, across![12; art, title].width(cw), second, added, ratings, count, tail];
    let line = line.padding(padding::left(16).right(18));
    let alpha = either(selected, 0.3, either(hot, 0.1, 0.0));
    let drop_at = app.track_drag.as_ref().filter(|d| {
        d.active && over && d.key == key && app.can_reorder_playlist(key) && !d.rows.contains(&row)
    });
    let (above, below) = drop_at.map_or((false, false), |d| (row < d.row, row > d.row));
    let mark = |on: bool| on.then(|| theme::block(Fill, 2, ACCENT, 1.0));
    let row_h = app.row_h() - either(above || below, 2.0, 0.0);
    let body: El = match above || below {
        true => down![0; mark(above), line.height(row_h), mark(below)].into(),
        false => line.height(row_h).into(),
    };
    let line = hot_row(tag, alpha, body);
    let line = match dragging {
        true => line.interaction(iced::mouse::Interaction::Grabbing),
        false => line,
    };
    let line = line.on_right_press(row_open);
    let list = key.to_string();
    let pick = act(move |a| a.press_row(list.clone(), row, pressed_mods()));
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
    let (key, top, h) = (app.route.as_str(), list_y(app), app.row_h());
    let headers = app.disc_headers(key);
    let discs = headers.as_deref().map_or(&[][..], Vec::as_slice);
    let (count, win) = (songs.len() + discs.len(), app.list_window(top));
    let extra = either(h < COMPACT_ROW, 5, 3);
    let list = long_list(win, h, count, extra, true, |line| {
        let before = discs.partition_point(|(at, _)| *at < line);
        let Some(&(_, first)) = discs.get(before).filter(|(at, _)| *at == line) else {
            let n = line - before;
            return track(app, songs.at(n), (n, n + 1), key, columns);
        };
        let disc = songs.at(first).disc;
        let tag = format!("{key}#d{disc}");
        let hot = hovered(app, &tag);
        let glyph: El = if hot {
            let play = Message::PlayFrom(key.into(), 0, Some(first));
            btn(icon(icon::PLAY, 16.0).center(), play).width(18).into()
        } else {
            icon(icon::ALBUM, 16.0).color(SUB).width(18).center().into()
        };
        let label = bold(format!("Disc {disc}"), 14.0).color(SUB);
        let head = across![16; glyph, label].padding([0, 16]).width(Fill);
        hot_row(tag, either(hot, 0.1, 0.0), head.height(h)).into()
    });
    container(list).padding(Padding::new(PAD).top(0)).into()
}
