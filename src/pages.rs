use std::collections::HashMap;
use std::f32::consts::PI;
use std::sync::Arc;

use iced::font::Weight::{Black, Bold, Medium, Normal};
use iced::widget::{
    Column, Container, Row, Space, Text, button, column, container, image, mouse_area, pick_list,
    row, slider, stack, text, text_input, tooltip,
};
use iced::{Center, Color, ContentFit, Fill, FillPortion, Padding, Right, Shrink};
use iced::{border, color, gradient, padding};

use crate::api::{Album, Artist, Genre, Id, Info, Lyrics, Playlist, Song, Trio};
use crate::app::{App, Home, Lib, Login, Menu, MenuKind, Message, Rows, act, contains, set, task};
use crate::config::Settings;
use crate::theme::{
    self, ACCENT, BG, CLEAR, ELEVATED, GREY, SUB, TEXT, bold, ell, fill, icon, link_btn, sub, tint,
    txt,
};
use crate::view::dialog::{ARTIST_DETAILS, DELETE_PLAYLIST, EDIT_PLAYLIST, SONG_DETAILS};
use crate::view::{
    El, LAYER, SONGS_BG, album_of, art, artists_line, back, bands, btn, byline, cover, fmt_dur,
    fmt_long, fmt_n, focusable, glow, go, grow, hovered, icon_btn, liked_art, media, open_menu,
    picker, pill, rise, scroll, shade, tag, tip, tool_btn, track_hover, turned, virtual_rows,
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

type AlbumPage = (Album, Vec<Song>);
type ArtistPage = (Artist, Vec<Album>);
type PlaylistPage = (Playlist, Vec<Song>);
type SongsPage = (Vec<Song>, usize);

pub const ARTIST: usize = 0;
pub const ALBUM: usize = 1;
pub const SONG: usize = 2;
pub const PLAYLIST: usize = 3;

pub const PAD: f32 = 24.0;
pub const PAGE: f32 = 1955.0;
pub const GRID_Y: f32 = 184.0;
pub const DIR_Y: f32 = 138.0;
pub const BAR: f32 = 104.0;
pub const HEAD: f32 = 54.0;
const CARD_TEXT: f32 = 52.0;
const LIKED: Color = color!(0x5038a0);
pub const DOT: &str = " \u{2022} ";
pub const LIB_SORTS: [&str; 3] = ["Custom order", "Alphabetical", "Creator"];
pub const LIB_VIEWS: [char; 4] = [icon::COMPACT, icon::LIST, icon::GRID9, icon::GRID];

pub fn user(app: &App) -> &str {
    app.session.as_ref().map_or("", |s| &s.server.user)
}

fn playlists(app: &App) -> &[Playlist] {
    app.data::<Lib>("lib").map_or(&[], |lib| &lib.playlists)
}

fn route_kind(app: &App) -> &str {
    app.route.split(':').next().unwrap_or("")
}

fn head_color(app: &App, id: &str) -> Color {
    app.covers.color(id).unwrap_or(GREY)
}

pub fn list_y(app: &App) -> f32 {
    let has_tools = own_playlist(app).is_some_and(|(p, s)| !s.is_empty() || p.song_count > 0);
    let below_hero = BAR + HEAD + if has_tools { 42.0 } else { 0.0 };
    match route_kind(app) {
        "search" => 64.0 + HEAD,
        "artist" if banner(app).is_some() => banner_h(app) + below_hero,
        "profile" => {
            let top = app.data::<(Vec<Artist>, Vec<Song>)>("profile");
            let has_artists = top.is_some_and(|(artists, _)| !artists.is_empty());
            let shelf = if has_artists {
                app.grid().1 + 153.4
            } else {
                0.0
            };
            hero_h(app) + below_hero + 34.4 + shelf
        }
        _ => hero_h(app) + below_hero,
    }
}

pub fn plural(count: u32, word: &str) -> String {
    let s = if count == 1 { "" } else { "s" };
    format!("{} {word}{s}", fmt_n(count as usize))
}

fn bone<'a>(width: f32, height: f32, radius: f32) -> El<'a> {
    theme::block(width, height, theme::CHIP, radius).into()
}

fn huge(title: &str, width: f32) -> Text<'_> {
    let fits = |size: &f32| theme::width(title, *size, Black) <= width;
    let size = [96.0, 72.0, 48.0].into_iter().find(fits).unwrap_or(32.0);
    ell(title, width, size, Black).line_height(1.1)
}

pub fn grid_y(app: &App) -> f32 {
    match route_kind(app) {
        "genre" => (0.4 * app.view_size().1).round() + PAD + 40.0,
        "artists" => GRID_Y - 40.0,
        "discography" => GRID_Y - 16.0,
        "search" => 91.0,
        _ => GRID_Y,
    }
}

fn fade<'a>(top: Color, height: f32, body: impl Into<El<'a>>) -> El<'a> {
    back(
        &[(0.0, top), (1.0, theme::PANEL)],
        Some(height),
        centered(body),
    )
}

fn centered<'a>(content: impl Into<El<'a>>) -> El<'a> {
    let content = container(content).max_width(PAGE);
    container(content).center_x(Fill).into()
}

pub fn rule<'a>() -> El<'a> {
    theme::block(Fill, 1, tint(0.1), 0.0).into()
}

fn is_current(app: &App, route: &str) -> bool {
    app.ctx == route && app.current_song().is_some()
}

fn play_icon(app: &App, current: bool) -> char {
    if current && app.playing {
        icon::PAUSE
    } else {
        icon::PLAY
    }
}

fn play_message(app: &App, route: &str) -> Message {
    match is_current(app, route) {
        true => Message::Toggle,
        false => Message::PlayCtx(route.into(), 0),
    }
}

fn play_btn<'a>(app: &App, size: f32, route: &str, alpha: f32) -> El<'a> {
    let current = is_current(app, route);
    let glyph = icon(play_icon(app, current), size * 0.4);
    let glyph = glyph.color(BG.scale_alpha(alpha)).center();
    let shades = [ACCENT, theme::ACCENT_LIGHT, theme::ACCENT_DARK];
    let play = theme::square(glyph, size)
        .style(theme::solid(shades.map(|c| c.scale_alpha(alpha)), BG))
        .on_press(play_message(app, route));
    let play = grow(play, if size < 56.0 { alpha } else { 0.0 });
    match current {
        true => play,
        false => mouse_area(play)
            .on_enter(Message::Warm(route.into()))
            .into(),
    }
}

fn heart_btn<'a>(kind: usize, id: &str, on: bool, size: f32) -> El<'a> {
    let flip = Message::Star(kind, vec![id.into()], !on);
    tool_btn(theme::saved(on, size), flip).into()
}

fn follow_btn<'a>(app: &App, id: &str, starred: bool) -> El<'a> {
    let on = app.star_state(ARTIST, id).unwrap_or(starred);
    let label = if on { "Following" } else { "Follow" };
    pill(label, Message::Star(ARTIST, vec![id.into()], !on))
}

fn album_menu(album: &Album) -> MenuKind {
    MenuKind::Album(Box::new(album.clone()))
}

fn dots<'a>(kind: MenuKind) -> El<'a> {
    let open = Message::MenuBelow(Box::new(open_menu(kind)), 4.0, 16.0);
    let dots = tool_btn(icon(icon::DOTS, 24.0), open.clone());
    focusable(dots, Some(open), 16.0, None)
}

fn heading<'a>(title: impl text::IntoFragment<'a>, all: Option<String>) -> El<'a> {
    let all = all.map(|route| {
        let discography = route.starts_with("discography:") && route.matches(':').count() == 1;
        let label = if discography {
            "See discography"
        } else {
            "Show all"
        };
        more_link(label, Message::Nav(route))
    });
    let line = row![bold(title, 24.0).width(Fill), all].align_y(Center);
    container(line).padding([0.0, PAD]).into()
}

fn more_link<'a>(label: &'static str, message: Message) -> El<'a> {
    theme::ulink(label, f32::INFINITY, 14.0, Bold, SUB, message)
}

fn shelf<'a>(
    title: impl text::IntoFragment<'a>,
    all: Option<String>,
    cards: impl Iterator<Item = El<'a>>,
) -> El<'a> {
    let mut cards = cards.peekable();
    if cards.peek().is_none() {
        return Space::new().height(0).into();
    }
    let cards = container(Row::with_children(cards)).padding([0, 12]);
    column![heading(title, all), cards].spacing(8).into()
}

fn card<'a>(
    app: &'a App,
    cover_id: &str,
    title: &'a str,
    line: impl Into<std::borrow::Cow<'a, str>>,
    route: String,
    kind: MenuKind,
) -> El<'a> {
    let width = app.grid().1;
    let size = width - 24.0;
    let play_route = route.clone();
    let play = move |alpha| {
        let play = container(play_btn(app, 48.0, &play_route, alpha));
        let play = play.align_right(width).align_bottom(12.0 + size);
        play.padding(padding::right(20).bottom(8)).into()
    };
    let tag = format!("card:{:p}", title.as_ptr());
    let has_menu = app.menu_on(&route) && hovered(app, &tag);
    let idle = if has_menu { ELEVATED } else { CLEAR };
    let title = ell(title, size, 16.0, Medium);
    let lines = column![title, ell(line, size, 14.0, Normal).color(SUB)];
    let art = cover(app, cover_id, size, matches!(kind, MenuKind::Artist(_)));
    let card = button(column![art, lines.spacing(4)].spacing(8))
        .padding(12)
        .style(theme::btn([idle, ELEVATED, BG], [TEXT; 3], 6.0))
        .width(width)
        .height(width + CARD_TEXT)
        .on_press(Message::Nav(route.clone()));
    let card = stack![card, rise(app.playing && app.ctx == route, play)];
    let menu = task(move |a| {
        a.hover = Some(tag.clone());
        a.update(open_menu(kind.clone()))
    });
    let warm = Message::Warm(route);
    mouse_area(card).on_right_press(menu).on_enter(warm).into()
}

fn album_card<'a>(
    app: &'a App,
    album: &'a Album,
    line: impl Into<std::borrow::Cow<'a, str>>,
) -> El<'a> {
    let (route, kind) = (format!("album:{}", album.id), album_menu(album));
    card(app, &album.cover, &album.name, line, route, kind)
}

fn artist_card<'a>(app: &'a App, artist: &'a Artist) -> El<'a> {
    let (route, kind) = (
        format!("artist:{}", artist.id),
        MenuKind::Artist(artist.clone()),
    );
    card(app, &artist.cover, &artist.name, "Artist", route, kind)
}

fn playlist_card<'a>(app: &'a App, playlist: &'a Playlist) -> El<'a> {
    let (line, route) = (
        format!("By {}", playlist.owner),
        format!("playlist:{}", playlist.id),
    );
    let kind = MenuKind::Playlist(playlist.clone());
    card(app, &playlist.cover, &playlist.name, line, route, kind)
}

fn card_grid<'a>(app: &App, count: usize, card: impl Fn(usize) -> El<'a>) -> El<'a> {
    let (columns, width) = app.grid();
    grid(app, count, columns, width + CARD_TEXT, grid_y(app), card)
}

fn grid<'a>(
    app: &App,
    count: usize,
    columns: usize,
    height: f32,
    top: f32,
    cell: impl Fn(usize) -> El<'a>,
) -> El<'a> {
    let lines = count.div_ceil(columns);
    let shown = visible(app, top, height, lines, 1);
    let line = |line: usize| {
        let first = line * columns;
        Row::with_children((first..(first + columns).min(count)).map(&cell)).into()
    };
    let list = gaps(shown.clone(), lines, height, shown.map(line));
    let around = Padding::new(12.0).top(0).bottom(PAD);
    container(list).padding(around).into()
}

fn state<'a>(app: &'a App, key: &str) -> Option<El<'a>> {
    if let Some(error) = app.data::<String>(key) {
        let title = bold("Could not load this page.", 24.0);
        let retry = pill("Try again", task(App::retry));
        let body = column![title, sub(error, 14.0), retry].spacing(16);
        let body = container(body.align_x(Center)).center_x(Fill);
        return Some(body.padding(80).into());
    }
    let waits = key == "home" && app.pending.contains("lib#0") && !app.cache.contains_key("lib");
    let is_cached = app.cache.contains_key(key) && !waits;
    let is_seeded = app.route == key && app.seeds.contains_key(key);
    (!is_cached && !is_seeded).then(|| skeleton(app, key))
}

fn skeleton<'a>(app: &'a App, key: &str) -> El<'a> {
    let bar = |width, height| bone(width, height, 4.0);
    if key == "home" {
        let (tiles, (columns, width)) = (home_tiles(app), app.grid());
        let line = || {
            let line = (0..tiles.columns).map(|_| bar(tiles.width, tiles.height));
            Row::with_children(line).spacing(tiles.gap)
        };
        let card = || {
            let lines = column![bar(width * 0.7, 14.0), bar(width * 0.5, 12.0)].spacing(8);
            let card = column![bone(width - 24.0, width - 24.0, 6.0), lines];
            container(card.spacing(12)).padding(12).width(width).into()
        };
        let shelf = || {
            let head = container(bar(180.0, 22.0)).padding([0.0, PAD]);
            let cards = container(Row::with_children((0..columns).map(|_| card())));
            column![head, cards.padding([0, 12])].spacing(12)
        };
        let tiles = container(column![line(), line()].spacing(tiles.gap));
        let tiles = tiles.padding(Padding::from([0.0, PAD]).bottom(16));
        let body = column![tiles, shelf(), shelf()].spacing(40);
        return body.padding([PAD, 16.0]).width(Fill).into();
    }
    let size = art_px(app);
    let title = column![bar(80.0, 14.0), bar(360.0, 56.0), bar(220.0, 14.0)];
    let hero = row![bone(size, size, 6.0), title.spacing(12)].spacing(PAD);
    let rows = (0..6).map(|_| {
        let lines = column![bar(240.0, 14.0), bar(140.0, 12.0)].spacing(8);
        let line = row![bar(40.0, 40.0), lines].spacing(12);
        line.align_y(Center).into()
    });
    let body = column![hero.align_y(iced::Bottom), bone(56.0, 56.0, 28.0)].extend(rows);
    body.spacing(PAD).padding(PAD).width(Fill).into()
}

pub fn route(app: &App) -> (El<'_>, Option<El<'_>>) {
    let route = app.route.as_str();
    let (kind, arg) = route.split_once(':').unwrap_or((route, ""));
    let is_search = matches!(kind, "search" | "genres");
    let is_plain = is_search || matches!(kind, "settings" | "lyrics" | "login");
    let failed = app.data::<String>("genres").is_some();
    if (!is_plain || is_search && (!arg.is_empty() || failed))
        && let Some(state) = state(app, &app.key_of(route))
    {
        return (state, None);
    }
    let mut header = None;
    let page = match kind {
        "home" => home(app),
        "album" | "playlist" | "liked" | "songs" => track_list(app).map(|list| {
            header = Some(Header {
                title: list.page.title,
                color: list.page.color,
                columns: (!list.songs.is_empty()).then_some(list.columns),
            });
            detail(app, list)
        }),
        "artist" => artist(app),
        "discography" => discography(app).map(centered),
        "search" | "genres" => search(app, arg).map(centered),
        "albums" | "artists" => Some(centered(library(app, kind, arg))),
        "genre" => Some(genre(app, arg)),
        "folders" | "folder" | "radio" => Some(centered(folders(app))),
        "lyrics" => Some(lyrics(app)),
        "settings" => Some(settings(app)),
        "profile" => profile(app),
        _ => {
            let missing = sub("This page does not exist.", 14.0);
            Some(container(missing).padding(40).into())
        }
    };
    if page.is_some() && app.covers.wait && !is_plain && app.covers.loading() {
        return (skeleton(app, route), None);
    }
    let page = page.unwrap_or_else(|| Space::new().into());
    (page, sticky(app, header))
}

struct HomeTiles {
    columns: usize,
    width: f32,
    height: f32,
    gap: f32,
}

fn home_tiles(app: &App) -> HomeTiles {
    let room = app.main_w() - 80.0;
    let columns = if room >= 720.0 { 4 } else { 2 };
    let width = |gap: f32| (room - gap * (columns - 1) as f32) / columns as f32;
    let height = match width(12.0) {
        400.0.. => 80.0,
        280.0.. => 64.0,
        _ => 48.0,
    };
    let gap = if height > 48.0 { 12.0 } else { 8.0 };
    HomeTiles {
        columns,
        width: width(gap),
        height,
        gap,
    }
}

struct Tile<'a> {
    name: &'a str,
    cover: Option<&'a str>,
    route: String,
    menu: Message,
}

fn home_tile<'a>(app: &'a App, tile: Tile<'a>, size: &HomeTiles) -> El<'a> {
    let (height, route) = (size.height, tile.route);
    let (text_size, play_size, gap) = match height > 48.0 {
        true => (16.0, 48.0, 16),
        false => (14.0, 32.0, 8),
    };
    let art = match tile.cover {
        Some(id) => cover(app, id, height, false),
        None => liked_art(height),
    };
    let name = ell(tile.name, size.width - height - 56.0, text_size, Bold);
    let idle = if app.menu_on(&route) { 0.2 } else { 0.1 };
    let body = button(row![art, name].spacing(gap).align_y(Center))
        .padding(0)
        .width(size.width)
        .height(height)
        .clip(true)
        .style(theme::btn([idle, 0.2, 0.3].map(tint), [TEXT; 3], 4.0))
        .on_press(Message::Nav(route.clone()));
    let tag = format!("tile:{route}");
    let shown = app.playing && app.ctx == route;
    let play = move |alpha| {
        let play = container(play_btn(app, play_size, &route, alpha));
        let play = play.align_right(Fill).center_y(height);
        play.padding([0, 8]).into()
    };
    let body = mouse_area(stack![body, rise(shown, play)]).on_right_press(tile.menu);
    track_hover(body, tag, None).into()
}

fn home<'a>(app: &'a App) -> Option<El<'a>> {
    const TITLES: [(&str, &str); 4] = [
        ("Recently played", "recent"),
        ("Recently added", "newest"),
        ("Most played", "frequent"),
        ("Random picks", "random"),
    ];
    const SPACING: f32 = 40.0;
    type Cards<'a> = Box<dyn ExactSizeIterator<Item = El<'a>> + 'a>;
    let home = app.data::<Home>("home")?;
    let (recent, playlists) = (&home[0], playlists(app));
    let liked = Tile {
        name: "Liked Songs",
        cover: None,
        route: "liked".into(),
        menu: Message::Noop,
    };
    let pinned = playlists.iter().take(3).map(|p| Tile {
        name: &p.name,
        cover: Some(&p.cover),
        route: format!("playlist:{}", p.id),
        menu: open_menu(MenuKind::Playlist(p.clone())),
    });
    let recents = recent.iter().map(|a| Tile {
        name: &a.name,
        cover: Some(&a.cover),
        route: format!("album:{}", a.id),
        menu: open_menu(album_menu(a)),
    });
    let tiles = std::iter::once(liked).chain(pinned).chain(recents).take(8);
    let tiles: Vec<_> = tiles.collect();
    let hot = tiles
        .iter()
        .find(|t| hovered(app, &format!("tile:{}", t.route)));
    let color = match hot {
        Some(tile) => tile.cover.map_or(LIKED, |id| head_color(app, id)),
        None => recent.first().map_or(GREY, |a| head_color(app, &a.cover)),
    };
    let size = home_tiles(app);
    let mut tiles = tiles.into_iter().peekable();
    let mut lines = Vec::new();
    while tiles.peek().is_some() {
        let line = tiles.by_ref().take(size.columns);
        let line = line.map(|tile| home_tile(app, tile, &size));
        lines.push(Row::with_children(line).spacing(size.gap).into());
    }
    let mut y = PAD + lines.len() as f32 * (size.height + size.gap) - size.gap + 16.0 + SPACING;
    let tiles = container(Column::from_vec(lines).spacing(size.gap));
    let tiles = tiles.padding(Padding::from([0.0, PAD]).bottom(16));
    let (columns, width) = app.grid();
    let full_height = width + CARD_TEXT + 8.0 + 24.0 * 1.3;
    let (offset, view) = app.scroll();
    let near = offset - full_height - SPACING..offset + view + full_height + SPACING;
    let albums = TITLES.into_iter().zip(home).map(|((title, sort), albums)| {
        let cards = albums.iter().take(columns);
        let cards = cards.map(|a| album_card(app, a, a.artist.as_ref()));
        let cards: Cards = Box::new(cards);
        (title, Some(format!("albums:{sort}")), cards)
    });
    let own = playlists
        .iter()
        .take(columns)
        .map(|p| playlist_card(app, p));
    let own: Cards = Box::new(own);
    let shelves = albums.chain([("Your playlists", None, own)]);
    let shelves = shelves.map(|(title, all, cards)| {
        let height = if cards.len() == 0 { 0.0 } else { full_height };
        let is_near = near.contains(&y);
        y += height + SPACING;
        match is_near {
            true => shelf(title, all, cards),
            false => Space::new().height(height).into(),
        }
    });
    let body = column![tiles].extend(shelves).spacing(SPACING);
    let top = theme::dim(theme::limit(color, theme::HEAD), 0.4);
    Some(fade(top, 256.0, body.padding([PAD, 16.0])))
}

fn initial(name: &str) -> (char, Color) {
    let first = name.chars().next().map_or('?', |c| c.to_ascii_uppercase());
    (first, theme::hue(first as usize))
}

pub fn avatar<'a>(name: &str, size: f32) -> Container<'a, Message> {
    let (first, color) = initial(name);
    let first = bold(first, size * 0.42).color(BG).center();
    let avatar = container(first).center(size);
    avatar.style(fill(color, size / 2.0))
}
