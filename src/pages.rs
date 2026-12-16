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

mod artist;
mod detail;
mod library;
mod lyrics;
mod menu;
mod panels;
mod search;
mod settings;
mod tracks;

pub use {
    artist::*, detail::*, library::*, lyrics::*, menu::*, panels::*, search::*, settings::*,
    tracks::*,
};

pub const PAD: f32 = 24.0;
pub const PAGE: f32 = 1955.0;
pub const GRID_Y: f32 = 184.0;
pub const DIR_Y: f32 = 138.0;
pub const BAR: f32 = 104.0;
pub const HEAD: f32 = 54.0;
const GREY: Color = color!(0x535353);
const LIKED: Color = color!(0x5038a0);
pub const DOT: &str = " \u{2022} ";
pub const LIB_SORTS: [&str; 3] = ["Custom order", "Alphabetical", "Creator"];
pub const LIB_VIEWS: [char; 4] = [i::COMPACT, i::LIST, i::GRID9, i::GRID];

fn head_color(app: &App, id: &str) -> Color {
    app.covers.color(id).unwrap_or(GREY)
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

pub fn plural(n: u32, word: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{} {word}{s}", fmt_n(n as usize))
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

fn initial(name: &str) -> (char, Color) {
    let first = name.chars().next().map_or('?', |c| c.to_ascii_uppercase());
    (first, theme::hue(first as usize))
}

pub fn avatar<'a>(name: &str, px: f32) -> iced::widget::Container<'a, Message> {
    let (first, color) = initial(name);
    let c = container(bold(first, px * 0.42).color(BG).center()).center(px);
    c.style(fill(color, px / 2.0))
}
