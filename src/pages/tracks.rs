use super::*;
use iced::widget::column;

pub(super) type Cols = (f32, f32, f32, f32);
pub(super) const ORDER: [&str; 7] = [
    "Custom order",
    "Title",
    "Artist",
    "Album",
    "Recently added",
    "Release date",
    "Duration",
];

pub(super) fn in_album(app: &App) -> bool {
    app.route.starts_with("album:") || app.route.starts_with("discography:")
}

pub(super) fn cols(app: &App, album: bool, date: bool, n: usize) -> Cols {
    let idx = 18.0 + 8.0 * n.max(1).ilog10().saturating_sub(1) as f32;
    let st = &app.cfg.settings;
    let plays = in_album(app);
    let tail = st.plays && !plays && !app.route.starts_with("artist:");
    let extra =
        106.0 * f32::from(st.ratings) + 80.0 * f32::from(tail) - 58.0 * f32::from(st.hide_duration);
    let w = app.main_w() - 2.0 * PAD - 168.0 - idx - extra;
    let shown = [!st.hide_album, !st.hide_plays][usize::from(plays)];
    let (album, date) = (album && shown, date && !st.hide_added);
    let (a, d) = (f32::from(album && w > 480.0), f32::from(date && w > 640.0));
    let w = w - 16.0 * (a + d);
    let fr = w / (6.0 + 4.0 * a + 3.0 * d);
    (
        w - fr * (4.0 * a + 3.0 * d),
        fr * 4.0 * a,
        fr * 3.0 * d,
        idx,
    )
}

pub(super) fn table_head<'a>(app: &App, c: Cols, gap: f32) -> El<'a> {
    let h = |t: &'static str, w: f32| (w > 0.0).then(|| sub(t, 14.0).width(w));
    let half = c.0 / 2.0 - 8.0;
    let split = app.row_h() < 56.0;
    let title = match split {
        true => row![h("Title", half), h("Artist", half)].spacing(16),
        false => row![h("Title", c.0)],
    };
    let hide = app.cfg.settings.hide_duration;
    let clock = (!hide).then(|| i(i::CLOCK, 16.0).color(SUB));
    let clock = container(clock).align_right(102.0 - 58.0 * f32::from(hide));
    let no = container(sub("#", 16.0)).center_x(c.3 + 6.0);
    let r = row![row![no, title].spacing(10)];
    let album = in_album(app);
    let second: Option<El> = match album {
        true => h("Plays", c.1).map(|t| container(t.width(100).align_x(Right)).width(c.1).into()),
        false => h("Album", c.1).map(Into::into),
    };
    let r = r.push(second).push(h("Date added", c.2));
    let star = container(i(i::STAR, 16.0).color(SUB)).width(90);
    let r = r.push(app.cfg.settings.ratings.then_some(star));
    let plays = sub("Plays", 14.0).width(64).align_x(Right);
    let r = r.push((app.cfg.settings.plays && !album).then_some(plays));
    let r = r.push(clock.padding(padding::right(32)));
    let r = r.spacing(16).padding(padding::left(16).right(18).top(2));
    let r = r.height(37).align_y(Center);
    let r = mouse_area(r).on_right_press(Message::Menu(Box::new(MenuKind::Columns)));
    let p = Padding::new(PAD).top(0).bottom(gap);
    container(column![r, rule()]).padding(p).into()
}

pub fn date(s: &str, full: bool) -> String {
    const M: [&str; 12] = [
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
    let d = s.get(..10).unwrap_or(s).split('-');
    let d = d.filter_map(|x| x.parse().ok());
    let name = |m: usize| if full { M[m - 1] } else { &M[m - 1][..3] };
    match d.collect::<Vec<usize>>()[..] {
        [y, m @ 1..=12, day @ 1..=31] => format!("{} {day}, {y}", name(m)),
        [y, m @ 1..=12] => format!("{} {y}", name(m)),
        _ => String::new(),
    }
}

pub(super) fn track<'a>(
    app: &'a App,
    s: &'a Song,
    n: usize,
    key: &str,
    c: Cols,
    tagged: bool,
) -> El<'a> {
    let pop = key.starts_with("artist:");
    let hk = format!("{key}#{n}");
    let menu = app.menu.as_ref().is_some_and(|m| m.row == hk);
    let hot = menu || app.hover.as_deref() == Some(hk.as_str());
    let sel = app.sel.as_ref().is_some_and(|x| x.0 == key) && app.picked.contains(&n);
    let cur = app.current_song().is_some_and(|x| x.id == s.id)
        && (app.ctx != key
            || app
                .songs_of(key)
                .is_none_or(|(v, _)| app.queue.is_row(app.real_at(app.index), &v, n)));
    let starred = app.is_starred(&s.id, s.starred);
    let compact = app.row_h() < 56.0;
    let in_album = key.starts_with("album:");
    let art = !in_album && !compact;
    let fg = if cur { ACCENT } else { TEXT };
    let dim = [SUB, TEXT][usize::from(hot || sel)];
    let at = Message::PlayAt(key.into(), n);
    let play = if cur { Message::Toggle } else { at.clone() };
    let g = play_icon(app, cur);
    let no = [n + 1, s.track as usize][usize::from(tagged)];
    let num = sub(no, 16.0).color(if cur { ACCENT } else { SUB });
    let idx: El = match (hot, cur && app.playing) {
        (true, _) => btn(i(g, 16.0).center(), play).width(c.3).into(),
        (false, true) => i(i::EQ, 16.0).color(ACCENT).width(c.3).center().into(),
        _ => num.width(c.3).center().into(),
    };
    let tw = c.0 - if art { 52.0 } else { 0.0 };
    let half = [tw, tw / 2.0 - 8.0][usize::from(compact)];
    let name = ell(&*s.title, half, 16.0, Medium).color(fg);
    let by = (!pop).then(|| byline(s, half, dim));
    let title: El = match compact {
        true => row![name.width(half), by]
            .spacing(16)
            .align_y(Center)
            .into(),
        false => column![name].push(by).padding(padding::top(2)).into(),
    };
    let count = app.plays.get(&s.id).copied().unwrap_or(0).max(s.play_count);
    let plays = || fmt_n(count as usize);
    let second = (c.1 > 0.0).then(|| -> El {
        match (pop, in_album) {
            (true, _) => sub(plays(), 14.0)
                .color(dim)
                .width(c.1)
                .align_x(Right)
                .into(),
            (_, true) => container(sub(plays(), 14.0).color(dim).width(100).align_x(Right))
                .width(c.1)
                .into(),
            _ => {
                let to = go("album", &s.album_id);
                let album = theme::ulink(&*s.album, c.1, 14.0, Normal, dim, to);
                container(album).width(c.1).into()
            }
        }
    });
    let more = hot.then(|| {
        let dot = || theme::block(3, 3, TEXT, 1.5);
        let m = Message::MenuBelow(Box::new(Message::RowMenu(key.into(), n)), 0.0, 8.0);
        let dots = container(row![dot(), dot(), dot()].spacing(3.5)).center_y(32);
        let b = btn(dots, m.clone());
        focusable(b, Some(m), 4.0, None)
    });
    let liked = key == "liked";
    let heart = (hot || starred && !liked).then(|| heart_btn(2, &s.id, starred, 16.0));
    let dur = sub(fmt_dur(s.duration), 14.0).width(46).align_x(Right);
    let dur = (!app.cfg.settings.hide_duration).then_some(dur);
    let thumb = art.then(|| cover(app, &s.cover, 40.0, false));
    let name = row![thumb, title].spacing(12).align_y(Center).width(c.0);
    let added = (c.2 > 0.0).then(|| {
        let d = date([&s.created, &s.starred_at][usize::from(liked)], false);
        sub(d, 14.0).width(c.2)
    });
    let cur_rate = app.ratings.get(&s.id).copied().unwrap_or(s.user_rating);
    let stars = app.cfg.settings.ratings.then(|| {
        Row::with_children((1..=5u8).map(|k| {
            let m = Message::Rate(s.id.clone(), if k == cur_rate { 0 } else { k });
            let c = [[Color::TRANSPARENT, SUB], [ACCENT; 2]][usize::from(k <= cur_rate)];
            let b = theme::sq(i(i::STAR, 14.0).center(), 18.0);
            b.style(theme::link(c[usize::from(hot)])).on_press(m).into()
        }))
    });
    let tail = row![container(heart).width(16), dur, container(more).width(16)].spacing(12);
    let r = row![idx, name].push(second);
    let count = (app.cfg.settings.plays && !pop && !in_album)
        .then(|| sub(plays(), 14.0).width(64).align_x(Right));
    let r = r.push(added).push(stars).push(count);
    let tail = container(tail.align_y(Center));
    let tail = if pop { tail.align_right(Fill) } else { tail };
    let r = r.push(tail).spacing(16);
    let r = r.padding(padding::left(16).right(18));
    let r = r.height(app.row_h()).align_y(Center);
    let a = [[0.0, 0.1], [0.3; 2]][usize::from(sel)][usize::from(hot)];
    let k = key.to_string();
    let m = mouse_area(container(r).style(theme::wash(a)))
        .on_press(act(move |a| a.pick(k.clone(), n)))
        .on_double_click(at)
        .on_right_press(Message::RowMenu(key.into(), n));
    hov(m, hk, None).into()
}

pub(super) fn span(top: f32, bottom: f32, row_h: f32, n: usize, extra: usize) -> (usize, usize) {
    let at = |y: f32| (y / row_h).max(0.0) as usize;
    let max = n.saturating_sub(at(bottom - top).max(1));
    let lo = at(top).min(max + extra).saturating_sub(extra).min(n);
    (lo, (at(bottom) + extra + 1).clamp(lo, n))
}

pub(super) fn hot_row<'a>(
    app: &App,
    tag: String,
    c: iced::widget::Container<'a, Message>,
) -> El<'a> {
    let a = f32::from(app.hover.as_ref() == Some(&tag)) * 0.1;
    hov(mouse_area(c.style(theme::wash(a))), tag, None).into()
}

pub(super) fn gaps<'a>(
    lo: usize,
    hi: usize,
    n: usize,
    h: f32,
    items: impl Iterator<Item = El<'a>>,
) -> El<'a> {
    let col = Column::new().push(Space::new().height(lo as f32 * h));
    let col = col.extend(items);
    vgap(col.push(Space::new().height((n - hi) as f32 * h)), lo)
}

pub(super) fn vlist<'a>(
    app: &'a App,
    songs: &Rows<'a, Song>,
    key: &'a str,
    c: Cols,
    y0: f32,
) -> El<'a> {
    let headers = app.disc_headers(key);
    let (tagged, discs) = headers
        .as_deref()
        .map_or((false, &[][..]), |(tagged, discs)| {
            (*tagged, discs.as_slice())
        });
    let total = songs.len() + discs.len();
    let (off, view) = app.scroll();
    let (lo, hi) = span(off - y0, off - y0 + view, app.row_h(), total, 6);
    let items = (lo..hi).map(|k| match discs.binary_search_by_key(&k, |d| d.0) {
        Err(before) => {
            let n = k - before;
            track(app, songs.at(n), n, key, c, tagged)
        }
        Ok(before) => {
            let first = discs[before].1;
            let d = songs.at(first).disc;
            let tag = format!("{key}#d{d}");
            let hot = app.hover.as_ref() == Some(&tag);
            let glyph = i(i::PLAY, 16.0).center();
            let play = btn(glyph, Message::PlayAt(key.into(), first));
            let disc: El = match hot {
                true => play.width(18).into(),
                false => i(i::ALBUM, 16.0).color(SUB).width(18).center().into(),
            };
            let r = row![disc, bold(format!("Disc {d}"), 16.0).color(SUB)].spacing(16);
            let r = r.padding([0, 16]).height(app.row_h()).align_y(Center);
            hot_row(app, tag, container(r).width(Fill))
        }
    });
    let col = gaps(lo, hi, total, app.row_h(), items);
    container(col).padding(Padding::new(PAD).top(0)).into()
}
