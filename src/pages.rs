use std::{borrow::Cow, collections::HashMap, f32::consts::PI, sync::Arc};

use iced::font::Weight::{Black, Bold, Medium, Normal};
use iced::widget::{Column, Container, Row, Space, Text, button, container, image};
use iced::widget::{mouse_area, pick_list, row, slider, stack, text, text_input, tooltip};
use iced::{Center, Color, ContentFit, Fill, FillPortion, Padding, Right, Shrink, Size};
use iced::{border, color, gradient, padding};

use crate::api::{Album, Artist, Genre, Id, Info, Lyrics, Playlist, Song, Trio};
use crate::app::{
    App, Home, LARGE, Lib, Login, Menu, MenuKind, Message, Rows, act, contains, pressed_mods, set,
    task,
};
use crate::config::Settings;
use crate::theme::{self, ACCENT, BG, CLEAR, ELEVATED, GREY, SUB, TEXT, bold, either, ell};
use crate::theme::{across, down, fill, icon, link_btn, pairs, press, square, sub, tint, txt};
use crate::view::dialog::{ARTIST_DETAILS, DELETE_PLAYLIST, EDIT_PLAYLIST, SONG_DETAILS};
use crate::view::{El, Input, Mode, SONGS_BG, album_of, art, artists_line, back, bands, btn};
use crate::view::{
    byline, cover, fmt_dur, fmt_long, fmt_n, focus_btn, go, grow, hovered, icon_btn, large_cover,
};
use crate::view::{layer_btn, liked_art, media, open_menu, picker, pill, rise, scroll, shade, tag};
use crate::view::{tip, tool_btn, track_hover, wrap};

mod artist;
mod detail;
mod library;
mod lyrics;
mod menu;
mod panels;
mod search;
mod settings;
mod tracks;

pub use {artist::*, detail::*, library::*, lyrics::*, menu::*};
pub use {panels::*, search::*, settings::*, tracks::*};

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
    app.image(id, LARGE);
    app.covers.color(id).unwrap_or(GREY)
}

pub fn list_y(app: &App) -> f32 {
    let has_tools = own_playlist(app).is_some_and(|(p, s)| !s.is_empty() || p.song_count > 0);
    let below_hero = BAR + HEAD + either(has_tools, 42.0, 0.0);
    match route_kind(app) {
        "search" => 64.0 + HEAD,
        "artist" if banner(app).is_some() => banner_h(app) + below_hero,
        "profile" => {
            let top = app.data::<(Vec<Artist>, Vec<Song>)>("profile");
            let has_artists = top.is_some_and(|(artists, _)| !artists.is_empty());
            hero_h(app) + below_hero + 34.4 + either(has_artists, app.grid().1 + 153.4, 0.0)
        }
        _ => hero_h(app) + below_hero,
    }
}

pub fn plural(count: u32, word: &str) -> String {
    let s = either(count == 1, "", "s");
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
    let stops = [(0.0, top), (1.0, theme::PANEL)];
    back(&stops, Some(height), centered(body))
}

fn centered<'a>(content: impl Into<El<'a>>) -> El<'a> {
    let content = container(content).max_width(PAGE);
    container(content).center_x(Fill).into()
}

pub fn rule<'a>() -> El<'a> {
    theme::block(Fill, 1, tint(0.1), 0.0).into()
}

fn is_current(app: &App, route: &str) -> bool {
    app.queue_page == route && app.current_song().is_some()
}

fn play_icon(app: &App, current: bool) -> char {
    either(current && app.playing, icon::PAUSE, icon::PLAY)
}

fn play_message(app: &App, route: &str) -> Message {
    let play = Message::PlayPage(route.into(), 0);
    either(is_current(app, route), Message::Toggle, play)
}

fn play_btn<'a>(app: &App, size: f32, route: &str, alpha: f32) -> El<'a> {
    let current = is_current(app, route);
    let glyph = icon(play_icon(app, current), size * 0.4);
    let glyph = glyph.color(BG.scale_alpha(alpha)).center();
    let shades = [ACCENT, theme::ACCENT_LIGHT, theme::ACCENT_DARK];
    let style = theme::solid(shades.map(|c| c.scale_alpha(alpha)), BG);
    let play = square(glyph, size, style, play_message(app, route));
    let play = grow(play, either(size < 56.0, alpha, 0.0));
    let warm = Message::Warm(route.into());
    if current {
        play
    } else {
        mouse_area(play).on_enter(warm).into()
    }
}

fn heart_btn<'a>(kind: usize, id: &str, on: bool, size: f32) -> El<'a> {
    let flip = Message::Star(kind, vec![id.into()], !on);
    tool_btn(theme::saved(on, size), flip).into()
}

fn follow_btn<'a>(app: &App, id: &str, starred: bool) -> El<'a> {
    let on = app.star_state(ARTIST, id).unwrap_or(starred);
    let flip = Message::Star(ARTIST, vec![id.into()], !on);
    pill(either(on, "Following", "Follow"), flip)
}

fn album_menu(album: &Album) -> MenuKind {
    MenuKind::Album(Box::new(album.clone()))
}

fn dots<'a>(kind: MenuKind) -> El<'a> {
    let open = Message::MenuBelow(Box::new(open_menu(kind)), 4.0, 16.0);
    focus_btn(tool_btn(icon(icon::DOTS, 24.0), open.clone()), open, 16.0)
}

fn heading<'a>(title: impl text::IntoFragment<'a>, all: Option<String>) -> El<'a> {
    let all = all.map(|route| {
        let discography = route.starts_with("discography:") && route.matches(':').count() == 1;
        let label = either(discography, "See discography", "Show all");
        more_link(label, Message::Nav(route))
    });
    let head = container(across![0; bold(title, 24.0).width(Fill), all]);
    head.padding([0.0, PAD]).into()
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
    down![8; heading(title, all), container(Row::with_children(cards)).padding([0, 12])].into()
}

fn card<'a>(
    app: &'a App,
    cover_id: &str,
    title: &'a str,
    line: impl Into<Cow<'a, str>>,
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
    let idle = either(app.menu_on(&route) && hovered(app, &tag), ELEVATED, CLEAR);
    let title = ell(title, size, 16.0, Medium);
    let lines = down![4; title, ell(line, size, 14.0, Normal).color(SUB)];
    let art = cover(app, cover_id, size, matches!(kind, MenuKind::Artist(_)));
    let style = theme::btn([idle, ELEVATED, BG], [TEXT; 3], 6.0);
    let card = press(down![8; art, lines], 12, style, Message::Nav(route.clone()));
    let card = card.width(width).height(width + CARD_TEXT);
    let card = stack![card, rise(app.playing && app.queue_page == route, play)];
    let menu = task(move |a| {
        a.hover = Some(tag.clone());
        a.update(open_menu(kind.clone()))
    });
    let warm = Message::Warm(route);
    mouse_area(card).on_right_press(menu).on_enter(warm).into()
}

fn album_card<'a>(app: &'a App, album: &'a Album, line: impl Into<Cow<'a, str>>) -> El<'a> {
    let (route, kind) = (format!("album:{}", album.id), album_menu(album));
    card(app, &album.cover, &album.name, line, route, kind)
}

fn artist_card<'a>(app: &'a App, artist: &'a Artist) -> El<'a> {
    let route = format!("artist:{}", artist.id);
    let kind = MenuKind::Artist(artist.clone());
    card(app, &artist.cover, &artist.name, "Artist", route, kind)
}

fn playlist_card<'a>(app: &'a App, playlist: &'a Playlist) -> El<'a> {
    let line = format!("By {}", playlist.owner);
    let route = format!("playlist:{}", playlist.id);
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
    let (offset, view) = app.scroll();
    let list = long_list((offset - top, view), height, lines, 1, |line| {
        let first = line * columns;
        Row::with_children((first..(first + columns).min(count)).map(&cell)).into()
    });
    let around = Padding::new(12.0).top(0).bottom(PAD);
    container(list).padding(around).into()
}

fn state<'a>(app: &'a App, key: &str) -> Option<El<'a>> {
    if let Some(error) = app.data::<String>(key) {
        let title = bold("Could not load this page.", 24.0);
        let body = down![16; title, sub(error, 14.0), pill("Try again", task(App::retry))];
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
        let ((tiles, tile, gap), (columns, width)) = (home_tiles(app), app.grid());
        let line =
            || Row::with_children((0..tiles).map(|_| bar(tile.width, tile.height))).spacing(gap);
        let card = || {
            let lines = down![8; bar(width * 0.7, 14.0), bar(width * 0.5, 12.0)];
            let card = down![12; bone(width - 24.0, width - 24.0, 6.0), lines];
            container(card).padding(12).width(width).into()
        };
        let shelf = || {
            let head = container(bar(180.0, 22.0)).padding([0.0, PAD]);
            let cards = container(Row::with_children((0..columns).map(|_| card())));
            down![12; head, cards.padding([0, 12])]
        };
        let tiles = container(down![gap; line(), line()]);
        let tiles = tiles.padding(Padding::from([0.0, PAD]).bottom(16));
        let body = down![40; tiles, shelf(), shelf()];
        return body.padding([PAD, 16.0]).width(Fill).into();
    }
    let size = art_px(app);
    let title = down![12; bar(80.0, 14.0), bar(360.0, 56.0), bar(220.0, 14.0)];
    let hero = row![bone(size, size, 6.0), title].spacing(PAD);
    let rows = (0..6)
        .map(|_| across![12; bar(40.0, 40.0), down![8; bar(240.0, 14.0), bar(140.0, 12.0)]].into());
    let body = down![0; hero.align_y(iced::Bottom), bone(56.0, 56.0, 28.0)].extend(rows);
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
    let missing = || container(sub("This page does not exist.", 14.0)).padding(40);
    let page = match kind {
        "home" => home(app),
        "album" | "playlist" | "liked" | "songs" => track_list(app).map(|list| {
            let (page, songs, columns) = &list;
            let columns = (!songs.is_empty()).then_some(*columns);
            header = Some((page.title, page.color, columns));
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
        _ => Some(missing().into()),
    };
    if page.is_some() && app.covers.wait && !is_plain && app.covers.loading() {
        return (skeleton(app, route), None);
    }
    let page = page.unwrap_or_else(|| Space::new().into());
    (page, sticky(app, header))
}

fn home_tiles(app: &App) -> (usize, Size, f32) {
    let room = app.main_w() - 80.0;
    let columns = either(room >= 720.0, 4, 2);
    let width = |gap: f32| (room - gap * (columns - 1) as f32) / columns as f32;
    let height = match width(12.0) {
        400.0.. => 80.0,
        280.0.. => 64.0,
        _ => 48.0,
    };
    let gap = either(height > 48.0, 12.0, 8.0);
    (columns, Size::new(width(gap), height), gap)
}

type Tile<'a> = (&'a str, Option<&'a str>, String, Message);

fn home_tile<'a>(app: &'a App, (name, id, route, menu): Tile<'a>, size: Size) -> El<'a> {
    let height = size.height;
    let (text_size, play_size, gap) = either(height > 48.0, (16.0, 48.0, 16), (14.0, 32.0, 8));
    let art = id.map(|id| cover(app, id, height, false));
    let art = art.unwrap_or_else(|| liked_art(height));
    let name = ell(name, size.width - height - 56.0, text_size, Bold);
    let idle = either(app.menu_on(&route), 0.2, 0.1);
    let style = theme::btn([idle, 0.2, 0.3].map(tint), [TEXT; 3], 4.0);
    let open = Message::Nav(route.clone());
    let body = press(across![gap; art, name], 0, style, open);
    let body = body.width(size.width).height(height).clip(true);
    let tag = format!("tile:{route}");
    let shown = app.playing && app.queue_page == route;
    let play = move |alpha| {
        let play = container(play_btn(app, play_size, &route, alpha));
        let play = play.align_right(Fill).center_y(height);
        play.padding([0, 8]).into()
    };
    let body = mouse_area(stack![body, rise(shown, play)]).on_right_press(menu);
    track_hover(body, tag, None).into()
}

fn home<'a>(app: &'a App) -> Option<El<'a>> {
    const TITLES: [(&str, &str); 4] = pairs! {
        "Recently played" => "recent", "Recently added" => "newest", "Most played" => "frequent",
        "Random picks" => "random"
    };
    const SPACING: f32 = 40.0;
    type Cards<'a> = Box<dyn ExactSizeIterator<Item = El<'a>> + 'a>;
    let home = app.data::<Home>("home")?;
    let (recent, playlists) = (&home[0], playlists(app));
    let liked = ("Liked Songs", None, "liked".to_string(), Message::Noop);
    let pinned = playlists.iter().take(3).map(|p| {
        let (route, menu) = (format!("playlist:{}", p.id), MenuKind::Playlist(p.clone()));
        (&*p.name, Some(&*p.cover), route, open_menu(menu))
    });
    let recents = recent.iter().map(|a| {
        let menu = open_menu(album_menu(a));
        (&*a.name, Some(&*a.cover), format!("album:{}", a.id), menu)
    });
    let tiles = std::iter::once(liked).chain(pinned).chain(recents).take(8);
    let tiles: Vec<Tile> = tiles.collect();
    let is_hot = |(_, _, route, _): &&Tile| hovered(app, &format!("tile:{route}"));
    let color = match tiles.iter().find(is_hot) {
        Some((_, id, ..)) => id.map_or(LIKED, |id| head_color(app, id)),
        None => recent.first().map_or(GREY, |a| head_color(app, &a.cover)),
    };
    let (per_line, size, gap) = home_tiles(app);
    let lines = tiles.len().div_ceil(per_line);
    let mut tiles = tiles.into_iter().map(|tile| home_tile(app, tile, size));
    let lines = (0..lines).map(|_| {
        let line = Row::with_children(tiles.by_ref().take(per_line));
        line.spacing(gap).into()
    });
    let mut y = PAD + lines.len() as f32 * (size.height + gap) - gap + 16.0 + SPACING;
    let tiles = container(Column::with_children(lines).spacing(gap));
    let tiles = tiles.padding(Padding::from([0.0, PAD]).bottom(16));
    let (columns, width) = app.grid();
    let full_height = width + CARD_TEXT + 8.0 + 24.0 * 1.3;
    let (offset, view) = app.scroll();
    let near = offset - full_height - SPACING..offset + view + full_height + SPACING;
    let albums = TITLES.into_iter().zip(home).map(|((title, sort), albums)| {
        let cards = albums.iter().take(columns);
        let cards: Cards = Box::new(cards.map(|a| album_card(app, a, a.artist.as_ref())));
        (title, Some(format!("albums:{sort}")), cards)
    });
    let own = playlists.iter().take(columns);
    let own: Cards = Box::new(own.map(|p| playlist_card(app, p)));
    let shelves = albums.chain([("Your playlists", None, own)]);
    let shelves = shelves.map(|(title, all, cards)| {
        let height = either(cards.len() == 0, 0.0, full_height);
        let is_near = near.contains(&y);
        y += height + SPACING;
        match is_near {
            true => shelf(title, all, cards),
            false => Space::new().height(height).into(),
        }
    });
    let body = down![0; tiles].extend(shelves).spacing(SPACING);
    let top = theme::dim(theme::limit(color, theme::HEAD), 0.4);
    Some(fade(top, 256.0, body.padding([PAD, 16.0])))
}

fn initial(name: &str) -> (char, Color) {
    let first = name.chars().next().map_or('?', |c| c.to_ascii_uppercase());
    (first, theme::hue(first as usize))
}

pub fn avatar<'a>(name: &str, size: f32) -> Container<'a, Message> {
    let (first, color) = initial(name);
    let avatar = container(bold(first, size * 0.42).color(BG).center()).center(size);
    avatar.style(fill(color, size / 2.0))
}
