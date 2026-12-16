use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::sync::Arc;

use iced::font::Weight::{Black, Bold, Medium, Normal};
use iced::widget::{
    Column, Row, Space, button, column, container, image, mouse_area, pick_list, row, slider,
    stack, text, text_input,
};
use iced::{Center, Color, Fill, FillPortion, Padding, Right, Shrink, color, padding};

use crate::api::{Album, Artist, Genre, Info, Lyrics, Playlist, Server, Song, Trio};
use crate::app::{App, Home, Lib, Login, Menu, MenuKind, Message, Rows, act, contains, set, task};
use crate::config::Settings;
use crate::theme::{
    self, ACCENT, BG, CLEAR, ELEVATED, SUB, TEXT, bold, ell, fill, icon as i, link_btn, sub, txt,
};
use crate::view::{
    El, SONGS_BG, album_of, art, artists_line, back, bands, btn, byline, cover, fmt_dur, fmt_long,
    fmt_n, focusable, glow, go, grow, hov, icon_btn, liked_art, media, picker, pill, rise, scroll,
    shade, tip, tool_btn, turned, vgap,
};

type Cols = (f32, f32, f32, f32);
type Hit = (usize, usize);

pub const PAD: f32 = 24.0;
pub const PAGE: f32 = 1955.0;
pub const GRID_Y: f32 = 184.0;
pub const DIR_Y: f32 = 138.0;
pub const BAR: f32 = 104.0;
pub const HEAD: f32 = 54.0;
const DISC_HEAD: f32 = 136.0 + 34.0 + HEAD;
const GREY: Color = color!(0x535353);
const LIKED: Color = color!(0x5038a0);
const ORDER: [&str; 7] = [
    "Custom order",
    "Title",
    "Artist",
    "Album",
    "Recently added",
    "Release date",
    "Duration",
];
pub const DOT: &str = " \u{2022} ";
pub const LIB_SORTS: [&str; 3] = ["Custom order", "Alphabetical", "Creator"];
pub const LIB_VIEWS: [char; 4] = [i::COMPACT, i::LIST, i::GRID9, i::GRID];
const GROUPS: [(&str, &str); 4] = [
    ("all", "Popular releases"),
    ("album", "Albums"),
    ("single", "Singles and EPs"),
    ("compilation", "Compilations"),
];

fn head_color(app: &App, id: &str) -> Color {
    app.covers.color(id).unwrap_or(GREY)
}

pub fn art_px(app: &App) -> f32 {
    (128.0 + (app.main_w() - 600.0) * 104.0 / 424.0).clamp(128.0, 232.0)
}

pub fn banner_h(app: &App) -> f32 {
    (app.view_size().1 * 0.4).clamp(340.0, 500.0).round()
}

pub fn banner(app: &App) -> Option<String> {
    let artist = app.data::<(Artist, Vec<Album>)>(&app.route);
    let (a, _) = artist.filter(|_| app.cfg.settings.banners)?;
    let Some(url) = app.data::<String>(&a.banner_key()) else {
        return Some(String::new());
    };
    let tenths = (app.pane_w() / banner_h(app) * 10.0).round();
    (!url.is_empty()).then(|| format!("b{tenths}:{url}"))
}

pub fn hero_h(app: &App) -> f32 {
    art_px(app) + PAD + 72.0
}

fn own_pl(app: &App) -> Option<&(Playlist, Vec<Song>)> {
    let pl = app.data::<(Playlist, Vec<Song>)>(&app.route);
    pl.filter(|(p, _)| app.owns(p))
}

pub fn list_y(app: &App) -> f32 {
    let tools = own_pl(app).is_some_and(|(p, s)| !s.is_empty() || p.song_count > 0);
    let y = hero_h(app) + BAR + HEAD + [0.0, 42.0][usize::from(tools)];
    match app.route.split(':').next() {
        Some("search") => 64.0 + HEAD,
        Some("artist") if banner(app).is_some() => y - hero_h(app) + banner_h(app),
        Some("profile") => {
            let top = app.data::<(Vec<Artist>, Vec<Song>)>("profile");
            let shelf = top.is_some_and(|t| !t.0.is_empty());
            y + 34.4 + [0.0, app.grid().1 + 153.4][usize::from(shelf)]
        }
        _ => y,
    }
}

pub(crate) fn matching_playlists<'a>(app: &'a App, q: &str) -> impl Iterator<Item = &'a Playlist> {
    let q = q.to_lowercase();
    app.data::<Lib>("lib")
        .into_iter()
        .flat_map(|l| &l.playlists)
        .filter(move |p| contains(&p.name, &q))
}

pub fn add_songs(app: &App) -> impl Iterator<Item = &Song> {
    let q = app.pl_more.as_deref().unwrap_or("").trim();
    let songs = if q.is_empty() {
        &app.recent[..]
    } else {
        app.data::<Trio>(&format!("search:{q}"))
            .map_or(&[][..], |t| &t.2)
    };
    songs.iter().filter(|s| s.url.is_empty()).take(20)
}

pub(crate) fn finder_songs(app: &App) -> impl Iterator<Item = &Song> {
    let typed = app.pl_more.as_deref().is_some_and(|q| !q.trim().is_empty());
    add_songs(app).take(if typed { 10 } else { 0 })
}

fn find_input<'a>(q: &str, id: &'static str) -> iced::widget::TextInput<'a, Message> {
    let field = text_input("Search for songs", q).id(id);
    let field = field.on_input(|v| task(move |a| a.type_search(v.clone(), 1, false)));
    let field = field.icon(theme::glass(16.0, 8.0));
    let submit = task(|a| a.type_search(a.pl_more.clone().unwrap_or_default(), 1, true));
    field.on_submit(submit)
}

fn find_box<'a>(
    app: &App,
    hint: &'a str,
    id: &'static str,
    w: f32,
    shut: impl FnOnce(Message) -> El<'a>,
) -> El<'a> {
    let Some(q) = &app.pl_find else {
        return shut(task(move |a| {
            a.recording = None;
            a.pl_find = Some(String::new());
            iced::widget::operation::focus(id)
        }));
    };
    let style = theme::input([ELEVATED; 2], [BG; 2], [0.0; 2], 4.0);
    let t = text_input(hint, q).id(id).width(w).size(14).style(style);
    let t = t.on_input(|v| {
        act(move |a| {
            a.recording = None;
            a.pl_find = Some(v.clone());
        })
    });
    let t = t.on_submit(Message::Noop).icon(theme::glass(16.0, 8.0));
    let t = t.padding(Padding::new(8.0).left(12).right(28));
    let close = act(|a| (a.recording, a.pl_find) = (None, None));
    let x = icon_btn(i::X, 14.0, close);
    stack![t, container(x).align_right(Fill).center_y(Fill)]
        .width(w)
        .into()
}

pub fn plural(n: u32, word: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{} {word}{s}", fmt_n(n as usize))
}

fn in_album(app: &App) -> bool {
    app.route.starts_with("album:") || app.route.starts_with("discography:")
}

fn cols(app: &App, album: bool, date: bool, n: usize) -> Cols {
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

fn blk<'a>(w: f32, h: f32, r: f32) -> El<'a> {
    theme::block(w, h, theme::CHIP, r).into()
}

fn huge(t: &str, tw: f32) -> text::Text<'_> {
    let fits = |s: &f32| theme::width(t, *s, Black) <= tw;
    let size = [96.0, 72.0, 48.0].into_iter().find(fits).unwrap_or(32.0);
    ell(t, tw, size, Black).line_height(1.1)
}

pub fn grid_y(app: &App) -> f32 {
    match app.route.split(':').next() {
        Some("genre") => (0.4 * app.view_size().1).round() + PAD + 40.0,
        Some("artists") => GRID_Y - 40.0,
        Some("discography") => GRID_Y - 16.0,
        Some("search") => 91.0,
        _ => GRID_Y,
    }
}

fn fade<'a>(top: Color, h: f32, body: impl Into<El<'a>>) -> El<'a> {
    back(&[(0.0, top), (1.0, theme::PANEL)], h, mid(body))
}

fn mid<'a>(c: impl Into<El<'a>>) -> El<'a> {
    container(container(c).max_width(PAGE))
        .center_x(Fill)
        .into()
}

pub fn rule<'a>() -> El<'a> {
    theme::block(Fill, 1, theme::tint(0.1), 0.0).into()
}

fn play_icon(app: &App, on: bool) -> char {
    [i::PLAY, i::PAUSE][usize::from(on && app.playing)]
}

fn play_btn<'a>(app: &App, px: f32, ctx: &str, k: f32) -> El<'a> {
    let on = app.ctx == ctx && app.current_song().is_some();
    let g = i(play_icon(app, on), px * 0.4).color(BG.scale_alpha(k));
    let b = theme::sq(g.center(), px);
    let b = b.style(move |t, s| {
        let mut s = theme::accent(t, s);
        s.background = s.background.map(|b| b.scale_alpha(k));
        s
    });
    let shadow = [0.0, k][usize::from(px < 56.0)];
    match on {
        true => grow(b.on_press(Message::Toggle), shadow),
        false => mouse_area(grow(b.on_press(Message::PlayCtx(ctx.into(), 0)), shadow))
            .on_enter(Message::Warm(ctx.into()))
            .into(),
    }
}

fn play_over<'a>(app: &App, base: El<'a>, top: impl Fn(f32) -> El<'a> + 'a, ctx: &str) -> El<'a> {
    stack![base, rise(app.playing && app.ctx == ctx, top)].into()
}

fn heart_btn<'a>(kind: usize, id: &str, on: bool, px: f32) -> El<'a> {
    let m = Message::Star(kind, vec![id.into()], !on);
    tool_btn(theme::saved(on, px), m).into()
}

fn dots<'a>(k: MenuKind) -> El<'a> {
    let m = Message::MenuBelow(Box::new(Message::Menu(Box::new(k))), 4.0, 16.0);
    focusable(tool_btn(i(i::DOTS, 24.0), m.clone()), Some(m), 16.0, None)
}

fn heading<'a>(t: impl text::IntoFragment<'a>, all: Option<String>) -> El<'a> {
    let all = all.map(|r| {
        let disc = r.starts_with("discography:") && r.matches(':').count() == 1;
        let label = ["Show all", "See discography"][usize::from(disc)];
        theme::ulink(label, f32::INFINITY, 14.0, Bold, SUB, Message::Nav(r))
    });
    let r = row![bold(t, 24.0).width(Fill)].push(all).align_y(Center);
    container(r).padding([0.0, PAD]).into()
}

fn shelf<'a>(
    title: impl text::IntoFragment<'a>,
    all: Option<String>,
    cards: impl Iterator<Item = El<'a>>,
) -> El<'a> {
    let cards: Vec<El> = cards.collect();
    if cards.is_empty() {
        return Space::new().height(0).into();
    }
    let row = container(Row::with_children(cards)).padding([0, 12]);
    column![heading(title, all), row].spacing(8).into()
}

fn card<'a>(
    app: &'a App,
    cid: &str,
    title: &'a str,
    sub: impl Into<std::borrow::Cow<'a, str>>,
    route: String,
    k: MenuKind,
) -> El<'a> {
    let round = matches!(k, MenuKind::Artist(_));
    let cw = app.grid().1;
    let img = cw - 24.0;
    let art = cover(app, cid, img, round);
    let ctx = route.clone();
    let play = move |k| {
        let play = container(play_btn(app, 48.0, &ctx, k)).align_right(cw);
        let play = play.align_bottom(12.0 + img);
        play.padding(padding::right(20).bottom(8)).into()
    };
    let tag = format!("card:{:p}", title.as_ptr());
    let title = ell(title, img, 16.0, Medium);
    let lines = column![title, ell(sub, img, 14.0, Normal).color(SUB)].spacing(4);
    let on = app.menu_on(&route) && app.hover.as_deref() == Some(tag.as_str());
    let idle = [theme::CLEAR, ELEVATED][usize::from(on)];
    let style = theme::btn([idle, ELEVATED, BG], [TEXT; 3], 6.0);
    let b = button(column![art, lines].spacing(8)).padding(12);
    let b = b.style(style).width(cw).height(cw + 52.0);
    let b: El = b.on_press(Message::Nav(route.clone())).into();
    let b = play_over(app, b, play, &route);
    let menu = task(move |a| {
        a.hover = Some(tag.clone());
        a.update(Message::Menu(Box::new(k.clone())))
    });
    let warm = Message::Warm(route);
    mouse_area(b).on_right_press(menu).on_enter(warm).into()
}

fn album_card<'a>(app: &'a App, a: &'a Album, sub: impl Into<std::borrow::Cow<'a, str>>) -> El<'a> {
    let k = MenuKind::Album(Box::new(a.clone()));
    card(app, &a.cover, &a.name, sub, format!("album:{}", a.id), k)
}

fn artist_card<'a>(app: &'a App, a: &'a Artist) -> El<'a> {
    let (r, k) = (format!("artist:{}", a.id), MenuKind::Artist(a.clone()));
    card(app, &a.cover, &a.name, "Artist", r, k)
}

fn playlist_card<'a>(app: &'a App, p: &'a Playlist) -> El<'a> {
    let (by, r) = (format!("By {}", p.owner), format!("playlist:{}", p.id));
    card(app, &p.cover, &p.name, by, r, MenuKind::Playlist(p.clone()))
}

fn table_head<'a>(app: &App, c: Cols, gap: f32) -> El<'a> {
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

fn track<'a>(app: &'a App, s: &'a Song, n: usize, key: &str, c: Cols, tagged: bool) -> El<'a> {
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

fn span(top: f32, bottom: f32, row_h: f32, n: usize, extra: usize) -> (usize, usize) {
    let at = |y: f32| (y / row_h).max(0.0) as usize;
    let max = n.saturating_sub(at(bottom - top).max(1));
    let lo = at(top).min(max + extra).saturating_sub(extra).min(n);
    (lo, (at(bottom) + extra + 1).clamp(lo, n))
}

fn hot_row<'a>(app: &App, tag: String, c: iced::widget::Container<'a, Message>) -> El<'a> {
    let a = f32::from(app.hover.as_ref() == Some(&tag)) * 0.1;
    hov(mouse_area(c.style(theme::wash(a))), tag, None).into()
}

fn gaps<'a>(lo: usize, hi: usize, n: usize, h: f32, items: impl Iterator<Item = El<'a>>) -> El<'a> {
    let col = Column::new().push(Space::new().height(lo as f32 * h));
    let col = col.extend(items);
    vgap(col.push(Space::new().height((n - hi) as f32 * h)), lo)
}

fn vlist<'a>(app: &'a App, songs: &Rows<'a, Song>, key: &'a str, c: Cols, y0: f32) -> El<'a> {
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

fn grid<'a>(
    app: &App,
    n: usize,
    cols: usize,
    rh: f32,
    y0: f32,
    f: impl Fn(usize) -> El<'a>,
) -> El<'a> {
    let (rows, (off, view)) = (n.div_ceil(cols), app.scroll());
    let (lo, hi) = span(off - y0, off - y0 + view, rh, rows, 1);
    let line = |r: usize| Row::with_children((r * cols..(r * cols + cols).min(n)).map(&f));
    let col = gaps(lo, hi, rows, rh, (lo..hi).map(|r| line(r).into()));
    let p = Padding::new(12.0).top(0).bottom(PAD);
    container(col).padding(p).into()
}

fn kind(a: &Album) -> (&'static str, &'static str) {
    let t = |k: &str| a.release_types.iter().any(|x| x.eq_ignore_ascii_case(k));
    match () {
        _ if a.compilation || t("compilation") => ("Compilation", "compilation"),
        _ if t("single") => ("Single", "single"),
        _ if t("ep") => ("EP", "single"),
        _ => ("Album", "album"),
    }
}

fn year_kind(a: &Album) -> String {
    match a.year {
        0 => kind(a).0.into(),
        y => format!("{y}{DOT}{}", kind(a).0),
    }
}

fn shelf_rows(albums: &[Album], n: usize, chip: u8) -> Vec<usize> {
    let rows = 0..albums.len();
    if chip == 0 {
        let ranks = rows.map(|i| Some(u8::from(i != 0)));
        return crate::api::top(albums, n, ranks, |a| a.play_count).collect();
    }
    let group = GROUPS[chip as usize].0;
    rows.filter(|&i| kind(&albums[i]).1 == group)
        .take(n)
        .collect()
}

fn disc_args(app: &App) -> Option<(&str, &str, &Artist, &[Album])> {
    let arg = app.route.strip_prefix("discography:")?;
    let (id, f) = arg.split_once(':').unwrap_or((arg, "all"));
    let (a, albums) = app.data::<(Artist, Vec<Album>)>(&format!("artist:{id}"))?;
    Some((id, f, a, albums))
}

fn disc_order(app: &App, albums: &[Album], f: &str) -> Arc<Vec<usize>> {
    let key = app.key_of(&app.route);
    let (name, old) = (app.disc_name, app.disc_old);
    let page = app.page(&key).expect("artist page");
    let same = |(g, n, o): &(String, bool, bool)| (g.as_str(), *n, *o) == (f, name, old);
    App::page_index(page, &app.disc_order, same, || {
        let mut idx: Vec<_> = (0..albums.len())
            .filter(|&i| f == "all" || kind(&albums[i]).1 == f)
            .collect();
        if name {
            idx.sort_by_cached_key(|&i| albums[i].name.to_lowercase());
        }
        if old {
            idx.reverse();
        }
        ((f.into(), name, old), idx)
    })
}

fn disc_rows<'a>(
    app: &'a App,
    albums: &'a [Album],
    f: &str,
) -> impl Iterator<Item = (f32, f32, &'a Album)> + 'a {
    let idx = disc_order(app, albums, f);
    let cache = app.cache.iter().map(|(k, v)| (k, &v.1)).chain(&app.seeds);
    let lengths: HashMap<_, _> = cache
        .filter_map(|(k, v)| {
            let id = k.strip_prefix("album:")?;
            let n = v.downcast_ref::<(Album, Vec<Song>)>()?.1.len();
            (n > 0).then_some((id, n))
        })
        .collect();
    let mut y = grid_y(app);
    let rh = app.row_h();
    (0..idx.len()).map(move |i| {
        let a = &albums[idx[i]];
        let n = lengths
            .get(a.id.as_ref())
            .copied()
            .unwrap_or(a.song_count as usize);
        let h = DISC_HEAD + n as f32 * rh + 64.0;
        y += h;
        (y - h, h, a)
    })
}

pub(crate) fn disc_keys(app: &App) -> Vec<String> {
    let Some((_, f, _, albums)) = disc_args(app).filter(|_| !app.cfg.settings.disc_grid) else {
        return Vec::new();
    };
    let (off, view) = app.scroll();
    disc_rows(app, albums, f)
        .take_while(|(y, _, _)| *y < off + 2.0 * view)
        .filter(|(y, h, _)| y + h > off - view)
        .map(|(_, _, a)| format!("album:{}", a.id))
        .collect()
}

fn disc_label(f: &str) -> &'static str {
    let g = GROUPS.iter().skip(1).find(|g| g.0 == f);
    g.map_or("All", |g| g.1)
}

pub fn disc_x(app: &App) -> f32 {
    let f = disc_args(app).map_or("all", |d| d.1);
    let order = ["Release date", "Name"][usize::from(app.disc_name)];
    let w = |s| theme::width(s, 14.0, Normal);
    app.lib_w() + 16.0 + (app.pane_w() + app.main_w()) / 2.0
        - PAD
        - w(order)
        - 24.0
        - 16.0
        - w(disc_label(f))
        - 18.0
        - 8.0
}

fn disc_tools<'a>(app: &'a App, a: &'a Artist, id: &str, f: &str) -> El<'a> {
    let open = app.menu_is(&MenuKind::Disc);
    let caret = [theme::fill::CARET, theme::fill::CARET_UP][usize::from(open)];
    let filter = row![txt(disc_label(f), 14.0), theme::filled(caret, 14.0)].spacing(4);
    let fg = [SUB, TEXT][usize::from(open)];
    let menu = Message::Menu(Box::new(MenuKind::Disc));
    let filter = link_btn(filter.align_y(Center), fg, menu);
    let view = [i::LIST, i::GRID][usize::from(app.cfg.settings.disc_grid)];
    let order = ["Release date", "Name"][usize::from(app.disc_name)];
    let order = picker(app, MenuKind::View, order, view);
    let w = app.main_w() - 2.0 * PAD - 280.0;
    let name = theme::ulink(&*a.name, w, 24.0, Bold, TEXT, go("artist", id));
    let r = row![name, Space::new().width(Fill), filter, order];
    r.spacing(16).align_y(Center).into()
}

fn discography(app: &App) -> Option<El<'_>> {
    let (id, f, a, albums) = disc_args(app)?;
    let head = container(disc_tools(app, a, id, f));
    let head = head.padding(Padding::new(PAD).top(68).bottom(0));
    let head = head.height(grid_y(app));
    if app.cfg.settings.disc_grid {
        let idx = disc_order(app, albums, f);
        let card = |n: usize| {
            let a = &albums[idx[n]];
            album_card(app, a, year_kind(a))
        };
        let (cols, cw) = app.grid();
        let g = grid(app, idx.len(), cols, cw + 52.0, grid_y(app), card);
        return Some(column![head, g].into());
    }
    let (off, view) = app.scroll();
    let (mut gap, mut col) = (0.0, Column::new().push(head));
    for (y, h, al) in disc_rows(app, albums, f) {
        if y + h < off - 200.0 || y > off + view + 200.0 {
            gap += h;
        } else {
            col = col.push(Space::new().height(gap));
            col = col.push(release(app, al, y));
            gap = 0.0;
        }
    }
    Some(col.push(Space::new().height(gap)).into())
}

fn release<'a>(app: &'a App, al: &'a Album, y: f32) -> El<'a> {
    let key = format!("album:{}", al.id);
    let songs = app.data::<(Album, Vec<Song>)>(&key).map(|x| &x.1[..]);
    let songs = songs.filter(|s| !s.is_empty());
    let n = songs.map_or(al.song_count as usize, <[Song]>::len);
    let c = cols(app, true, false, n);
    let ((off, view), top) = (app.scroll(), y + DISC_HEAD);
    let (lo, hi) = span(off - top, off + view - top, app.row_h(), n, 6);
    let year = (al.year > 0).then(|| al.year.to_string());
    let count = Some(plural(al.song_count, "song"));
    let meta = [Some(kind(al).0.to_string()), year, count];
    let meta = meta.into_iter().flatten().collect::<Vec<_>>().join(DOT);
    let nw = app.main_w() - 3.0 * PAD - 168.0;
    let on = app.star_state(1, &al.id).unwrap_or(al.starred);
    let open = Message::Nav(key.clone());
    let art = link_btn(cover(app, &al.cover, 136.0, false), TEXT, open.clone());
    let on_ctx = app.ctx == key && app.current_song().is_some();
    let play = i(play_icon(app, on_ctx), 14.0).color(BG);
    let play = theme::sq(play.center(), 32.0);
    let play = play.style(theme::btn([TEXT; 3], [BG; 3], 16.0));
    let play = play.on_press(match on_ctx {
        true => Message::Toggle,
        false => Message::PlayCtx(key.clone(), 0),
    });
    let menu = dots(MenuKind::Album(Box::new(al.clone())));
    let heart = container(heart_btn(1, &al.id, on, 24.0)).width(24);
    let acts = row![play, heart, container(menu).width(24)].spacing(16);
    let name = theme::ulink(&*al.name, nw, 32.0, Bold, TEXT, open);
    let info = column![name, sub(meta, 14.0), Space::new().height(Fill)];
    let info = info.push(acts.align_y(Center)).spacing(8).height(136);
    let info = info.padding(padding::bottom(8));
    let head = row![art, info].spacing(PAD);
    let tagged = songs.is_some_and(|v| v.iter().all(|s| s.track > 0));
    let rows = (lo..hi).map(|k| -> El<'a> {
        let Some(s) = songs else {
            let r = row![blk(16.0, 14.0, 4.0), blk(240.0, 14.0, 4.0)].spacing(16);
            let r = container(r.align_y(Center)).padding([0.0, PAD + 16.0]);
            return r.center_y(app.row_h()).into();
        };
        let t = track(app, &s[k], k, &key, c, tagged);
        container(t).padding([0.0, PAD]).into()
    });
    let head = head.padding(Padding::from([0.0, PAD]).left(PAD + 32.0));
    let head = head.height(136);
    let head = column![head, Space::new().height(34)];
    let list = gaps(lo, hi, n, app.row_h(), rows);
    let head = head.push(table_head(app, c, 16.0)).push(list);
    head.push(Space::new().height(64)).into()
}

fn state<'a>(app: &'a App, key: &str) -> Option<El<'a>> {
    if let Some(e) = app.data::<String>(key) {
        let retry = pill(bold("Try again", 14.0), task(App::retry));
        let col = column![bold("Could not load this page.", 24.0), sub(e, 14.0), retry];
        let col = container(col.spacing(16).align_x(Center));
        return Some(col.center_x(Fill).padding(80).into());
    }
    let lib = app.pending.contains("lib#0") && !app.cache.contains_key("lib");
    if (app.cache.contains_key(key) && !(key == "home" && lib))
        || (app.route == key && app.seeds.contains_key(key))
    {
        return None;
    }
    Some(skeleton(app, key))
}

fn skeleton<'a>(app: &'a App, key: &str) -> El<'a> {
    if key == "home" {
        let ((n, tw, th, gap), (k, cw)) = (home_tiles(app), app.grid());
        let r = || Row::with_children((0..n).map(|_| blk(tw, th, 4.0))).spacing(gap);
        let pad = Padding::from([0.0, PAD]).bottom(16);
        let tiles = container(column![r(), r()].spacing(gap)).padding(pad);
        let card = || {
            let lines = column![blk(cw * 0.7, 14.0, 4.0), blk(cw * 0.5, 12.0, 4.0)].spacing(8);
            let col = column![blk(cw - 24.0, cw - 24.0, 6.0), lines].spacing(12);
            container(col).padding(12).width(cw).into()
        };
        let sh = || {
            let head = container(blk(180.0, 22.0, 4.0)).padding([0.0, PAD]);
            let row = container(Row::with_children((0..k).map(|_| card())));
            column![head, row.padding([0, 12])].spacing(12).into()
        };
        let col = column![tiles].extend((0..2).map(|_| sh())).spacing(40);
        return col.padding([PAD, 16.0]).width(Fill).into();
    }
    let px = art_px(app);
    let b = |w, h| blk(w, h, 4.0);
    let lines = column![b(80.0, 14.0), b(360.0, 56.0), b(220.0, 14.0)];
    let rows = (0..6).map(|_| {
        let lines = column![b(240.0, 14.0), b(140.0, 12.0)].spacing(8);
        let r = row![b(40.0, 40.0), lines].spacing(12);
        r.align_y(Center).into()
    });
    let hero = row![blk(px, px, 6.0), lines.spacing(12)].spacing(PAD);
    let col = column![hero.align_y(iced::Bottom), blk(56.0, 56.0, 28.0)].extend(rows);
    col.spacing(PAD).padding(PAD).width(Fill).into()
}

pub fn route(app: &App) -> (El<'_>, Option<El<'_>>) {
    let r = app.route.as_str();
    let (kind, arg) = r.split_once(':').unwrap_or((r, ""));
    let plain = matches!(kind, "settings" | "lyrics" | "search" | "genres" | "login");
    let failed = arg.is_empty() && app.data::<String>("genres").is_some();
    if (!plain || (matches!(kind, "search" | "genres") && (!arg.is_empty() || failed)))
        && let Some(s) = state(app, &app.key_of(r))
    {
        return (s, None);
    }
    let missing = || container(sub("This page does not exist.", 14.0)).padding(40);
    let mut header = None;
    let page = match kind {
        "home" => home(app),
        "album" | "playlist" | "liked" | "songs" => detail_of(app).map(|(p, songs, c)| {
            header = Some((p.title, p.color, (!songs.is_empty()).then_some(c)));
            detail(app, p, songs, c)
        }),
        "artist" => artist(app),
        "discography" => discography(app),
        "search" | "genres" => search(app, arg),
        "albums" | "genre" | "artists" => Some(library(app, kind, arg)),
        "folders" | "folder" | "radio" => Some(folders(app)),
        "lyrics" => Some(lyrics(app)),
        "settings" => Some(settings(app)),
        "profile" => profile(app),
        _ => Some(missing().into()),
    };
    if page.is_some() && app.covers.wait && !plain && app.covers.loading() {
        return (skeleton(app, r), None);
    }
    (
        match (page, kind) {
            (Some(p), "albums" | "artists" | "discography" | "search" | "genres") => mid(p),
            (Some(p), "folders" | "folder" | "radio") => mid(p),
            (p, _) => p.unwrap_or_else(|| Space::new().into()),
        },
        sticky(app, header),
    )
}

pub fn home_tiles(app: &App) -> (usize, f32, f32, f32) {
    let w = app.main_w() - 80.0;
    let n = if w >= 720.0 { 4 } else { 2 };
    let fit = |gap: f32| (w - gap * (n - 1) as f32) / n as f32;
    let th = match fit(12.0) {
        t if t >= 400.0 => 80.0,
        t if t >= 280.0 => 64.0,
        _ => 48.0,
    };
    let gap = [8.0, 12.0][usize::from(th > 48.0)];
    (n, fit(gap), th, gap)
}

fn home<'a>(app: &'a App) -> Option<El<'a>> {
    let h = app.data::<Home>("home")?;
    let pls = app.data::<Lib>("lib").map_or(&[][..], |l| &l.playlists[..]);
    let (n, tw, th, gap) = home_tiles(app);
    let big = th > 48.0;
    let mut c = h[0].first().map_or(GREY, |a| head_color(app, &a.cover));
    let mut tile = |art: El<'a>, name: &'a str, cid: &str, k: Option<MenuKind>| -> El<'a> {
        let route = match &k {
            Some(MenuKind::Playlist(p)) => format!("playlist:{}", p.id),
            Some(MenuKind::Album(a)) => format!("album:{}", a.id),
            _ => "liked".into(),
        };
        let name = ell(name, tw - th - 56.0, [14.0, 16.0][usize::from(big)], Bold);
        let body = row![art, name].spacing([8, 16][usize::from(big)]);
        let idle = [0.1, 0.2][usize::from(app.menu_on(&route))];
        let style = theme::btn([idle, 0.2, 0.3].map(theme::tint), [TEXT; 3], 4.0);
        let b = button(body.align_y(Center)).padding(0).width(tw).height(th);
        let b = b.clip(true).style(style);
        let b = b.on_press(Message::Nav(route.clone()));
        let ctx = route.clone();
        let play = move |k| {
            let play = play_btn(app, [32.0, 48.0][usize::from(big)], &ctx, k);
            let play = container(play).align_right(Fill).center_y(th);
            play.padding([0, 8]).into()
        };
        let menu = k.map_or(Message::Noop, |k| Message::Menu(Box::new(k)));
        let m = mouse_area(play_over(app, b.into(), play, &route)).on_right_press(menu);
        let tag = format!("tile:{route}");
        if app.hover.as_ref() == Some(&tag) {
            c = if cid.is_empty() {
                LIKED
            } else {
                head_color(app, cid)
            };
        }
        hov(m, tag, None).into()
    };
    let pins = pls.iter().take(3);
    let pins = pins.map(|p| (&p.cover, &*p.name, MenuKind::Playlist(p.clone())));
    let recent = h[0].iter();
    let recent = recent.map(|a| (&a.cover, &*a.name, MenuKind::Album(Box::new(a.clone()))));
    let rest = pins.chain(recent);
    let liked = tile(liked_art(th), "Liked Songs", "", None);
    let rest = rest.map(|(c, n, k)| tile(cover(app, c, th, false), n, c, Some(k)));
    let mut tiles = std::iter::once(liked).chain(rest).take(8);
    let rows = std::iter::from_fn(|| {
        let r: Vec<El> = tiles.by_ref().take(n).collect();
        (!r.is_empty()).then(|| Row::with_children(r).spacing(gap).into())
    });
    let rows: Vec<_> = rows.collect();
    let (k, cw) = app.grid();
    let (off, view) = app.scroll();
    let height = cw + 52.0 + 8.0 + 24.0 * 1.3;
    let mut y = PAD + rows.len() as f32 * (th + gap) - gap + 16.0 + 40.0;
    let mut show = |title: &'static str,
                    all: Option<String>,
                    cards: &mut dyn ExactSizeIterator<Item = El<'a>>| {
        let h = if cards.len() == 0 { 0.0 } else { height };
        let near = (off - height - 40.0..off + view + height + 40.0).contains(&y);
        y += h + 40.0;
        if near {
            shelf(title, all, cards)
        } else {
            Space::new().height(h).into()
        }
    };
    let shelves = [
        ("Recently played", "recent"),
        ("Recently added", "newest"),
        ("Most played", "frequent"),
        ("Random picks", "random"),
    ];
    let shelves = shelves.into_iter().zip(h).map(|((t, s), l)| {
        let mut cards = l
            .iter()
            .take(k)
            .map(|a| album_card(app, a, a.artist.as_ref()));
        show(t, Some(format!("albums:{s}")), &mut cards)
    });
    let tiles = Column::from_vec(rows).spacing(gap);
    let tiles = container(tiles).padding(Padding::from([0.0, PAD]).bottom(16));
    let col = column![tiles].extend(shelves);
    let mut cards = pls.iter().take(k).map(|p| playlist_card(app, p));
    let col = col
        .push(show("Your playlists", None, &mut cards))
        .spacing(40);
    let c = theme::limit(c, theme::HEAD);
    Some(fade(theme::dim(c, 0.4), 256.0, col.padding([PAD, 16.0])))
}

struct Page<'a> {
    art: El<'a>,
    kind: &'static str,
    title: &'a str,
    meta: El<'a>,
    color: Color,
    extra: Vec<El<'a>>,
}

fn page<'a>(app: &App, p: Page<'a>, body: El<'a>) -> El<'a> {
    let px = art_px(app);
    let title = |tw: f32| huge(p.title, tw);
    let low = theme::limit(p.color, theme::DEEP);
    let bg = [(0.0, theme::limit(p.color, theme::HEAD)), (1.0, low)];
    let hero: El = if let Some(key) = &banner(app) {
        let bh = banner_h(app);
        let img = app.image(key, 640);
        let img = img.map(|h| image(h).width(Fill).height(bh));
        let img = img.map(|i| i.content_fit(iced::ContentFit::Fill));
        let a = |x| BG.scale_alpha(x);
        let dim = bands(&[(0.0, CLEAR), (0.5, a(0.1)), (1.0, a(0.6))]);
        let dim = container(dim).height(bh);
        let text = column![title(app.main_w() - 2.0 * PAD), p.meta].spacing(8);
        let text = container(text).padding(PAD);
        let text = mid(text.width(Fill).height(bh).align_bottom(bh));
        let back = container(bands(&bg)).width(Fill).height(bh);
        stack![back].push(img).push(dim).push(text).into()
    } else {
        let id = app.route.strip_prefix("playlist:");
        let edit = id.filter(|id| app.playlist(id).is_some_and(|p| app.owns(p)));
        let edit = edit.map(|id| Message::Modal(id.into(), 1));
        let click = |e: El<'a>| -> El<'a> {
            let hand = iced::mouse::Interaction::Pointer;
            match edit.clone() {
                Some(m) => mouse_area(e).on_press(m).interaction(hand).into(),
                None => e,
            }
        };
        let kind = (!p.kind.is_empty()).then(|| txt(p.kind, 14.0).font(theme::fw(Medium)));
        let name = click(title(app.main_w() - 3.0 * PAD - px).into());
        let line = |e: El<'a>, gap: f32| container(e).padding(padding::left(2).bottom(gap));
        let kind = kind.map(|k| line(k.into(), 6.0));
        let info = column![kind, name, Space::new().height(13), line(p.meta, 0.0)];
        let art = container(click(p.art)).padding(padding::bottom(2));
        let hero = row![art, info].spacing(PAD - 2.0).align_y(iced::Bottom);
        let hero = container(hero).padding(Padding::new(PAD).top(72.0).bottom(22));
        let hero = hero.width(Fill);
        back(&bg, 0.0, mid(hero.height(hero_h(app))))
    };
    let compact = app.cfg.settings.compact;
    let pl = app.data::<(Playlist, Vec<Song>)>(&app.route);
    let pl = pl.is_some_and(|(p, s)| s.is_empty() && p.song_count == 0);
    let none = app.data::<(Vec<Song>, usize)>(&app.route);
    let none = none.is_some_and(|x| x.1 == 0)
        || app.data::<Vec<u32>>(&app.route).is_some_and(Vec::is_empty)
        || app.route == "liked" && app.data::<Lib>("lib").is_some_and(|l| l.songs.is_empty());
    let empty = app.route == "profile" || pl || none;
    let tables = ["album", "playlist", "liked", "songs"];
    let view = (!empty && tables.contains(&app.route.split(':').next().unwrap_or(""))).then(|| {
        let label = match app.route.starts_with("playlist:") {
            true => ORDER[usize::from(app.pl_sort & 15)],
            false => ["List", "Compact"][usize::from(compact)],
        };
        let glyph = [i::LIST, i::COMPACT][usize::from(compact)];
        container(picker(app, MenuKind::View, label, glyph)).padding(padding::right(8))
    });
    let bar = Row::new().push((!empty).then(|| play_btn(app, 56.0, &app.route, 1.0)));
    let shuffle = Message::PlayCtx(app.route.clone(), 1);
    let bar = bar.push((!empty).then(|| tool_btn(i(i::SHUFFLE_BIG, 32.0), shuffle)));
    let bar = bar.extend(p.extra).push(view).spacing(PAD);
    let bar = container(bar.align_y(Center)).center_y(BAR);
    let bar = bar.padding([0.0, PAD]);
    let top = Color::from_rgb(
        low.r * 0.7 + 0.3 * theme::PANEL.r,
        low.g * 0.7 + 0.3 * theme::PANEL.g,
        low.b * 0.7 + 0.3 * theme::PANEL.b,
    );
    let rest = fade(top, 173.0, column![bar, body]);
    column![hero, rest].into()
}

fn initial(name: &str) -> (char, Color) {
    let first = name.chars().next().map_or('?', |c| c.to_ascii_uppercase());
    (first, theme::hue(first as usize))
}

pub fn avatar<'a>(name: &str, px: f32) -> iced::widget::Container<'a, Message> {
    let (first, color) = initial(name);
    let c = container(bold(first, px * 0.42).color(BG).center()).center(px);
    c.style(fill(color, px / 2.0))
}

fn meta<'a>(lead: impl Into<El<'a>>, rest: String) -> El<'a> {
    row![lead.into(), sub(rest, 14.0)].align_y(Center).into()
}

fn detail_of(app: &App) -> Option<(Page<'_>, Rows<'_, Song>, Cols)> {
    let key = app.route.as_str();
    let px = art_px(app);
    if let Some((a, songs)) = app.data::<(Album, Vec<Song>)>(key) {
        let names = a.artists.iter().map(|x| (&*x.id, &*x.name));
        let mut names: Vec<_> = names.collect();
        if names.is_empty() {
            names.push((&a.artist_id, &a.artist));
        }
        let face = a.artists.first().map(|x| &*x.cover);
        let face = face.filter(|c| !c.is_empty()).unwrap_or(&a.artist_id);
        let links = names.iter().enumerate().map(|(n, (id, name))| {
            let x = [0.0, theme::width(DOT, 14.0, Bold)][usize::from(n > 0)];
            let w = theme::width(name, 14.0, Bold);
            let name = format!("{}{name}", if n > 0 { DOT } else { "" });
            let b = link_btn(bold(name, 14.0), TEXT, go("artist", id));
            theme::underline(b, x, w, 14.0)
        });
        let face = (names.len() == 1).then(|| cover(app, face, 24.0, true));
        let links = Row::with_children(links).height(24).align_y(Center);
        let lead = row![face, links].spacing(8);
        let year = (a.year > 0).then(|| format!("{DOT}{}", a.year));
        let (year, len) = (year.unwrap_or_default(), fmt_long(a.duration));
        let rest = format!("{year}{DOT}{}, {len}", plural(a.song_count, "song"));
        let liked = app.star_state(1, &a.id).unwrap_or(a.starred);
        let heart = heart_btn(1, &a.id, liked, 32.0);
        let p = Page {
            art: glow(cover(app, &a.cover, px, false)),
            kind: kind(a).0,
            title: &a.name,
            meta: meta(lead.align_y(Center), rest),
            color: head_color(app, &a.cover),
            extra: vec![
                heart,
                dots(MenuKind::Album(Box::new(a.clone()))),
                Space::new().width(Fill).into(),
            ],
        };
        let c = cols(app, true, false, songs.len().max(a.song_count as usize));
        let w = c.0 + c.1;
        let fr = (app.main_w() - 2.0 * PAD - 80.0 - c.3) / 7.0;
        let c = [c, (4.0 * fr, w - 4.0 * fr, c.2, c.3)][usize::from(c.1 > 0.0)];
        return Some((p, Rows(songs, None), c));
    }
    if let Some((p, songs)) = app.data::<(Playlist, Vec<Song>)>(key) {
        let len = fmt_long(p.duration);
        let rest = match p.song_count {
            0 => String::new(),
            n => format!("{DOT}{}, {len}", plural(n, "song")),
        };
        let shut = |m| tool_btn(i(i::SEARCH, 20.0), m).into();
        let find = find_box(app, "Search in playlist", "plfind", 220.0, shut);
        let some = !songs.is_empty() || p.song_count > 0;
        let comment = (!p.comment.is_empty()).then(|| sub(&p.comment, 14.0));
        let owner = row![avatar(&p.owner, 24.0), bold(&p.owner, 14.0)].spacing(8);
        let meta = column![comment, meta(owner.align_y(Center), rest)];
        let page = Page {
            art: glow(cover(app, &p.cover, px, false)),
            kind: ["Private Playlist", "Public Playlist"][usize::from(p.public)],
            title: &p.name,
            meta: meta.spacing(8).into(),
            color: head_color(app, &p.cover),
            extra: vec![
                dots(MenuKind::Playlist(p.clone())),
                Space::new().width(Fill).into(),
                some.then_some(find).into(),
            ],
        };
        let songs = app.songs_of(key).map_or(Rows(songs, None), |x| x.0);
        let n = songs.len().max(p.song_count as usize);
        return Some((page, songs, cols(app, true, true, n)));
    }
    let liked = key == "liked";
    let (items, _) = app
        .songs_of(key)
        .filter(|_| liked || key.split(':').next() == Some("songs"))?;
    let total = app.data::<(Vec<Song>, usize)>(key).map_or(0, |x| x.1);
    let server = app.session.as_ref().map(|s| &s.server);
    let (user, native) = server.map_or(("", false), |s| (s.user.as_str(), s.native));
    let n = total.max(items.len());
    let len = (liked && n > 0).then(|| {
        let l = app.data::<Lib>("lib").expect("loaded liked songs");
        let seconds = l
            .duration
            .get_or_init(|| l.songs.iter().map(|s| s.duration).sum());
        format!(", {}", fmt_long(*seconds))
    });
    let count = (liked || native).then(|| {
        let songs = plural(n as u32, "song");
        format!("{DOT}{songs}{}", len.unwrap_or_default())
    });
    const SORTS: [(&str, &str); 8] = [
        ("name", "Title"),
        ("artist", "Artist"),
        ("album", "Album"),
        ("newest", "Recently added"),
        ("recent", "Recently played"),
        ("frequent", "Most played"),
        ("year", "Year"),
        ("rating", "Rating"),
    ];
    let sort = (!liked && native).then(|| {
        let cur = key.strip_prefix("songs:").unwrap_or("name");
        let on = SORTS.iter().find(|(k, _)| *k == cur).map(|(_, l)| *l);
        let to = |l: &str| SORTS.iter().find(|(_, x)| *x == l).expect("a sort label").0;
        let sort = pick_list(SORTS.map(|(_, l)| l), on, move |l| go("songs", to(l)));
        let sort = sort.text_size(14).padding([8, 12]);
        sort.style(theme::pick(true)).menu_style(theme::pick_menu)
    });
    let heads = [
        ("Library", "Songs", color!(0x1e6b52)),
        ("Playlist", "Liked Songs", LIKED),
    ];
    let (kind, title, color) = heads[usize::from(liked)];
    let art = match liked {
        true => glow(liked_art(px)),
        false => glow(art(px, i(i::MUSIC, 0.0).color(ACCENT), SONGS_BG)),
    };
    let owner = row![avatar(user, 24.0), bold(user, 14.0)].spacing(8);
    let meta = meta(owner.align_y(Center), count.unwrap_or_default());
    let mut extra = vec![Space::new().width(Fill).into()];
    extra.extend(sort.map(Into::into));
    let page = Page {
        art,
        kind,
        title,
        meta,
        color,
        extra,
    };
    Some((page, items, cols(app, true, true, n)))
}

fn finder<'a>(app: &'a App, p: &'a Playlist, empty: bool) -> El<'a> {
    if !empty && (app.panel == 4 || app.pl_more.is_none()) {
        let m = (app.panel != 4).then_some(Message::Panel(4));
        let open = button(bold("Find more", 14.0)).padding(0);
        let open = open.style(theme::link(TEXT));
        return container(open.on_press_maybe(m))
            .padding([16.0, PAD])
            .into();
    }
    let q = app.pl_more.as_deref().unwrap_or("");
    let x = (!empty).then(|| tool_btn(i(i::X, 24.0), act(|a| a.pl_more = None)));
    let head = bold("Find songs for your playlist", 24.0).width(Fill);
    let head = row![head, x].align_y(Center);
    let style = theme::input([ELEVATED; 2], [ELEVATED; 2], [0.0; 2], 4.0);
    let field = find_input(q, "plmore").width(360).size(14).style(style);
    let w = (app.main_w() - 2.0 * PAD - 200.0) / 2.0;
    let rows = finder_songs(app).map(|s| {
        let art = cover(app, &s.cover, 40.0, false);
        let add = Message::PlAdd(p.id.clone(), vec![s.id.clone()]);
        let add = pill(bold("Add", 14.0), add);
        let album = container(theme::ell(&*s.album, w - 16.0, 14.0, Normal).color(SUB)).width(w);
        let r = row![
            media(art, &s.title, &*s.artist, w - 52.0, TEXT),
            album,
            Space::new().width(Fill),
            add
        ];
        let r = container(r.spacing(12).align_y(Center)).padding([4, 8]);
        hot_row(app, format!("add:{}", s.id), r)
    });
    let col = column![head, field.padding([10, 12])].spacing(16);
    let col = col.push(Column::with_children(rows));
    container(col.spacing(16)).padding([16.0, PAD]).into()
}

pub fn more_by<'a>(app: &'a App, a: &Album) -> Vec<&'a Album> {
    let key = format!("artist:{}", a.artist_id);
    let all = app.data::<(Artist, Vec<Album>)>(&key);
    let all = all.map_or(&[][..], |x| &x.1[..]);
    all.iter()
        .filter(|x| x.id != a.id)
        .take(app.grid().0)
        .collect()
}

fn detail<'a>(app: &'a App, p: Page<'a>, songs: Rows<'a, Song>, c: Cols) -> El<'a> {
    let loaded = app.route == "liked" || app.cache.contains_key(&app.route);
    let y0 = list_y(app);
    let (pl, edits) = (own_pl(app), app.mine_pl(&app.route));
    let empty = edits && pl.is_some_and(|(p, s)| s.is_empty() && p.song_count == 0);
    let liked = app.route == "liked";
    let tools = pl.filter(|_| !empty).map(|(p, _)| {
        let pill = |c, label, on: bool, m| {
            let r = row![i(c, 16.0), bold(label, 14.0)].spacing(8);
            let k = usize::from(on);
            let bg = [[0.1, 0.2, 0.2].map(theme::tint), [TEXT; 3]][k];
            let b = button(r.align_y(Center)).padding(Padding::new(6.0).left(12).right(16));
            b.style(theme::solid(bg, [TEXT, BG][k])).on_press(m)
        };
        let add = edits.then(|| pill(i::PLUS, "Add", app.panel == 4, Message::Panel(4)));
        let edit = Message::Modal(p.id.clone(), 1);
        let edit = pill(i::PENCIL, "Name & details", false, edit);
        container(row![add, edit].spacing(8)).padding(Padding::new(PAD).top(6).bottom(6))
    });
    let head = (!empty && !(liked && songs.is_empty())).then(|| table_head(app, c, 16.0));
    let body = column![tools, head];
    let body = body.push(vlist(app, &songs, &app.route, c, y0));
    let none = (loaded && songs.is_empty() && !empty).then(|| -> El<'a> {
        if !liked {
            return container(sub("There are no songs to show.", 16.0))
                .padding(PAD)
                .into();
        }
        let title = bold("Songs that you like show here", 32.0);
        let hint = txt("To save a song, click the plus icon.", 16.0);
        container(blank(None, title, hint, "Find songs"))
            .center_x(Fill)
            .padding(64)
            .into()
    });
    let body = body.push(none);
    let find = pl.filter(|_| edits && (loaded || empty));
    let body = body.push(find.map(|(p, _)| finder(app, p, empty)));
    let foot = app
        .data::<(Album, Vec<Song>)>(&app.route)
        .filter(|_| loaded)
        .map(|(a, _)| {
            let day = Some(date(&a.release_date, true)).filter(|d| !d.is_empty());
            let day = day.or((a.year > 0).then(|| a.year.to_string()));
            let year = Some(a.year).filter(|&y| y > 0).map(|y| format!("{y} "));
            let year = year.unwrap_or_default();
            let label =
                (!a.labels.is_empty()).then(|| format!("\u{2117} {year}{}", a.labels.join(", ")));
            let notes = column![day.map(|d| sub(d, 14.0)), label.map(|l| sub(l, 12.0))].spacing(2);
            let year = |x: &Album| match x.year {
                0 => String::new(),
                y => y.to_string(),
            };
            let more = more_by(app, a).into_iter();
            let more = more.map(|x| album_card(app, x, year(x)));
            let all = Some(format!("discography:{}", a.artist_id));
            let more = shelf(format!("More by {}", a.artist), all, more);
            let notes = container(notes).padding(Padding::from([0.0, PAD]).top(9));
            column![notes, more]
                .spacing(66)
                .padding(padding::bottom(PAD))
        });
    page(app, p, body.push(foot).into())
}

fn blank<'a>(
    icon: Option<El<'a>>,
    title: text::Text<'a>,
    hint: text::Text<'a>,
    find: &'a str,
) -> El<'a> {
    let find = button(bold(find, 16.0)).padding([12, 32]);
    let find = find.style(theme::solid([TEXT, color!(0xf0f0f0), color!(0xb7b7b7)], BG));
    let find = find.on_press(Message::Nav("search".into()));
    let top = [16, 32][usize::from(icon.is_some())];
    let head = column![icon, title].spacing(40);
    let col = column![
        head.align_x(Center),
        hint.align_x(Center),
        container(find).padding(padding::top(top))
    ];
    col.spacing(8).align_x(Center).into()
}

fn sticky<'a>(app: &'a App, header: Option<(&'a str, Color, Option<Cols>)>) -> Option<El<'a>> {
    let off = app.scrolls.get(&app.route).map_or(0.0, |s| s.0);
    let bar = |c: El<'a>, bg: Color| {
        let c = mid(container(c).padding([0, 16]).center_y(64).width(Fill));
        container(c).style(fill(bg, 0.0))
    };
    if lyric_line(app) == usize::MAX - 1 {
        let t = bold("Show the current line", 14.0);
        let b = button(t).padding([10, 20]);
        let b = b.on_press(act(|a| a.lyric = true));
        let b = b.style(theme::btn([TEXT; 3], [BG; 3], 500.0));
        let b = container(b).center_x(Fill).align_bottom(Fill);
        return Some(b.padding(24).into());
    }
    if let Some((id, f, a, albums)) = disc_args(app) {
        if off <= grid_y(app) - 120.0 {
            return None;
        }
        let tools = container(disc_tools(app, a, id, f)).padding([0.0, PAD]);
        let tools = mid(tools.center_y(56).width(Fill));
        let tools = container(tools).style(fill(theme::PANEL, 0.0));
        if app.cfg.settings.disc_grid {
            return Some(column![Option::<El>::None, tools].into());
        }
        let al = disc_rows(app, albums, f)
            .find(|r| r.0 + r.1 > off + 120.0)?
            .2;
        let key = format!("album:{}", al.id);
        let title = ell(&*al.name, app.main_w() - 120.0, 24.0, Bold);
        let head = row![play_btn(app, 48.0, &key, 1.0), title].spacing(8);
        let head = head.align_y(Center);
        let head = bar(
            head.into(),
            theme::limit(head_color(app, &al.cover), theme::DEEP),
        );
        return Some(column![head, tools].into());
    }
    if off <= hero_h(app) - 24.0 {
        return None;
    }
    if app.route == "profile" {
        let user = app.session.as_ref().map_or("", |s| s.server.user.as_str());
        let t = ell(user, app.main_w() - 2.0 * PAD, 24.0, Bold);
        let bg = theme::limit(initial(user).1, theme::DEEP);
        return Some(bar(t.into(), bg).into());
    }
    let artist = app.data::<(Artist, Vec<Album>)>(&app.route);
    let (title, color, cols, banner, some) = match artist {
        Some((a, _)) => {
            let b = banner(app);
            let color = head_color(app, b.as_deref().unwrap_or(&a.cover));
            (&a.name[..], color, None, b.is_some(), true)
        }
        None => {
            let (title, color, cols) = header?;
            (title, color, cols, false, cols.is_some())
        }
    };
    let top = [hero_h(app), banner_h(app)][usize::from(banner)];
    if off <= top - 24.0 {
        return None;
    }
    let title = ell(title, app.main_w() - 120.0, 24.0, Bold);
    let play = some.then(|| play_btn(app, 48.0, &app.route, 1.0));
    let head = Row::new().push(play).push(title).spacing(8).align_y(Center);
    let head = bar(head.into(), theme::limit(color, theme::DEEP));
    let cols = cols.filter(|_| off > list_y(app) - HEAD - 64.0);
    let cols = cols.map(|c| table_head(app, c, 0.0));
    let cols = cols.map(|c| container(mid(c)).style(fill(ELEVATED, 0.0)));
    Some(column![head].push(cols).into())
}

pub fn plain(html: &str) -> String {
    let parts = html.split('<').enumerate();
    let parts = parts.map(|(n, p)| [p, p.split_once('>').map_or("", |x| x.1)][usize::from(n > 0)]);
    parts.collect::<String>().trim().to_string()
}

pub fn public(app: &App) -> impl Iterator<Item = &Playlist> {
    let pls = app.data::<Lib>("lib").map_or(&[][..], |l| &l.playlists[..]);
    pls.iter().filter(|p| p.public && app.owns(p))
}

fn profile(app: &App) -> Option<El<'_>> {
    let (artists, songs) = app.data::<(Vec<Artist>, Vec<Song>)>("profile")?;
    let user = app.session.as_ref().map_or("", |s| s.server.user.as_str());
    let k = app.grid().0;
    let head = |t, all| {
        let hint = container(sub("Only visible to you", 14.0)).padding([0.0, PAD]);
        column![heading(t, all), hint].spacing(4)
    };
    let cards = artists.iter().take(k).map(|a| artist_card(app, a));
    let cards = container(Row::with_children(cards)).padding([0, 12]);
    let top = (!artists.is_empty()).then(|| column![head("Top artists", None), cards].spacing(8));
    let c = cols(app, true, false, songs.len());
    let rows = songs.iter().enumerate();
    let rows =
        rows.map(|(n, s)| container(track(app, s, n, "profile", c, false)).padding([0.0, PAD]));
    let rows = Column::with_children(rows.map(Into::into));
    let tracks = (!songs.is_empty())
        .then(|| column![head("Top tracks", Some("songs:frequent".into())), rows].spacing(17));
    let pls = public(app).collect::<Vec<_>>();
    let cards = pls.iter().take(k).map(|p| playlist_card(app, p));
    let shelf = shelf("Public Playlists", None, cards);
    let body = column![top, tracks, shelf].spacing(40);
    let body = body.padding(padding::top(17).bottom(PAD * 2.0));
    let p = Page {
        art: avatar(user, art_px(app)).into(),
        kind: "Profile",
        title: user,
        meta: sub(plural(pls.len() as u32, "Public Playlist"), 14.0)
            .color(TEXT)
            .into(),
        color: initial(user).1,
        extra: vec![tip(
            tool_btn(i(i::SETTINGS, 28.0), Message::Nav("settings".into())),
            "Go to settings",
            iced::widget::tooltip::Position::Top,
        )],
    };
    Some(page(app, p, body.into()))
}

fn artist(app: &App) -> Option<El<'_>> {
    let key = app.route.as_str();
    let data = app.page(key)?;
    let (a, albums) = data.downcast_ref::<(Artist, Vec<Album>)>()?;
    let id = &key["artist:".len()..];
    let top = app.data::<Vec<Song>>(&format!("top:{id}"));
    let top = top.map_or(&[][..], |v| &v[..]);
    let info = app.data::<Info>(&format!("info:{id}"));
    let counts = [(a.album_count, "album"), (a.song_count, "song")];
    let counts = counts.into_iter().filter(|x| x.0 > 0);
    let counts = counts.map(|(n, w)| plural(n, w));
    let counts = counts.collect::<Vec<_>>().join(DOT);
    let on = app.star_state(0, &a.id).unwrap_or(a.starred);
    let all = app.popular_all;
    let n = if all { 10 } else { 5 }.min(top.len());
    let w = app.main_w() - 2.0 * PAD;
    let parts = ((w + PAD) / 204.0).floor();
    let newest = albums.first().filter(|_| parts >= 6.0 && !top.is_empty());
    let cut = newest.map_or(0.0, |_| 3.0 * (w + PAD) / parts);
    let plays_end = (0.664 * (w - cut) + 21.5).min(0.577 * (w - cut) + 102.0);
    let c3 = (plays_end - 186.0, 120.0, 0.0, 18.0);
    let more = (top.len() > 5).then(|| {
        let label = bold(if all { "Show less" } else { "See more" }, 14.0);
        let b = button(label).padding(16).style(theme::link(SUB));
        let b = b.on_press(act(|a| a.popular_all = !a.popular_all));
        container(b).padding(Padding::from([0.0, PAD]).bottom(19))
    });
    let rows = top.iter().take(n).enumerate();
    let rows = rows.map(|(k, s)| track(app, s, k, key, c3, false));
    let edge = padding::left(PAD).right(if newest.is_some() { 0.0 } else { PAD });
    let rows = rows.map(|t| container(t).padding(edge).into());
    let rows = Column::with_children(rows).push(more);
    let popular = column![heading("Popular", None), rows];
    let k = app.grid().0;
    let options = (k, app.disc_chip);
    let choices = App::page_index(
        data,
        &app.shelf,
        |o| *o == options,
        || {
            let groups = GROUPS.map(|(g, _)| g == "all" || albums.iter().any(|x| kind(x).1 == g));
            (options, (groups, shelf_rows(albums, k, app.disc_chip)))
        },
    );
    let chips = GROUPS.iter().enumerate().filter(|(i, _)| choices.0[*i]);
    let chips = chips.map(|(n, (_, l))| {
        let m = act(move |a| a.disc_chip = n as u8);
        theme::chip_btn(l, app.disc_chip as usize == n, m)
    });
    let latest = |n: usize, x: &Album| match (n, app.disc_chip) {
        (0, 0) => format!("Latest Release{DOT}{}", kind(x).0),
        _ => year_kind(x),
    };
    let shelf_cards = choices.1.iter().map(|&i| &albums[i]).enumerate();
    let shelf_cards = shelf_cards.map(|(n, x)| album_card(app, x, latest(n, x)));
    let all = format!("discography:{id}:{}", GROUPS[app.disc_chip as usize].0);
    let chips = container(Row::with_children(chips).spacing(8)).padding([0.0, PAD]);
    let discog = column![heading("Discography", Some(all)), chips];
    let discog = discog
        .push(container(Row::with_children(shelf_cards)).padding(Padding::from([0, 12]).top(4)));
    let similar = info.map_or(&[][..], |i| &i.similar[..]).iter().take(k);
    let similar = similar.map(|x| artist_card(app, x));
    let similar = shelf("Similar artists", None, similar);
    let appears = app.data::<Vec<Album>>(&format!("appears:{id}"));
    let appears = appears.into_iter().flatten().take(k);
    let appears = appears.map(|x| album_card(app, x, year_kind(x)));
    let about = info.filter(|i| !i.biography.is_empty()).map(|info| {
        let w = about_w(app);
        let pic = app.image(&about_key(app, a), 640).map(|h| {
            let img = image(h).width(w).height(516).border_radius(8.0);
            img.content_fit(iced::ContentFit::Fill)
        });
        let shade = container(Space::new()).width(w).height(516).style(|_| {
            let g = iced::gradient::Linear::new(std::f32::consts::PI);
            let g = g.add_stop(0.0, CLEAR).add_stop(1.0, BG.scale_alpha(0.7));
            container::Style::default()
                .background(g)
                .border(iced::border::rounded(8.0))
        });
        let plays = (a.play_count > 0)
            .then(|| bold(format!("{} plays", fmt_n(a.play_count as usize)), 16.0));
        let bio = container(txt(plain(&info.biography), 16.0)).max_height(63.0);
        let bio = bio.clip(true);
        let text = container(column![plays, bio].spacing(8)).padding(40);
        let text = text.max_width(672);
        let text = container(text).width(w).height(516).align_bottom(516);
        let base = theme::block(w, 516, theme::MENU, 8.0);
        let card = btn(stack![base, pic, shade, text], Message::Modal(id.into(), 6));
        column![heading("About", None), container(card).padding([0.0, PAD])].spacing(8)
    });
    let pick = newest.map(|x| {
        let px = app.grid().1 - 24.0;
        let tw = cut - px - 40.0;
        let meta = column![ell(&*x.name, tw, 16.0, Bold), sub(year_kind(x), 14.0)].spacing(4);
        let body = row![cover(app, &x.cover, px, false), meta].spacing(16);
        let b = button(body.align_y(Center)).padding(12).width(Fill);
        let b = b.style(theme::track(0.0)).on_press(go("album", &x.id));
        let b = container(b).padding([0.0, PAD - 12.0]);
        column![heading("Latest release", None), b]
            .spacing(8)
            .width(Fill)
    });
    let popular = (!top.is_empty()).then(|| {
        let left = popular.spacing(18).width(w + PAD + edge.right - cut);
        row![left].push(pick).padding(padding::top(5))
    });
    let discog = (!albums.is_empty()).then(|| discog.spacing(14));
    let body = column![popular, discog, similar, shelf("Appears On", None, appears)];
    let body = body.push(about).spacing(40);
    let body = body.padding(padding::bottom(PAD * 2.0));
    let banner = banner(app);
    let follow = if on { "Following" } else { "Follow" };
    let follow = pill(
        bold(follow, 14.0),
        Message::Star(0, vec![a.id.clone()], !on),
    );
    let p = Page {
        art: if banner.is_some() {
            Space::new().into()
        } else {
            cover(app, &a.cover, art_px(app), true)
        },
        kind: "",
        title: &a.name,
        meta: sub(counts, 14.0).color(TEXT).into(),
        color: head_color(app, banner.as_deref().unwrap_or(&a.cover)),
        extra: vec![follow, dots(MenuKind::Artist(a.clone()))],
    };
    Some(page(app, p, body.into()))
}

fn about_w(app: &App) -> f32 {
    ((2.0 * (app.main_w() - 2.0 * PAD) - 24.0) / 3.0).max(372.0)
}

pub fn about_key(app: &App, a: &Artist) -> String {
    format!("b{}:{}", (about_w(app) / 51.6).round(), a.cover)
}

pub fn browse(app: &App) -> (f32, usize, f32, f32) {
    let w = (app.main_w() - 24.0).min(1176.0);
    let cols = (w / 280.0).max(2.0) as usize;
    let tw = w / cols as f32 - 24.0;
    (w, cols, tw, (tw * 0.5625).round())
}

pub fn genre_cover<'a>(app: &'a App, name: &str) -> Option<&'a str> {
    let home = app.data::<Home>("home").into_iter().flatten();
    let lib = app.data::<Lib>("lib").into_iter().map(|l| &l.albums);
    let all = app.catalog.as_ref().map(|c| &c.data.1);
    let hit = |a: &&Album| a.genre_names().any(|g| g.eq_ignore_ascii_case(name));
    home.chain(lib)
        .chain(all)
        .flatten()
        .find(hit)
        .map(|a| &*a.cover)
}

fn search<'a>(app: &'a App, q: &str) -> Option<El<'a>> {
    if q.is_empty() {
        let gs = app.data::<Vec<Genre>>("genres")?;
        let (w, cols, tw, th) = browse(app);
        let tile = |n: usize| -> El<'a> {
            let g = &gs[n];
            let label = bold(&g.name, 24.0).wrapping(text::Wrapping::WordOrGlyph);
            let b = button(label).padding(Padding::new(16.0).right(76));
            let b = b.width(tw).height(th);
            let b = b.style(theme::btn([theme::hue(n); 3], [TEXT; 3], 8.0));
            let b = b.on_press(go("genre", &g.name));
            let px = tw * 0.45;
            let art = genre_cover(app, &g.name).and_then(|c| app.image(c, app.bucket(px.round())));
            let edge = art.is_some().then(|| {
                let border = iced::border::rounded(12).color(theme::PANEL).width(4);
                let f = container(Space::new()).width(tw + 8.0).height(th + 8.0);
                container(f.style(move |_| container::Style::default().border(border))).padding(8)
            });
            let b = match art {
                Some(h) => turned(b, h, px),
                None => b.into(),
            };
            let tile = container(b).padding(12);
            stack![tile].push(edge).into()
        };
        let title = container(bold("Browse all", 24.0));
        let title = title.padding(Padding::new(PAD).top(67).bottom(8));
        let col = column![title, grid(app, gs.len(), cols, th + 24.0, 104.0, tile)];
        return Some(container(col.width(w + 24.0)).center_x(Fill).into());
    }
    let (artists_res, albums_res, songs_res) = app.data::<Trio>(&app.route)?;
    let pls: Vec<_> = matching_playlists(app, q).collect();
    let only_pls = artists_res.is_empty() && albums_res.is_empty() && songs_res.is_empty();
    if only_pls && pls.is_empty() {
        let title = bold(format!("No results found for \u{201c}{q}\u{201d}"), 24.0);
        let hint = "Make sure that the spelling is correct. Use fewer words or different words.";
        let hint = sub(hint, 16.0);
        let col = column![title, hint].spacing(16).align_x(Center);
        return Some(container(col).center_x(Fill).padding(80).into());
    }
    let tab = app.search_tab;
    let chips = ["All", "Songs", "Albums", "Artists", "Playlists"].into_iter();
    let chips = chips.enumerate();
    let chips = chips.map(|(n, l)| {
        let m = task(move |a| {
            a.search_tab = n;
            (a.sel, a.picked) = (None, Default::default());
            a.scrolls.remove(&a.route);
            a.scroll_to(0.0)
        });
        theme::chip_btn(l, tab == n, m)
    });
    let x0 = ((app.main_w() - 1152.0) / 2.0).max(PAD);
    let chips = Row::with_children(chips).spacing(8);
    let chips = container(chips).padding(Padding::new(16.0).left(x0).right(PAD));
    let (k, cw) = app.grid();
    let tiles = |n, f: &dyn Fn(usize) -> El<'a>| {
        let g = grid(app, n, k, cw + 52.0, grid_y(app), f);
        container(g).padding(Padding::from([0, 12]).top(27)).into()
    };
    let by = |a: &Album| match a.year {
        0 => a.artist.to_string(),
        y => format!("{y}{DOT}{}", a.artist),
    };
    let body: El = match tab {
        1 => {
            let c = cols(app, true, false, songs_res.len());
            let rows = songs_res.iter().enumerate();
            let rows = rows.map(|(n, s)| track(app, s, n, &app.route, c, false));
            let rows = container(Column::with_children(rows)).padding([0.0, PAD]);
            column![table_head(app, c, 16.0), rows].into()
        }
        2 => tiles(albums_res.len(), &|n| {
            album_card(app, &albums_res[n], by(&albums_res[n]))
        }),
        3 => tiles(artists_res.len(), &|n| artist_card(app, &artists_res[n])),
        _ if tab == 4 || only_pls => tiles(pls.len(), &|n| playlist_card(app, pls[n])),
        _ => {
            let (top, mix) = search_hits((artists_res, albums_res, songs_res), q);
            let rw = (app.main_w() - 2.0 * PAD).min(1152.0);
            let pick = |h: Hit| hit(app, &app.route, (artists_res, albums_res, songs_res), h);
            let save = |k: usize, id: &str, on: bool| -> El<'a> {
                let on = app.star_state(k, id).unwrap_or(on);
                let follow = bold(["Follow", "Following"][usize::from(on)], 14.0);
                match k {
                    0 => pill(follow, Message::Star(0, vec![id.into()], !on)),
                    _ => heart_btn(k, id, on, 16.0),
                }
            };
            let top = top.map(|h| {
                let (cid, name, line, id, on, live, nav, play, menu) = pick(h);
                let tw = rw - 32.0 - 72.0 - 24.0 - 3.0 * 16.0 - 100.0 - 48.0;
                let text = column![ell(name, tw, 24.0, Bold), sub(line, 14.0)].spacing(2);
                let green = i(play_icon(app, live), 19.0).color(BG).center();
                let green = theme::sq(green, 48.0).style(theme::accent).on_press(play);
                let green = grow(green, 1.0);
                let r = row![cover(app, cid, 72.0, h.0 == 0), text.width(Fill)].spacing(24);
                let r = r.push(row![save(h.0, id, on), green].spacing(16).align_y(Center));
                let bg = [theme::tint(0.1), theme::tint(0.2), theme::tint(0.1)];
                let style = theme::btn(bg, [TEXT; 3], 6.0);
                let b = button(r.align_y(Center)).padding(16).style(style);
                mouse_area(b.on_press(nav)).on_right_press(menu)
            });
            let tw = (rw - 128.0) * 30.0 / 37.0 - 76.0;
            let rows = mix.into_iter().enumerate().map(|(n, h)| -> El<'a> {
                let (cid, name, by, id, on, live, nav, play, menu) = pick(h);
                let hk = format!("{}#m{n}", app.route);
                let hot = app.hover.as_deref() == Some(hk.as_str());
                let round = h.0 == 0;
                let thumb = cover(app, cid, 64.0, round);
                let over = i(play_icon(app, live), 24.0).center();
                let over = btn(over, play.clone()).width(64).height(64);
                let rad = if round { 32.0 } else { 4.0 };
                let over = container(over).style(fill(Color { a: 0.5, ..BG }, rad));
                let text = column![
                    ell(name, tw, 16.0, Medium),
                    ell(by, tw, 14.0, Normal).color(SUB)
                ];
                let thumb: El = match hot {
                    true => stack![thumb, over].into(),
                    false => thumb,
                };
                let lead = row![thumb, text.spacing(2)].spacing(12);
                let tag = container(bold(HITS[h.0], 12.0).color(SUB)).padding([5, 8]);
                let tag = tag.style(fill(theme::tint(0.1), 4.0));
                let dots = hot.then(|| {
                    let m = Message::MenuBelow(Box::new(menu.clone()), 9.0, 8.0);
                    focusable(icon_btn(i::DOTS, 16.0, m.clone()), Some(m), 16.0, None)
                });
                let tail = row![dots, save(h.0, id, on)].spacing(8).align_y(Center);
                let r = row![
                    lead.align_y(Center).width(FillPortion(30)),
                    container(tag).width(FillPortion(7)),
                    container(tail).align_right(80)
                ];
                let r = r.spacing(16).align_y(Center).height(80);
                let r = container(r.padding(Padding::new(8.0).left(12).right(4)));
                let sel = app.sel.as_ref().is_some_and(|x| x.0 == app.route);
                let open = match h.0 {
                    2 => app.menu.is_some() && sel && app.picked.contains(&h.1),
                    k => app.menu_on(&format!("{}:{id}", ["artist", "album"][k])),
                };
                let r = r.style(theme::wash([0.0, 0.1][usize::from(hot || open)]));
                let m = mouse_area(r).on_right_press(menu).on_double_click(play);
                let m = if h.0 == 2 { m } else { m.on_press(nav) };
                hov(m, hk, None).into()
            });
            let col = column![top, Column::with_children(rows)].spacing(16);
            let col = col.width(rw);
            container(col)
                .padding(Padding::new(PAD).top(0).left(x0))
                .into()
        }
    };
    let none = container(sub("There are no results to show.", 16.0)).padding([0.0, PAD]);
    let empty = [
        false,
        songs_res.is_empty(),
        albums_res.is_empty(),
        artists_res.is_empty(),
        pls.is_empty(),
    ][tab];
    let body = if empty { none.into() } else { body };
    Some(column![chips, body].width(Fill).into())
}

const HITS: [&str; 4] = ["Artist", "Album", "Song", "Playlist"];

type Found<'a> = (
    &'a str,
    &'a str,
    String,
    &'a str,
    bool,
    bool,
    Message,
    Message,
    Message,
);

fn hit<'a>(
    app: &'a App,
    key: &str,
    t: (&'a [Artist], &'a [Album], &'a [Song]),
    (k, i): Hit,
) -> Found<'a> {
    let (cid, name, id, on, nav, by): (&str, &str, &str, bool, _, &str) = match k {
        0 => {
            let a = &t.0[i];
            (&a.cover, &a.name, &a.id, a.starred, go("artist", &a.id), "")
        }
        1 => {
            let a = &t.1[i];
            let nav = go("album", &a.id);
            (&a.cover, &a.name, &a.id, a.starred, nav, &a.artist)
        }
        2 => {
            let s = &t.2[i];
            let nav = go("album", &s.album_id);
            (&s.cover, &s.title, &s.id, s.starred, nav, &s.artist)
        }
        _ => {
            let p = &app
                .data::<Lib>("lib")
                .expect("a playlist is found")
                .playlists[i];
            let nav = go("playlist", &p.id);
            (&p.cover, &p.name, &p.id, false, nav, &p.owner)
        }
    };
    let line = match by {
        "" => HITS[k].to_owned(),
        by => format!("{}{DOT}{by}", HITS[k]),
    };
    let ctx = || format!("{}:{id}", ["artist", "album", "", "playlist"][k]);
    let live = match k {
        2 => app.current_song().is_some_and(|x| &*x.id == id),
        _ => app.ctx == ctx() && app.current_song().is_some(),
    };
    let play = match (live, k) {
        (true, _) => Message::Toggle,
        (_, 2) => Message::PlayAt(key.into(), i),
        _ => Message::PlayCtx(ctx(), 0),
    };
    let menu = match k {
        0 => Message::Menu(Box::new(MenuKind::Artist(t.0[i].clone()))),
        1 => Message::Menu(Box::new(MenuKind::Album(Box::new(t.1[i].clone())))),
        _ => Message::RowMenu(key.into(), i),
    };
    (cid, name, line, id, on, live, nav, play, menu)
}

pub fn quick(app: &App) -> Vec<(Hit, Found<'_>)> {
    let q = app.quick.as_deref().unwrap_or("").trim();
    let key = format!("search:{q}");
    let t: (&[Artist], &[Album], &[Song]) = match app.data::<Trio>(&key).filter(|_| !q.is_empty()) {
        Some(t) => (&t.0, &t.1, &t.2),
        None if q.is_empty() => (&[], app.data::<Home>("home").map_or(&[], |h| &h[0]), &[]),
        None => return Vec::new(),
    };
    let (top, mix) = match q.is_empty() {
        true => (None, (0..t.1.len()).map(|i| (1, i)).collect()),
        false => search_hits(t, q),
    };
    let lists = app.data::<Lib>("lib").map_or(&[][..], |l| &l.playlists);
    let names = lists.iter().enumerate();
    let lists = names.filter(|(_, p)| !q.is_empty() && contains(&p.name, &q.to_lowercase()));
    let lists = lists.take(3).map(|(i, _)| (3, i));
    let all = top.into_iter().chain(lists).chain(mix);
    let mut all: Vec<_> = all.map(|h| (h, hit(app, &key, t, h))).collect();
    all.sort_by_cached_key(|(h, f)| class(h.0, f.1, q));
    all
}

fn class(k: usize, name: &str, q: &str) -> u8 {
    let (name, q) = (crate::api::fold(name), crate::api::fold(q));
    let name = name
        .strip_prefix("the ")
        .filter(|_| k == 0)
        .unwrap_or(&name);
    crate::api::rank(name, q.strip_prefix("the ").unwrap_or(&q)).map_or(4, |c| c.min(4))
}

pub fn search_hits(t: (&[Artist], &[Album], &[Song]), q: &str) -> (Option<Hit>, Vec<Hit>) {
    let lengths = [t.0.len(), t.1.len(), t.2.len()];
    let name = |&(k, i): &Hit| match k {
        0 => &*t.0[i].name,
        1 => &*t.1[i].name,
        _ => &t.2[i].title,
    };
    let order = [(2, 0..6), (0, 0..2), (1, 0..4), (2, 6..10)];
    let mix = order.into_iter().flat_map(|(k, range)| {
        range
            .take_while(move |&i| i < lengths[k])
            .map(move |i| (k, i))
    });
    let mut mix: Vec<_> = mix.map(|h| (class(h.0, name(&h), q), h)).collect();
    mix.sort_by_key(|m| m.0);
    let top = mix
        .iter()
        .min_by_key(|&&(c, (k, _))| (c, if c < 4 { k } else { 2 - k }));
    let top = top.map(|m| m.1);
    (
        top,
        mix.into_iter()
            .map(|m| m.1)
            .filter(|h| Some(*h) != top)
            .collect(),
    )
}

fn library<'a>(app: &'a App, kind: &str, arg: &'a str) -> El<'a> {
    const SORTS: [(&str, &str); 7] = [
        ("newest", "Recently added"),
        ("recent", "Recently played"),
        ("frequent", "Most played"),
        ("name", "Name"),
        ("artist", "Artist"),
        ("year", "Year"),
        ("random", "Random"),
    ];
    let cur = if arg.is_empty() { "newest" } else { arg };
    let chips = (kind == "albums").then(|| {
        let chips = SORTS.map(|(k, name)| theme::chip_btn(name, cur == k, go("albums", k)));
        Row::with_children(chips).spacing(8)
    });
    let title = match kind {
        "genre" => arg,
        "artists" => "Artists",
        _ => "Albums",
    };
    let (cols, cw) = app.grid();
    let g = |n, f: &dyn Fn(usize) -> El<'a>| grid(app, n, cols, cw + 52.0, grid_y(app), f);
    let cards = if kind == "artists" {
        let rows = app.listed(&app.route, |t| &t.0);
        rows.map(|v| g(v.len(), &|n| artist_card(app, v.at(n))))
    } else {
        app.listed(&app.route, |t| &t.1).map(|v| {
            g(v.len(), &|n| {
                let a = v.at(n);
                album_card(app, a, a.artist.as_ref())
            })
        })
    };
    if kind == "genre" {
        let gs = app.data::<Vec<Genre>>("genres");
        let n = gs.and_then(|g| g.iter().position(|x| x.name == arg));
        let c = theme::hue(n.unwrap_or_else(|| arg.bytes().map(usize::from).sum()));
        let h = grid_y(app) - PAD - 40.0;
        let head = container(huge(arg, app.main_w() - 2.0 * PAD)).padding(PAD);
        let head = head.width(Fill).height(h).align_bottom(h);
        let head = back(&[(0.0, c), (1.0, theme::limit(c, theme::DEEP))], 0.0, head);
        let title = container(heading("Albums", None)).height(32);
        let body = column![Space::new().height(PAD), title, Space::new().height(8)];
        let body = body.push(cards).width(Fill);
        return column![head, fade(theme::dim(c, 0.4), 232.0, body)].into();
    }
    let head = column![bold(title, 32.0)].push(chips).spacing(16);
    let head = container(head).padding(Padding::new(PAD).top(72).bottom(0));
    let head = head.height(grid_y(app));
    column![head, cards].into()
}

fn folders<'a>(app: &'a App) -> El<'a> {
    let (w, rh) = (app.main_w() - 2.0 * PAD - 80.0, app.row_h());
    let dir = |c: char, name: &'a str, url: &'a str, m: Message| -> El<'a> {
        let on = !url.is_empty() && app.current_song().is_some_and(|s| *s.url == *url);
        let fg = [TEXT, ACCENT][usize::from(on)];
        let ic = container(i(c, 20.0).color(SUB).center()).center(rh - 16.0);
        let row = media(ic.style(fill(ELEVATED, 4.0)).into(), name, url, w, fg);
        let b = button(row).padding([8, 16]).width(Fill).height(rh);
        b.style(theme::track(0.0)).on_press(m).into()
    };
    let artists = app.data::<Vec<Artist>>(&app.route);
    let artists = artists.map_or(&[][..], |v| &v[..]);
    let radio = app.data::<Vec<Song>>(&app.route);
    let radio = radio.map(|v| ("Radio stations", &v[..]));
    let dir_data = app.data::<(String, Vec<Song>)>(&app.route);
    let dir_data = dir_data.map(|(n, v)| (n.as_str(), &v[..])).or(radio);
    let (name, songs) = dir_data.unwrap_or(("Folders", &[][..]));
    let c = cols(app, false, false, songs.len());
    let (n, (off, view)) = (artists.len() + songs.len(), app.scroll());
    let (lo, hi) = span(off - DIR_Y, off - DIR_Y + view, rh, n, 6);
    let items = (lo..hi).map(|k| match k.checked_sub(artists.len()) {
        None => {
            let a = &artists[k];
            dir(i::FOLDER, &a.name, "", go("folder", &a.id))
        }
        Some(j) if songs[j].is_dir => {
            dir(i::FOLDER, &songs[j].title, "", go("folder", &songs[j].id))
        }
        Some(j) if !songs[j].url.is_empty() => {
            let s = &songs[j];
            let play = Message::Play(vec![s.clone()], 0, s.title.to_string());
            dir(i::RADIO, &s.title, &s.url, play)
        }
        Some(j) => track(app, &songs[j], j, &app.route, c, false),
    });
    let list = gaps(lo, hi, n, rh, items);
    let title = ell(name, app.main_w() - 2.0 * PAD, 32.0, Bold);
    let title = container(title).padding(Padding::new(PAD).top(72));
    let title = title.height(DIR_Y);
    column![title, container(list).padding(Padding::new(PAD).top(0))].into()
}

fn lyrics(app: &App) -> El<'_> {
    let Some(song) = app.current_song() else {
        let t = sub("Play a song to see its lyrics.", 16.0);
        return container(t).center_x(Fill).padding(80).into();
    };
    let key = format!("lyrics:{}", song.id);
    if song.url.is_empty()
        && let Some(s) = state(app, &key)
    {
        return s;
    }
    let bg = head_color(app, &song.cover);
    let (next, low) = (theme::pale(bg), theme::limit(bg, theme::DEEP));
    let bg = fill(low, 0.0);
    let Some((l, cur, synced, _)) = lyric_at(app, song) else {
        let t = bold("No lyrics are available for this song.", 24.0);
        let t = container(t).center_x(Fill).padding(80);
        return t.height(app.scroll().1).style(bg).into();
    };
    let lag = (app.cfg.settings.lyrics_offset * 1000.0) as i64;
    let at = |t: u64| t as i64 - l.offset + lag;
    use iced::alignment::Horizontal as H;
    let align = [H::Left, H::Center, H::Right][usize::from(app.cfg.settings.lyrics_align.min(2))];
    let room = app.pane_w();
    let size = usize::from(room > 800.0) + usize::from(room > 1600.0);
    let size = app.cfg.settings.lyrics_size * [1.0, 1.5, 2.0][size];
    let room = (room - 128.0).min(1024.0);
    let gap = |n: usize| !synced && l.lines.get(n).is_some_and(|x| x.1.is_empty());
    let lines = l.lines.iter().enumerate().filter(|x| !gap(x.0));
    let lines = lines.map(|(n, (t, line))| -> El<'_> {
        let fg = match n {
            _ if !synced || Some(n) == cur => TEXT,
            n if cur.is_some_and(|c| n < c) => next.scale_alpha(0.5),
            _ => next,
        };
        let words = if line.is_empty() { "\u{266a}" } else { line };
        let w = theme::balance(words, room, size, Bold);
        let mut words = bold(words, size).line_height(1.2).width(w);
        let first = line.chars().find(|c| c.is_alphabetic());
        let rtl = |c| matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{feff}');
        if !first.is_some_and(rtl) {
            words = words.align_x(align);
        }
        let el: El<'_> = match t {
            Some(t) if synced => {
                let seek = Message::Seek(at(*t).max(0) as f32 / 1000.0);
                link_btn(words, fg, seek).into()
            }
            _ => words.color(fg).into(),
        };
        let el = match n == cur.unwrap_or(0) {
            true => container(el).id("lyric").into(),
            false => el,
        };
        let below = size * [0.6, 1.4][usize::from(gap(n + 1))];
        container(el).padding(padding::bottom(below)).into()
    });
    let col = Column::with_children(lines);
    let col = col.width(room).align_x(align);
    let pad = Padding::new(64.0).bottom(app.scroll().1 * 0.6);
    container(col).padding(pad).center_x(Fill).style(bg).into()
}

pub fn lyric_line(app: &App) -> usize {
    let follow = app.route == "lyrics" && app.cfg.settings.lyrics_follow;
    let lyr = app.current_song().filter(|_| follow);
    let lyr = lyr.and_then(|s| lyric_at(app, s)).filter(|x| x.2);
    match (lyr, app.lyric) {
        (Some((_, i, _, _)), true) => i.unwrap_or(0),
        (Some(_), false) => usize::MAX - 1,
        _ => usize::MAX,
    }
}

pub fn lyric_wait(app: &App) -> Option<u64> {
    let (_, cur, true, Some(rem)) = lyric_at(app, app.current_song()?)? else {
        return None;
    };
    Some(match rem + 8 {
        r if r > 1250 || app.route != "lyrics" => 1000,
        r => (r.max(250) as u64 & !1) | (cur.map_or(0, |i| i + 1) as u64 & 1),
    })
}

fn lyric_at<'a>(
    app: &'a App,
    song: &Song,
) -> Option<(&'a Lyrics, Option<usize>, bool, Option<i64>)> {
    let all = app.data::<Vec<Lyrics>>(&format!("lyrics:{}", song.id))?;
    let any = |synced: bool| {
        all.iter()
            .find(move |l| !l.lines.is_empty() && l.synced >= synced)
    };
    let l = any(true).or_else(|| any(false))?;
    let ms = (app.pos() * 1000.0) as i64;
    let end = (song.duration * 1000.0) as i64;
    let lag = (app.cfg.settings.lyrics_offset * 1000.0) as i64;
    let at = |t: u64| t as i64 - l.offset + lag;
    let mut times = l.lines.iter().filter_map(|x| x.0);
    let fits = times.all(|t| at(t) <= end + 1000);
    let synced = l.synced && (end <= 0 || fits);
    let past = |x: &(Option<u64>, String)| x.0.is_some_and(|t| at(t) <= ms);
    let cur = l.lines.iter().rposition(past).filter(|_| synced);
    let next = l.lines[cur.map_or(0, |i| i + 1)..].iter().find_map(|x| x.0);
    let next = next.map(|t| at(t) - ms);
    Some((l, cur, synced, next))
}

fn pick<'a, T: Clone + Send + Sync + 'static>(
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

fn devices(app: &App) -> Vec<(String, String)> {
    let found = app.data::<Vec<(String, String)>>("devices");
    let found = found.into_iter().flatten().cloned();
    std::iter::once((String::new(), "System default".into()))
        .chain(found)
        .collect()
}

fn settings<'a>(app: &'a App) -> El<'a> {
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

pub fn now_playing<'a>(app: &'a App) -> El<'a> {
    let w = app.right_w() - 32.0;
    let Some(s) = app.current_song() else {
        let go = button(bold("Search", 14.0)).padding([7, 16]);
        let go = go.style(theme::accent);
        let go = go.on_press(Message::Nav("search".into()));
        let col = column![bold("Find something to play", 24.0), go].spacing(24);
        return container(col.align_x(Center)).center(Fill).into();
    };
    let starred = app.is_starred(&s.id, s.starred);
    let lead = s.artists.first();
    let artist = bold(lead.map_or(&*s.artist, |a| &a.name), 16.0);
    let artist = btn(artist, go("artist", lead.map_or(&s.artist_id, |a| &a.id)));
    let radio = !s.url.is_empty();
    let title = theme::ulink(&*s.title, w - 40.0, 24.0, Bold, TEXT, album_of(s));
    let next = app.queue.get(app.real_at(app.index + 1)).map(|n| {
        let m = Message::Panel(2);
        let open = theme::ulink("Open queue", f32::INFINITY, 14.0, Bold, SUB, m);
        let head = row![bold("Next in queue", 16.0).width(Fill), open];
        let row = queue_row(app, n, Some(app.index + 1), w - 32.0);
        let c = column![head, row].spacing(12).padding(16).width(Fill);
        container(c).style(fill(ELEVATED, 8.0))
    });
    let lines = column![title, artists_line(&s.artists, 16.0, w - 40.0, SUB)];
    let heart = (!radio).then(|| heart_btn(2, &s.id, starred, 16.0));
    let heart = container(heart).padding(padding::right(-8.0));
    let info = row![lines.width(Fill), heart].align_y(Center);
    let info = info.padding(padding::top(2).bottom(8));
    let follow = |id: &str| {
        let on = app.find_artist(id).is_some_and(|a| a.starred);
        let on = app.star_state(0, id).unwrap_or(on);
        let label = bold(["Follow", "Following"][usize::from(on)], 14.0);
        pill(label, Message::Star(0, vec![id.into()], !on))
    };
    let about = app.lead_artist().map(|id| {
        let head = || container(bold("About the artist", 16.0)).padding(16);
        let pic = app
            .covers
            .get(&format!("w:{}", app.artist_cover(id)), app.bucket(w));
        let pic = pic.map(|h| {
            let r = iced::border::Radius::new(8.0).bottom(0.0);
            let img = image(h).width(Fill).height(w * 0.6).border_radius(r);
            let img = img.content_fit(iced::ContentFit::Cover);
            let shade = head().width(Fill).style(|_| {
                let g = iced::gradient::Linear::new(std::f32::consts::PI);
                let g = g.add_stop(0.0, Color::BLACK.scale_alpha(0.5));
                container::Style::default().background(g.add_stop(1.0, Color::TRANSPARENT))
            });
            stack![img, shade]
        });
        let bio = app.data::<Info>(&format!("info:{id}"));
        let bio = bio.map(|i| plain(&i.biography));
        let bio = bio.filter(|b| !b.is_empty()).map(|b| {
            let b = sub(b, 14.0).line_height(1.4);
            container(b).max_height(59.0).clip(true)
        });
        let stats = app.find_artist(id).map(|a| {
            let lines = [(a.album_count, "album"), (a.song_count, "song")];
            let lines = lines.into_iter().filter(|x| x.0 > 0);
            let lines = lines.map(|(n, t)| sub(plural(n, t), 16.0).into());
            Column::with_children(lines)
        });
        let stats = row![column![stats].width(Fill), follow(id)].align_y(Center);
        let face = pic.is_none().then(|| {
            let face = cover(app, app.artist_cover(id), 80.0, true);
            container(face).padding(padding::bottom(8))
        });
        let body = column![face, artist, stats]
            .push(bio)
            .spacing(8)
            .width(Fill);
        let body = body.padding(Padding::new(16.0).top([0.0, 16.0][usize::from(pic.is_some())]));
        let top = pic.map_or_else(|| El::from(head()), El::from);
        let c = container(column![top, body]).style(fill(ELEVATED, 8.0));
        btn(c, Message::Modal(id.into(), 6))
    });
    let credits = (!radio && !s.artists.is_empty()).then(|| {
        let all = Message::Modal(s.id.clone(), 5);
        let all = theme::ulink("Show all", f32::INFINITY, 14.0, Bold, SUB, all);
        let head = row![bold("Credits", 16.0).width(Fill), all].align_y(Center);
        let lead = |id: &str| s.artists.first().is_some_and(|a| &*a.id == id);
        let rows = s.artists.iter().take(5).map(|a| -> El<'a> {
            let role = ["Featured Artist", "Main Artist"][usize::from(lead(&a.id))];
            let name = btn(txt(&*a.name, 16.0), go("artist", &a.id));
            let lines = column![name, sub(role, 14.0)].width(Fill);
            row![lines, follow(&a.id)].spacing(8).align_y(Center).into()
        });
        let c = column![head].extend(rows).spacing(16).padding(16);
        container(c.width(Fill)).style(fill(ELEVATED, 8.0))
    });
    let preview = lyric_at(app, s).map(|(l, cur, _, _)| {
        let lines = l.lines[cur.unwrap_or(0)..].iter();
        let lines = lines.filter(|x| !x.1.is_empty()).take(3);
        let bg = head_color(app, &s.cover);
        let (fg, bg) = (theme::pale(bg), theme::limit(bg, theme::DEEP));
        let lines = lines.map(|(_, t)| bold(t, 24.0).color(fg).into());
        let fade = container(container(bands(&[(0.0, bg.scale_alpha(0.0)), (1.0, bg)])).height(32));
        let lines = stack![Column::from_iter(lines).spacing(8)].push(fade.align_bottom(Fill));
        let lines = container(lines).max_height(100.0).clip(true);
        let body = column![bold("Lyrics preview", 16.0), lines];
        let body = container(body.spacing(8).padding(16).width(Fill));
        let b = button(body).padding(0);
        let b = b.style(theme::btn([bg; 3], [TEXT; 3], 8.0));
        b.on_press(Message::Nav("lyrics".into()))
    });
    let art = cover(app, &s.cover, w, false);
    let body = column![art, info, preview, about, credits, next];
    let body = body.spacing(16).padding(Padding::new(16.0).top(0));
    let src = [&*app.source, &s.album][usize::from(app.source.is_empty())];
    let head = panel_head(ell(src, app.right_w() - 64.0, 16.0, Bold), 1);
    column![head, scroll(body)].into()
}

pub fn recent(app: &App) -> impl Iterator<Item = &Song> {
    let server = app.data::<(Vec<Song>, usize)>("songs:recent");
    let server = server.map_or(&[][..], |p| &p.0[..]).iter();
    let server = server.filter(|s| !app.recent.iter().any(|r| r.id == s.id));
    app.recent.iter().chain(server).take(50)
}

fn panel_head<'a>(title: impl Into<El<'a>>, n: u8) -> El<'a> {
    let title = container(title).width(Fill);
    let r = row![title, tool_btn(i(i::X, 20.0), Message::Panel(n))].spacing(8);
    let r = r.align_y(Center);
    r.height(64).padding([0, 16]).into()
}

fn queue_row<'a>(app: &'a App, s: &'a Song, n: Option<usize>, w: f32) -> El<'a> {
    let playing = || app.current_song().is_some_and(|x| x.id == s.id);
    let cur = n.map_or_else(playing, |i| i == app.index);
    let tag = n.map_or_else(|| format!("q:{s:p}"), |i| format!("q{}", i - app.index));
    let hot = app.hover.as_deref() == Some(tag.as_str());
    let dbl = match (cur, n) {
        (true, _) => Message::Toggle,
        (_, Some(i)) => Message::PlayQueue(i),
        _ => Message::Play(vec![s.clone()], 0, "Recently played".into()),
    };
    let art = cover(app, &s.cover, 48.0, false);
    let art = match hot {
        true => stack![art, shade(play_icon(app, cur), 4.0, dbl.clone())].into(),
        false => art,
    };
    let x = n
        .filter(|_| hot && !cur)
        .map(|i0| icon_btn(i::X, 14.0, Message::QDel(i0)));
    let fg = if cur { ACCENT } else { TEXT };
    let lines = column![
        ell(&*s.title, w - 100.0, 16.0, Medium).color(fg),
        byline(s, w - 100.0, SUB)
    ];
    let r = row![art, lines.spacing(2).width(Fill)].push(x);
    let r = r.spacing(12).align_y(Center);
    let menu = match n {
        _ if !s.url.is_empty() => Message::Noop,
        None => Message::Menu(Box::new(MenuKind::Song(vec![s.clone()], None))),
        Some(i) => {
            let id = s.id.clone();
            task(move |a| {
                let Some(song) = a.queue.get(a.real_at(i)).filter(|s| s.id == id) else {
                    return iced::Task::none();
                };
                let songs = vec![song.clone()];
                let id = id.clone();
                let remove = task(move |a| {
                    let same = |&n: &usize| a.queue.get(a.real_at(n)).is_some_and(|s| s.id == id);
                    let mut rows = std::iter::once(i).chain(a.index + 1..a.queue.len());
                    iced::Task::batch(rows.find(same).map(|n| a.update(Message::QDel(n))))
                });
                let remove = (i != a.index).then_some(("Remove from queue", remove));
                a.update(Message::Menu(Box::new(MenuKind::Song(songs, remove))))
            })
        }
    };
    let movable = n.filter(|&n| n > app.index && app.panel == 2);
    let to = app.qmove.filter(|&(f, t)| f != t && Some(t) == movable);
    let line = |on: bool| on.then(|| theme::block(Fill, 2, ACCENT, 1.0));
    let (up, down) = to.map_or((false, false), |(f, t)| (t < f, t > f));
    let pad = Padding::new(8.0).top(8.0 - 2.0 * f32::from(up));
    let pad = pad.bottom(8.0 - 2.0 * f32::from(down));
    let r = container(r).padding(pad);
    let r = r.style(theme::wash([0.0, 0.1][usize::from(hot)]));
    let r = column![line(up), r, line(down)];
    let r = hov(mouse_area(r).on_double_click(dbl), tag.clone(), None);
    let r = match movable {
        Some(n) => r
            .on_press(act(move |a| a.qmove = Some((n, n))))
            .on_enter(act(move |a| {
                a.hover = Some(tag.clone());
                if let Some(m) = &mut a.qmove {
                    m.1 = n;
                }
            })),
        None => r,
    };
    r.on_right_press(menu).into()
}

pub fn device_panel(app: &App) -> El<'_> {
    let cur = &app.cfg.settings.device;
    let (on, others): (Vec<_>, Vec<_>) = devices(app).into_iter().partition(|d| &d.0 == cur);
    let name = on.into_iter().next().map_or_else(|| cur.clone(), |d| d.1);
    let name = txt(name, 16.0).color(ACCENT);
    let card = row![i(i::LAPTOP, 24.0).color(ACCENT), name].spacing(12);
    let card = container(card.align_y(Center)).padding([0, 20]);
    let card = card.height(64).align_y(Center).width(Fill);
    let card = card.style(fill(ELEVATED, 8.0));
    let title = ["Select another device", "No other devices found"][usize::from(others.is_empty())];
    let title = container(bold(title, 16.0)).padding(Padding::new(20.0).top(24).bottom(12));
    let rows = others.into_iter().map(|(id, name)| {
        let r = row![i(i::DEVICE, 24.0), txt(name, 16.0)].spacing(12);
        let b = button(r.align_y(Center)).padding(12).width(Fill);
        let b = b.style(theme::track(0.0));
        b.on_press(set(|s, v| s.device = v, id)).into()
    });
    let card = container(card).padding(Padding::from([0, 8]).top(8));
    let list = column![card, title, Column::with_children(rows).padding([0, 8])];
    let head = panel_head(bold("Connect", 16.0), 3);
    column![head, scroll(list.padding(padding::bottom(16)))].into()
}

pub fn add_panel(app: &App) -> El<'_> {
    let head = panel_head(bold("Add to playlist", 16.0), 4);
    let Some((p, have)) = own_pl(app) else {
        return head;
    };
    let q = app.pl_more.as_deref().unwrap_or("");
    let style = theme::input([ELEVATED; 2], [ELEVATED; 2], [0.0; 2], 500.0);
    let field = find_input(q, "pladd").size(16);
    let field = field.padding(Padding::new(12.0).left(16));
    let field = container(field.style(style)).padding([8, 16]);
    let label = (q.trim().is_empty() && add_songs(app).next().is_some())
        .then(|| container(sub("Recently played", 14.0)).padding(Padding::new(16.0).bottom(8)));
    let w = app.right_w() - 152.0;
    let rows = add_songs(app).map(|s| {
        let on = have.iter().any(|x| x.id == s.id);
        let add = theme::sq(theme::saved(on, 16.0).center(), 32.0).style(theme::link(SUB));
        let add =
            add.on_press_maybe((!on).then(|| Message::PlAdd(p.id.clone(), vec![s.id.clone()])));
        let art = cover(app, &s.cover, 48.0, false);
        let r = row![media(art, &s.title, &*s.artist, w, TEXT), add].spacing(12);
        let r = container(r.align_y(Center)).padding(8);
        let r = hot_row(app, format!("add:{}", s.id), r);
        container(r).padding([0, 8]).into()
    });
    let list = column![label, Column::with_children(rows)].padding(padding::bottom(16));
    column![head, field, scroll(list)].into()
}

pub fn queue_panel<'a>(app: &'a App) -> El<'a> {
    let w = app.right_w() - 16.0;
    let note = |t: String| container(sub(t, 14.0)).padding(8);
    let tab = |t: &'static str, on: bool| {
        let edge = theme::block(Fill, 2, [CLEAR, ACCENT][usize::from(on)], 1.0);
        let b = column![bold(t, 14.0).wrapping(text::Wrapping::None), edge];
        let b = b.spacing(6).padding(padding::top(8)).width(Shrink);
        let b = button(b).padding(0);
        let b = b.style(theme::link([SUB, TEXT][usize::from(on)]));
        b.on_press(task(move |a| {
            a.recent_tab = t != "Queue";
            a.history()
        }))
    };
    let tabs = row![
        tab("Queue", !app.recent_tab),
        tab("Recently played", app.recent_tab)
    ];
    let head = container(panel_head(tabs.spacing(24), 2)).padding(padding::left(3));
    if !app.recent_tab && app.queue.is_empty() {
        let hint = "Click \"Add to queue\" in the menu of a song to show it here.";
        let body = blank(
            Some(i(i::LINES, 32.0).into()),
            bold("Add to your queue", 24.0),
            sub(hint, 16.0),
            "Find something to play",
        );
        let body = container(body).padding([0, 22]).center(Fill);
        return column![head, body].into();
    }
    let y = app.queue_y;
    let height = (app.view_size().1 - 208.0).max(64.0);
    let window = |top: f32, n: usize| {
        let y = top.min((n as f32 * 64.0 - height).max(0.0));
        span(y, y + height, 64.0, n, 6)
    };
    let panel = move |list: Column<'a, Message>| -> El<'a> {
        let list = list.padding(Padding::new(8.0).top(0));
        let scroll = scroll(list).id("queue").on_scroll(move |v| {
            let off = v.absolute_offset().y;
            match (off / 64.0) as usize == (y / 64.0) as usize {
                true => Message::Noop,
                false => act(move |a| a.queue_y = off),
            }
        });
        El::from(column![head, scroll])
    };
    if app.recent_tab {
        let past: Vec<_> = recent(app).collect();
        let n = past.len();
        let (lo, hi) = window(y, n);
        let rows = past[lo..hi].iter().map(|s| queue_row(app, s, None, w));
        let empty = (n == 0).then(|| note("You did not play a track.".into()));
        return panel(column![gaps(lo, hi, n, 64.0, rows), empty]);
    }
    let start = app.index + 1;
    let left = app.queue.len().saturating_sub(start);
    let n = left.min(100);
    let (lo, hi) = window(y - 154.0, n);
    let rows =
        (start + lo..start + hi).map(|i| queue_row(app, &app.queue[app.real_at(i)], Some(i), w));
    let next = gaps(lo, hi, n, 64.0, rows);
    let title = |t: String| {
        let t = container(ell(t, w - 16.0, 16.0, Bold));
        t.padding(Padding::new(8.0).top(16))
    };
    let from = match app.source.is_empty() {
        true => "Next in queue".into(),
        false => format!("Next from: {}", app.source),
    };
    let now = app.current_song();
    let now = now.map(|s| queue_row(app, s, Some(app.index), w));
    let now = now.map(|r| column![title("Now playing".into()), r]);
    let m = task(App::q_clear);
    let clear = theme::ulink("Clear queue", f32::INFINITY, 14.0, Bold, SUB, m);
    let from = row![ell(from, w - 116.0, 16.0, Bold).width(Fill), clear].align_y(Center);
    let from = container(from).padding(Padding::new(8.0).top(16));
    let list = column![now, (n > 0).then_some(from), next];
    panel(list.push((left > n).then(|| note(format!("{} more songs", left - n)))))
}

type Item = Option<(char, String, Message, bool)>;

fn selected(action: impl Fn(Vec<Song>, Message) -> Message + Send + Sync + 'static) -> Message {
    task(move |a| {
        let Some(menu) = a.menu.take() else {
            return iced::Task::none();
        };
        let msg = match menu.kind {
            MenuKind::Song(s, remove) => action(s, remove.map_or(Message::Noop, |r| r.1)),
            _ => {
                a.menu = Some(menu);
                return iced::Task::none();
            }
        };
        a.update(msg)
    })
}

pub fn menu<'a>(app: &'a App, m: &'a Menu, level: u8) -> (El<'a>, f32, f32) {
    let w = [250.0, 328.0][usize::from(matches!(m.kind, MenuKind::User))];
    let entry = |r: Row<'a, Message>, msg: Message, h: f32| -> El<'a> {
        let hover = [theme::CLEAR, theme::MENU_HOVER, theme::MENU_HOVER];
        let b = button(container(r.spacing(12).align_y(Center)).center_y(Fill));
        let b = b.padding([0, 12]).height(h).width(Fill);
        let b = b.style(theme::btn(hover, [theme::tint(0.9); 3], 2.0));
        focusable(b.on_press(msg.clone()), Some(msg), 2.0, Some("layer"))
    };
    let section = |t: &'a str| -> El<'a> {
        let t = bold(t, 12.0).color(theme::tint(0.7));
        let t = container(t).padding(Padding::new(12.0).top(13));
        t.height(42).into()
    };
    let item = |l: &'a str, c: Option<char>, on: bool, tail: char, msg: Message| {
        let fg = if on { ACCENT } else { theme::tint(0.9) };
        let r = Row::new().push(c.map(|c| i(c, 16.0).color(fg)));
        let r = r.push(txt(l, 14.0).color(fg).width(Fill));
        entry(r.push(on.then(|| i(tail, 16.0).color(fg))), msg, 40.0)
    };
    let opener = |n: u8| {
        act(move |a| {
            let y = crate::app::cursor().1;
            let others = a.menu.iter_mut().filter(|m| m.sub != n);
            others.for_each(|m| (m.sub, m.sub_y) = (n, y));
        })
    };
    let boxed = |el: El<'a>, w: f32, h: f32, pad: u16| {
        let c = container(el).padding(pad).width(w).height(h);
        let r = [4.0, 8.0][usize::from(matches!(m.kind, MenuKind::Create))];
        (c.style(fill(theme::MENU, r)).into(), w, h)
    };
    let it = |c: char, l: &str, m: Message| Some((c, l.to_string(), m, false));
    let open = |n: u8, c: char, l: &str| Some((c, l.to_string(), opener(n), true));
    let user = app.session.as_ref().map(|s| &s.server);
    let queue = |r: &str| it(i::LISTPLUS, "Add to queue", Message::PlayCtx(r.into(), 2));
    let ids = |songs: Vec<Song>| songs.into_iter().map(|s| s.id).collect::<Vec<_>>();
    let pl_list = |skip: &str, add: &dyn Fn(Arc<str>) -> Message| {
        let mut items = vec![it(i::PLUS, "New playlist", add(Arc::from("")))];
        let pls =
            matching_playlists(app, &m.find).filter(|p| app.edits(p) && p.id.as_ref() != skip);
        for p in pls {
            if items.len() == 1 {
                items.push(None);
            }
            items.push(it(' ', &p.name, add(p.id.clone())));
        }
        items
    };
    let to_pl = |r: String, skip: &str| pl_list(skip, &|id| Message::AddCtx(r.clone(), id));
    let pin = |kind: &str, id: &str| {
        let r = format!("{kind}:{id}");
        let on = app.cfg.settings.pins.contains(&r);
        let label = format!("{} {kind}", ["Pin", "Unpin"][usize::from(on)]);
        let flip = |s: &mut Settings, r: String| match s.pins.contains(&r) {
            true => s.pins.retain(|p| *p != r),
            false => s.pins.push(r),
        };
        it(i::PIN, &label, set(flip, r))
    };
    let list: Vec<Item> = match &m.kind {
        MenuKind::Create => {
            let art = container(i(i::MUSIC, 24.0)).center(48);
            let art = art.style(fill(theme::tint(0.1), 24.0));
            let label = column![
                bold("Playlist", 16.0),
                sub("Create a playlist with songs", 14.0)
            ];
            let r = row![art, label.spacing(2)].spacing(12).align_y(Center);
            let msg = Message::PlNew(String::new(), Vec::new());
            let hover = [theme::CLEAR, theme::tint(0.1), theme::tint(0.1)];
            let b = button(r).padding(8).width(Fill);
            let b = b.style(theme::btn(hover, [TEXT; 3], 6.0));
            let b = b.on_press(msg.clone());
            return boxed(focusable(b, Some(msg), 6.0, Some("layer")), 367.0, 72.0, 4);
        }
        MenuKind::View if app.route.starts_with("discography:") => {
            let arrow = [i::ARROW_DOWN, i::ARROW_UP][usize::from(app.disc_old)];
            let sort = |l: &'a str, name: bool| {
                let on = app.disc_name == name;
                let m = task(move |a| {
                    (a.menu, a.disc_old, a.disc_name) = (None, on && !a.disc_old, name);
                    a.disc_load()
                });
                item(l, None, on, arrow, m)
            };
            let grid = app.cfg.settings.disc_grid;
            let view = |l: &'a str, c: char, on: bool| {
                let m = set(|s, v| s.disc_grid = v, on);
                item(l, Some(c), grid == on, i::CHECK, m)
            };
            let col = column![
                section("Sort by"),
                sort("Release date", false),
                sort("Name", true),
                section("View as"),
                view("List", i::LIST, false),
                view("Grid", i::GRID, true),
            ];
            return boxed(col.into(), 160.0, 42.0 * 2.0 + 40.0 * 4.0 + 8.0, 4);
        }
        MenuKind::View => {
            let (key, desc) = (app.pl_sort & 15, app.pl_sort & 16 != 0);
            let sorts = app.route.starts_with("playlist:").then(|| {
                let arrow = [i::ARROW_UP, i::ARROW_DOWN][usize::from(desc)];
                let rows = ORDER.iter().zip(0u8..).map(|(l, n)| {
                    let next = match n {
                        0 => 0,
                        _ if n == key => app.pl_sort ^ 16,
                        _ => n | (16 * u8::from(n == 4)),
                    };
                    let tail = if n == 0 { i::CHECK } else { arrow };
                    let m = act(move |a| (a.menu, a.pl_sort) = (None, next));
                    item(l, None, n == key, tail, m)
                });
                column![section("Sort by")].extend(rows)
            });
            let views = [("Compact", i::COMPACT, true), ("List", i::LIST, false)];
            let views = views.map(|(l, c, v)| {
                let on = app.cfg.settings.compact == v;
                item(l, Some(c), on, i::CHECK, set(|s, b| s.compact = b, v))
            });
            let n = sorts.as_ref().map_or(0, |_| ORDER.len());
            let h = 42.0 * (1 + usize::from(n > 0)) as f32 + 40.0 * (n + 2) as f32 + 8.0;
            let col = Column::new()
                .push(sorts)
                .push(section("View as"))
                .extend(views);
            return boxed(col.into(), 160.0, h, 4);
        }
        MenuKind::LibSort => {
            let sort = app.cfg.settings.lib_sort;
            let rows = LIB_SORTS.iter().zip(0u8..);
            let rows = rows
                .map(|(l, n)| item(l, None, n == sort, i::CHECK, set(|s, n| s.lib_sort = n, n)));
            let views = LIB_VIEWS.iter().zip(0u8..).map(|(&c, v)| {
                let on = app.cfg.settings.lib_view == v;
                let fg = if on { ACCENT } else { SUB };
                let b = button(i(c, 16.0).color(fg).center()).width(48).height(32);
                let [a, h] = [theme::tint(f32::from(on) * 0.1), theme::tint(0.1)];
                let b = b.style(theme::btn([a, h, h], [fg; 3], 4.0));
                b.on_press(set(|s, v| s.lib_view = v, v)).into()
            });
            let views = container(Row::with_children(views)).padding(4);
            let col = column![section("Sort by")].extend(rows);
            let line = container(rule()).padding(padding::top(2).bottom(3));
            let col = col.push(line).push(section("View as"));
            let col = col.push(views.style(fill(ELEVATED, 4.0)));
            let h = 42.0 * 2.0 + 40.0 * 3.0 + 6.0 + 40.0 + 8.0;
            return boxed(col.into(), 208.0, h, 4);
        }
        MenuKind::Disc => {
            let Some((id, f, _, albums)) = disc_args(app) else {
                return boxed(Space::new().into(), 0.0, 0.0, 0);
            };
            let has = |g: &str| g == "all" || albums.iter().any(|x| kind(x).1 == g);
            let rows = GROUPS.iter().filter(|(g, _)| has(g)).map(|(g, l)| {
                let l = if *g == "all" { "All" } else { l };
                let m = go("discography", &format!("{id}:{g}"));
                item(l, None, f == *g, i::CHECK, m)
            });
            let rows: Vec<El> = rows.collect();
            let h = 40.0 * rows.len() as f32 + 8.0;
            return boxed(Column::with_children(rows).into(), 160.0, h, 4);
        }
        MenuKind::Columns => {
            let st = &app.cfg.settings;
            let album = in_album(app);
            let dated = app.route.starts_with("playlist:")
                || (app.route == "liked" || app.route.split(':').next() == Some("songs"));
            let check = |l: &'a str, on: bool, msg: Message| {
                let c = container(on.then(|| i(i::CHECK, 12.0).color(BG))).center(16);
                let border = iced::Border::default().rounded(2);
                let border = border.width(f32::from(!on)).color(SUB);
                let bg = if on { ACCENT } else { Color::TRANSPARENT };
                let c = c.style(move |_| container::Style::default().background(bg).border(border));
                let fg = if on { ACCENT } else { theme::tint(0.9) };
                entry(row![txt(l, 14.0).color(fg).width(Fill), c], msg, 48.0)
            };
            let flip = |l, on: bool, f: fn(&mut Settings, bool)| check(l, on, set(f, !on));
            let rows = [
                (!album).then(|| flip("Album", !st.hide_album, |s, b| s.hide_album = !b)),
                dated.then(|| flip("Date added", !st.hide_added, |s, b| s.hide_added = !b)),
                album.then(|| flip("Plays", !st.hide_plays, |s, b| s.hide_plays = !b)),
                Some(flip("Rating", st.ratings, |s, b| s.ratings = b)),
                (!album).then(|| flip("Plays", st.plays, |s, b| s.plays = b)),
                Some(flip("Duration", !st.hide_duration, |s, b| {
                    s.hide_duration = !b
                })),
            ];
            let n = rows.iter().flatten().count();
            let col = column![section("Columns")].extend(rows.into_iter().flatten());
            return boxed(col.into(), 160.0, 42.0 + 48.0 * n as f32 + 8.0, 4);
        }
        MenuKind::Song(v, _) if level == 2 && v.len() == 1 => {
            let id = &v[0].id;
            let cur = app.ratings.get(id).copied().unwrap_or(v[0].user_rating);
            let stars = (1..=5u8).map(|n| {
                let m = Message::Rate(id.clone(), if n == cur { 0 } else { n });
                let b = theme::sq(i(i::STAR, 20.0).center(), 36.0);
                let b = b.style(theme::link(if n <= cur { ACCENT } else { SUB }));
                focusable(b.on_press(m.clone()), Some(m), 18.0, Some("layer"))
            });
            return boxed(Row::with_children(stars).into(), 192.0, 48.0, 6);
        }
        MenuKind::User => {
            let url = user.map_or(String::new(), |s| s.url.clone());
            let account = task(move |a| {
                a.menu = None;
                let (cmd, pre): (&str, &[&str]) = match std::env::consts::OS {
                    "windows" => ("cmd", &["/c", "start", ""]),
                    "macos" => ("open", &[]),
                    _ => ("xdg-open", &[]),
                };
                match std::process::Command::new(cmd).args(pre).arg(&url).spawn() {
                    Ok(mut c) => drop(std::thread::spawn(move || c.wait())),
                    Err(e) => return a.toast(&format!("Could not open the browser. {e}")),
                }
                iced::Task::none()
            });
            let active = |s: &&Server| app.cfg.active.as_ref() != Some(&s.id);
            let others = app.cfg.servers.iter().filter(active).map(|s| {
                let label = format!("Switch to {}", s.name);
                it(' ', &label, Message::UseServer(s.id.clone()))
            });
            let account = it(i::EXTERNAL, "Account", account);
            let profile = it(' ', "Profile", Message::Nav("profile".into()));
            let recents = it(' ', "Recents", Message::Nav("albums:recent".into()));
            let settings = it(' ', "Settings", Message::Nav("settings".into()));
            let out = it(' ', "Log out", Message::LogOut);
            let top = [account, profile, recents, settings];
            top.into_iter().chain(others).chain([out]).collect()
        }
        MenuKind::Song(..) if level == 1 => pl_list("", &|pid| {
            selected(move |songs, _| {
                if pid.is_empty() {
                    let name = match &songs[..] {
                        [s] => s.title.to_string(),
                        _ => String::new(),
                    };
                    Message::PlNew(name, ids(songs))
                } else {
                    Message::PlAdd(pid.clone(), ids(songs))
                }
            })
        }),
        MenuKind::Song(..) if level == 3 => {
            let set = |secs: Option<u16>| task(move |a| a.sleep(secs));
            let mins =
                [5, 10, 15, 30, 45].map(|n| it(' ', &format!("{n} minutes"), set(Some(n * 60))));
            let hour = it(' ', "1 hour", set(Some(3600)));
            let end = it(' ', "End of track", set(Some(0)));
            let off = match app.sleep {
                Some(Some(at)) => {
                    let left = at.saturating_duration_since(std::time::Instant::now());
                    format!("Turn off timer ({} min left)", left.as_secs().div_ceil(60))
                }
                _ => "Turn off timer".into(),
            };
            let off = app.sleep.and_then(|_| it(' ', &off, set(None)));
            let off = off.map(|o| [None, Some(o)]);
            let all = mins.into_iter().chain([hour, end]);
            all.chain(off.into_iter().flatten()).collect()
        }
        MenuKind::Song(songs, remove) => {
            let on = songs.iter().all(|s| app.is_starred(&s.id, s.starred));
            let liked = usize::from(app.route == "liked");
            let like = [
                "Add to Liked Songs",
                ["Remove from your Liked Songs", "Remove from Liked Songs"][liked],
            ];
            let q = |next| selected(move |songs, _| Message::Queue(songs, next));
            let mut v = vec![open(1, i::PLUS, "Add to playlist")];
            let remove = remove.iter();
            v.extend(remove.map(|(t, _)| it(i::MINUS, t, selected(|_, remove| remove))));
            let star = selected(move |songs, _| Message::Star(2, ids(songs), !on));
            let k = usize::from(on);
            v.push(it(['\0', [i::SAVED, '\0'][liked]][k], like[k], star));
            v.push(it(i::LISTPLUS, "Add to queue", q(false)));
            v.push(it(i::QUEUE, "Play next", q(true)));
            v.push(open(3, i::CLOCK, "Sleep timer"));
            if let [s] = &songs[..] {
                let radio = Message::Radio(s.id.clone());
                v.extend([None, it(i::RADIO, "Go to song radio", radio)]);
                let links = [("artist", &s.artist_id), ("album", &s.album_id)].into_iter();
                let links =
                    links.filter(|(k, id)| !id.is_empty() && app.route != format!("{k}:{id}"));
                v.extend(links.map(|(k, id)| {
                    let c = if k == "artist" { i::USER } else { i::ALBUM };
                    it(c, &format!("Go to {k}"), go(k, id))
                }));
                let info = Message::Modal(s.id.clone(), 5);
                v.extend([it(i::INFO, "Show song details", info), None]);
                v.push(open(2, i::STAR, "Rate"));
            }
            v
        }
        MenuKind::Album(a) if level == 1 => to_pl(format!("album:{}", a.id), ""),
        MenuKind::Album(a) => {
            let k = usize::from(app.star_state(1, &a.id).unwrap_or(a.starred));
            let save = ["Add to Your Library", "Remove from Your Library"][k];
            let star = Message::Star(1, vec![a.id.clone()], k == 0);
            let r = format!("album:{}", a.id);
            let mut v = vec![it([i::SAVE, i::SAVED][k], save, star), queue(&r)];
            let art = Some(&a.artist_id).filter(|id| !id.is_empty());
            let radio =
                art.map(|id| it(i::RADIO, "Go to artist radio", Message::Radio(id.clone())));
            let art = art.filter(|id| app.route != format!("artist:{id}"));
            v.extend(radio);
            v.extend(art.map(|id| it(i::USER, "Go to artist", go("artist", id))));
            v.extend([
                None,
                open(1, i::PLUS, "Add to playlist"),
                pin("album", &a.id),
            ]);
            v
        }
        MenuKind::Artist(a) => {
            let radio = Message::Radio(a.id.clone());
            let on = app.star_state(0, &a.id).unwrap_or(a.starred);
            let star = Message::Star(0, vec![a.id.clone()], !on);
            let k = usize::from(on);
            let follow = it([i::USERPLUS, i::X][k], ["Follow", "Unfollow"][k], star);
            let radio = it(i::RADIO, "Go to artist radio", radio);
            vec![follow, radio, pin("artist", &a.id)]
        }
        MenuKind::Playlist(p) if level == 1 => to_pl(format!("playlist:{}", p.id), &p.id),
        MenuKind::Playlist(p) => {
            let mut v = vec![queue(&format!("playlist:{}", p.id)), None];
            if app.owns(p) {
                let modal = |n| Message::Modal(p.id.clone(), n);
                let (c, l) =
                    [(i::GLOBE, "Make public"), (i::LOCK, "Make private")][usize::from(p.public)];
                let flip =
                    Message::Edit(p.id.clone(), p.name.clone(), p.comment.clone(), !p.public);
                let new = Message::PlNew(String::new(), Vec::new());
                v.extend([
                    it(i::PENCIL, "Edit details", modal(1)),
                    it(i::MINUS, "Delete", modal(2)),
                    None,
                    it(i::MUSIC, "Create playlist", new),
                    None,
                    it(c, l, flip),
                ]);
            }
            v.extend([
                open(1, i::PLUS, "Add to other playlist"),
                pin("playlist", &p.id),
            ]);
            v
        }
    };
    let head = (level == 1).then(|| -> El<'a> {
        let hover = [theme::MENU_HOVER; 2];
        let style = theme::input(hover, hover, [0.0; 2], 4.0);
        let t = text_input("Find a playlist", &m.find).on_submit(Message::Noop);
        let t = t.on_input(|v| act(move |a| a.menu.iter_mut().for_each(|m| m.find = v.clone())));
        let t = t.icon(theme::glass(16.0, 8.0)).style(style).size(14);
        container(t.padding([6, 8])).center_y(40).into()
    });
    let flag = |b: bool| 28.0 * f32::from(b);
    let w = list
        .iter()
        .flatten()
        .map(|(c, l, _, sub)| theme::width(l, 14.0, Medium) + 37.0 + flag(*sub) + flag(*c != ' '))
        .fold(w, f32::max)
        .min(360.0);
    let seps = list.iter().filter(|x| x.is_none()).count();
    let n = list.len() - seps + usize::from(head.is_some());
    let h = (n as f32 * 40.0 + seps as f32 + 8.0).min([f32::MAX, 400.0][usize::from(level > 0)]);
    let rows = list.into_iter().map(|x| match x {
        Some((c, l, msg, sub)) => {
            let room = w - 36.0 - flag(sub) - flag(c != ' ');
            let label = ell(l, room, 14.0, Medium);
            let arrow = sub.then(|| i(i::PLAY, 12.0));
            let icon: Option<El> = match c {
                ' ' => None,
                '\0' => Some(liked_art(16.0)),
                i::SAVED => Some(i(i::SAVED, 16.0).color(ACCENT).into()),
                i::X => Some(i(i::X, 16.0).color(ACCENT).into()),
                c => Some(i(c, 16.0).into()),
            };
            let r = match matches!(m.kind, MenuKind::User) {
                true => Row::new().push(label.width(Fill)).push(icon),
                false => Row::new().push(icon).push(label.width(Fill)),
            };
            let enter = if sub { msg.clone() } else { opener(0) };
            let e = entry(r.push(arrow), msg, 40.0);
            match level == 0 {
                true => mouse_area(e).on_enter(enter).into(),
                false => e,
            }
        }
        None => rule(),
    });
    let list = scroll(Column::with_children(rows));
    boxed(Column::new().push(head).push(list).into(), w, h, 4)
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
