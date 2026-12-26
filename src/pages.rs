use std::{borrow::Cow, f32::consts::PI, sync::Arc};

use iced::font::Weight::{Bold, Medium, Normal};
use iced::widget::space::{horizontal, vertical};
use iced::widget::tooltip::Position::Top;
use iced::widget::{Column, Container, MouseArea, Row, Space, Text, container, text, text_input};
use iced::widget::{mouse_area, pick_list, rich_text, row, slider, span, stack};
use iced::{Center, Color, ContentFit, Fill, Padding, Right, Shrink, Size};
use iced::{border, color, padding};

use crate::api::{Album, Artist, Genre, Id, Info, Lyrics, Playlist, Song, Trio};
use crate::app::{
    ALBUM, ARTIST, AlbumPage, App, ArtistPage, Effect, Home, LARGE, LYRICS_TAB, Lib, Login,
    LyricHits, Menu, MenuKind, Message, PLAYLIST, PlaylistPage, Rows, SONG, SONGS_TAB, act,
    contains, menu_below, modal, panel, pressed_mods, set, task, with,
};
use crate::config::Settings;
use crate::theme::{self, ACCENT, BG, CLEAR, ELEVATED, GREY, SUB, TEXT, bold, either, ell};
use crate::theme::{across, down, fill, icon, link_btn, pairs, press, square, sub, tint, txt};
use crate::view::*;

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

type SongsPage = (Vec<Song>, usize);

pub(crate) const PAD: f32 = 24.0;
const HEADER_TOP: f32 = 72.0;
pub const PAGE: f32 = 1955.0;
const GRID_Y: f32 = 184.0;
pub const DIR_Y: f32 = 138.0;
const BAR: f32 = 104.0;
const HEAD: f32 = 54.0;
const TITLE_BAR: f32 = 64.0;
pub const SCROLL_STEP: f32 = 224.0;
const CARD_TEXT: f32 = 52.0;
const SHELF_GAP: f32 = 40.0;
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
        "search" => {
            let (tabs, left) = search_tabs(app);
            64.0 + theme::chips_wrap_h(tabs, app.main_w() - left - PAD) + HEAD
        }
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

fn huge(title: &str, width: f32, height: f32) -> Text<'_> {
    fit_title(title, width, height, &[96.0, 72.0, 48.0]).line_height(1.1)
}

pub fn grid_y(app: &App) -> f32 {
    match route_kind(app) {
        "genre" => (0.4 * app.view_size().1).round() + PAD + 40.0,
        "artists" => GRID_Y - 40.0,
        "discography" => GRID_Y - 16.0,
        "search" => list_y(app) - HEAD + CARDS_TOP,
        "albums" => {
            let sorts = ALBUM_SORTS.map(|(_, label)| label);
            GRID_Y + theme::chips_wrap_h(&sorts, app.main_w() - 2.0 * PAD)
        }
        _ => GRID_Y,
    }
}

pub fn rows_end(app: &App, rows: usize) -> f32 {
    if route_kind(app) == "songs" {
        return list_y(app) + rows as f32 * app.row_h();
    }
    let (columns, width) = app.grid();
    grid_y(app) + rows.div_ceil(columns) as f32 * (width + CARD_TEXT)
}

fn fade<'a>(top: Color, height: f32, body: impl Into<El<'a>>) -> El<'a> {
    let stops = [(0.0, top), (1.0, theme::PANEL)];
    back(&stops, Some(height), centered(body))
}

fn centered<'a>(content: impl Into<El<'a>>) -> El<'a> {
    let content = container(content).width(Fill).max_width(PAGE);
    container(content).center_x(Fill).into()
}

fn sticky_bar<'a>(content: impl Into<El<'a>>, color: Color) -> El<'a> {
    container(centered(content)).style(fill(color, 0.0)).into()
}

fn sticky_table<'a>(app: &App, c: Columns) -> El<'a> {
    sticky_bar(table_head(app, c, 0.0), color!(0x181818))
}

fn note<'a>(label: impl text::IntoFragment<'a>, size: f32, around: impl Into<Padding>) -> El<'a> {
    container(sub(label, size)).padding(around).into()
}

pub fn rule<'a>() -> El<'a> {
    theme::block(Fill, 1, tint(0.1), 0.0).into()
}

fn is_current(app: &App, route: &str) -> bool {
    app.source.page == route && app.current_song().is_some()
}

fn play_icon(app: &App, current: bool) -> char {
    either(current && app.playing, icon::PAUSE, icon::PLAY)
}

pub(crate) fn play_message(current: bool, route: &str) -> Message {
    match current {
        true => Message::Toggle,
        false => Message::PlayFrom(route.into(), 0, None),
    }
}

fn play_btn<'a>(app: &App, size: f32, route: &str, alpha: f32) -> El<'a> {
    let current = is_current(app, route);
    let glyph = icon(play_icon(app, current), size * 0.36).color(BG.scale_alpha(alpha));
    let msg = play_message(current, route);
    let play = square(glyph.center(), size, theme::accent(alpha), msg);
    let play = grow(play, either(size < 56.0, alpha, 0.0));
    if current {
        return play;
    }
    let warm = with(App::warm_page, route.into());
    mouse_area(play).on_enter(warm).into()
}

fn dots<'a>(route: String) -> El<'a> {
    let open = menu_below(with(App::library_menu, route), 4.0, 16.0);
    let dots = focus_btn(tool_btn(icon(icon::DOTS, 24.0), None), open, 16.0, false);
    tip(dots, "More options", Top)
}

fn heading<'a>(app: &App, title: impl Into<Cow<'a, str>>, all: Option<String>) -> El<'a> {
    let label = all.as_ref().map(|r| {
        let disc = r.starts_with("discography:") && r.matches(':').count() == 1;
        either(disc, "See discography", "Show all")
    });
    let link = label.map_or(0.0, |l| theme::width(l, 14.0, Bold) + 16.0);
    let title = ell(title, app.main_w() - 2.0 * PAD - link, 24.0, Bold).width(Fill);
    let head = across![0; title, all.map(Message::Nav).zip(label).map(|(open, label)| more_link(label, open))];
    head.padding([0.0, PAD]).into()
}

fn more_link<'a>(label: &'static str, message: Message) -> El<'a> {
    theme::ulink(label, f32::INFINITY, 14.0, Bold, SUB, message)
}

fn shelf<'a>(
    app: &App,
    title: impl Into<Cow<'a, str>>,
    all: Option<String>,
    cards: impl Iterator<Item = El<'a>>,
) -> El<'a> {
    let mut cards = cards.peekable();
    if cards.peek().is_none() {
        return Space::new().height(0).into();
    }
    down![8; heading(app, title, all), Row::with_children(cards).padding([0, 12])].into()
}

fn card<'a>(
    app: &'a App,
    cover_id: &str,
    title: &'a str,
    line: impl Into<Cow<'a, str>>,
    kind: &str,
    id: &str,
) -> El<'a> {
    let (width, size) = (app.grid().1, app.grid().1 - 24.0);
    let route = format!("{kind}:{id}");
    let play_route = route.clone();
    let play = move |alpha| {
        let play = container(play_btn(app, 48.0, &play_route, alpha));
        let play = play.align_right(width).align_bottom(12.0 + size);
        play.padding(padding::right(20).bottom(8)).into()
    };
    let key = title.as_ptr() as usize;
    let hot = app.menu_on(&route) && hovered(app, &format!("card:{key:#x}"));
    let lines = down![4; ell(title, size, 16.0, Medium), ell(line, size, 14.0, Normal).color(SUB)];
    let art = cover(app, cover_id, size, kind == "artist");
    let bg = [either(hot, ELEVATED, CLEAR), ELEVATED, theme::MENU];
    let style = theme::btn(bg, [TEXT; 3], 6.0);
    let card = press(down![8; art, lines], 12, style, Message::Nav(route.clone()));
    let card = card.width(width).height(width + CARD_TEXT);
    let card = stack![card, rise(app.playing && app.source.page == route, play)];
    let menu_route = route.clone();
    let menu = task(move |a| {
        a.hover = Some(format!("card:{key:#x}"));
        a.library_menu(menu_route.clone())
    });
    wrap(mouse_area(card).on_right_press(menu), Mode::Warm(route))
}

fn album_card<'a>(app: &'a App, a: &'a Album, line: impl Into<Cow<'a, str>>) -> El<'a> {
    card(app, &a.cover, &a.name, line, "album", &a.id)
}

fn artist_card<'a>(app: &'a App, a: &'a Artist) -> El<'a> {
    card(app, &a.cover, &a.name, "Artist", "artist", &a.id)
}

fn playlist_card<'a>(app: &'a App, p: &'a Playlist) -> El<'a> {
    let line = format!("By {}", p.owner);
    card(app, &p.cover, &p.name, line, "playlist", &p.id)
}

fn grid<'a>(
    app: &App,
    count: usize,
    layout: Option<(usize, f32, f32)>,
    cell: impl Fn(usize) -> El<'a>,
) -> El<'a> {
    let (columns, height, top) = layout.unwrap_or_else(|| {
        let (columns, width) = app.grid();
        (columns, width + CARD_TEXT, grid_y(app))
    });
    let lines = count.div_ceil(columns);
    let list = long_list(app.list_window(top), height, lines, 1, false, |line| {
        let first = line * columns;
        Row::with_children((first..(first + columns).min(count)).map(&cell)).into()
    });
    let around = Padding::new(12.0).top(0).bottom(PAD);
    container(list).padding(around).into()
}

fn centered_state<'a>(body: Column<'a, Message>, pad: impl Into<Padding>, full: bool) -> El<'a> {
    let b = container(body.align_x(Center)).padding(pad);
    if full {
        return b.center(Fill).into();
    }
    b.center_x(Fill).into()
}

fn load_state<'a>(app: &'a App, key: &str) -> Option<El<'a>> {
    let page = app.page(key);
    if let Some(error) = page.and_then(|page| page.downcast_ref::<String>()) {
        let retry = task(|a| {
            let key = a.key_of(&a.route);
            a.pages.cache.remove(&key);
            a.request(&key, 0)
        });
        let body = down![16; bold("Could not load this page.", 24.0), sub(error, 14.0), pill("Try again", retry)];
        return Some(centered_state(body, 80, false));
    }
    let waits =
        key == "home" && app.pages.is_loading("lib") && !app.pages.cache.contains_key("lib");
    let ready = page.is_some() && !waits && (app.route == key || app.pages.cache.contains_key(key));
    (!ready).then(|| skeleton(app, key))
}

fn skeleton<'a>(app: &'a App, key: &str) -> El<'a> {
    let bar = |width, height| bone(width, height, 4.0);
    if key == "home" {
        let ((tiles, tile, gap), (columns, width)) = (home_tiles(app), app.grid());
        let tile = |_| bar(tile.width, tile.height);
        let line = || Row::with_children((0..tiles).map(tile)).spacing(gap);
        let card = |_| {
            let lines = down![8; bar(width * 0.7, 14.0), bar(width * 0.5, 12.0)];
            let card = down![12; bone(width - 24.0, width - 24.0, 6.0), lines];
            card.padding(12).width(width).into()
        };
        let shelf = || {
            let head = container(bar(180.0, 22.0)).padding([0.0, PAD]);
            down![12; head, Row::with_children((0..columns).map(card)).padding([0, 12])]
        };
        let tiles = down![gap; line(), line()].padding(Padding::from([0.0, PAD]).bottom(16));
        let body = down![40; tiles, shelf(), shelf()];
        return body.padding([PAD, 16.0]).width(Fill).into();
    }
    if key == "folders" || key.starts_with("folder:") || key == "radio" {
        let title = container(bar(200.0, 32.0)).padding(Padding::new(PAD).top(HEADER_TOP));
        let row = |_| {
            let line = across![12; bar(40.0, 40.0), bar(280.0, 16.0)].padding([8, 16]);
            container(line).height(app.row_h()).into()
        };
        let rows = Column::with_children((0..8).map(row)).padding(Padding::new(PAD).top(0));
        return centered(down![0; title.width(Fill).height(DIR_Y), rows]);
    }
    if key.starts_with("lyrics:") {
        let color = app
            .current_song()
            .map_or(GREY, |s| head_color(app, &s.cover));
        let w = app.pane_w();
        let scale = either(w <= 800.0, 1.0, either(w <= 1600.0, 1.5, 2.0));
        let (size, width) = (
            app.cfg.settings.lyrics_size * scale,
            (w - 128.0).clamp(0.0, 1024.0),
        );
        let aligns = [
            iced::alignment::Horizontal::Left,
            iced::alignment::Horizontal::Center,
            iced::alignment::Horizontal::Right,
        ];
        let align = aligns[usize::from(app.cfg.settings.lyrics_align.min(2))];
        let lines = [0.68, 0.52, 0.78, 0.44, 0.62, 0.74, 0.48, 0.58]
            .map(|f| theme::block(width * f, size * 0.8, tint(0.12), 6.0).into());
        let body = Column::with_children(lines)
            .spacing(size * 0.6)
            .width(width)
            .align_x(align);
        let page = container(body).padding(64).center_x(Fill);
        let height = app.scroll().1.max(0.0);
        return page
            .height(height)
            .clip(true)
            .style(fill(theme::deep(color), 0.0))
            .into();
    }
    let size = art_px(app);
    let title = down![12; bar(80.0, 14.0), bar(360.0, 56.0), bar(220.0, 14.0)];
    let hero = row![bone(size, size, 6.0), title].spacing(PAD);
    let r = |_| across![12; bar(40.0, 40.0), down![8; bar(240.0, 14.0), bar(140.0, 12.0)]].into();
    let body = down![0; hero.align_y(iced::Bottom), bone(56.0, 56.0, 28.0)].extend((0..6).map(r));
    body.spacing(PAD).padding(PAD).width(Fill).into()
}

pub fn route(app: &App) -> (El<'_>, Option<El<'_>>) {
    let (kind, arg) = app.route.split_once(':').unwrap_or((&app.route, ""));
    let is_plain = matches!(kind, "search" | "genres" | "settings" | "lyrics" | "login");
    let search_loads = !arg.is_empty() && app.search.tab != LYRICS_TAB
        || arg.is_empty() && app.data::<String>("genres").is_some();
    let loads = !is_plain || matches!(kind, "search" | "genres") && search_loads;
    if loads && let Some(state) = load_state(app, &app.page_key(&app.route)) {
        return (state, None);
    }
    let page = match kind {
        "home" => home(app).map(|p| (p, None)),
        "album" | "playlist" | "liked" | "songs" => detail(app, kind),
        "artist" => artist(app),
        "discography" => discography(app),
        "search" | "genres" => search(app, arg),
        "albums" | "artists" => Some((centered(library(app, kind, arg)), None)),
        "genre" => Some((genre(app, arg), None)),
        "folders" | "folder" | "radio" => Some((centered(folders(app)), None)),
        "lyrics" => Some(lyrics(app)),
        "settings" => Some((settings(app), None)),
        "profile" => profile(app),
        _ => Some((note("This page does not exist.", 14.0, 40), None)),
    };
    if page.is_some() && app.covers.wait && !is_plain && app.covers.loading() {
        return (skeleton(app, &app.route), None);
    }
    page.unwrap_or_else(|| (Space::new().into(), None))
}

fn home_tiles(app: &App) -> (usize, Size, f32) {
    let room = app.main_w() - 80.0;
    let cols = either(room >= 720.0, 4, 2);
    let w = |g: f32| ((room - g * (cols - 1) as f32) / cols as f32).floor();
    let (h, g) = match w(12.0) {
        400.0.. => (80.0, 12.0),
        280.0.. => (64.0, 12.0),
        _ => (48.0, 8.0),
    };
    (cols, Size::new(w(g), h), g)
}

fn home<'a>(app: &'a App) -> Option<El<'a>> {
    let home = app.data::<Home>("home")?;
    let (recent, playlists) = (&home[0], playlists(app));
    let liked = std::iter::once(("Liked Songs", None, "liked".to_string()));
    let pinned = playlists.iter().take(3);
    let pinned = pinned.map(|p| (&*p.name, Some(&*p.cover), format!("playlist:{}", p.id)));
    let recents = recent.iter();
    let recents = recents.map(|a| (&*a.name, Some(&*a.cover), format!("album:{}", a.id)));
    let tiles: Vec<_> = liked.chain(pinned).chain(recents).take(8).collect();
    let hot = app.hover.as_deref().and_then(|h| h.strip_prefix("tile:"));
    let first = recent.first().map_or(GREY, |a| head_color(app, &a.cover));
    let color = match tiles.iter().find(|(.., route)| Some(route.as_str()) == hot) {
        Some((_, id, ..)) => id.map_or(LIKED, |id| app.covers.color(id).unwrap_or(GREY)),
        None => first,
    };
    let (per_line, size, gap) = home_tiles(app);
    let line_count = tiles.len().div_ceil(per_line);
    let tile = |(name, id, route): (&'a str, Option<&'a str>, String)| {
        let h = size.height;
        let (text_size, play_size, g) = either(h > 48.0, (16.0, 48.0, 16), (14.0, 32.0, 8));
        let r = border::left(4.0);
        let w = size.width - h - either(h > 48.0, 76.0, 48.0);
        let art = match id {
            Some(id) => cover_r(app, id, app.bucket(h), h, r),
            None => liked_art_r(h, r),
        };
        let idle = either(app.menu_on(&route), 0.2, 0.1);
        let style = theme::btn([idle, 0.2, 0.3].map(tint), [TEXT; 3], 4.0);
        let name = ell(name, w, text_size, Bold);
        let body = press(across![g; art, name], 0, style, Message::Nav(route.clone()));
        let body = body.width(size.width).height(h).clip(true);
        let shown = app.playing && app.source.page == route;
        let tag = format!("tile:{route}");
        let menu = with(App::library_menu, route.clone());
        let play = move |alpha| {
            let play = container(play_btn(app, play_size, &route, alpha));
            play.align_right(Fill).center_y(h).padding([0, 8]).into()
        };
        let body = mouse_area(stack![body, rise(shown, play)]).on_right_press(menu);
        track_hover(body, tag).into()
    };
    let mut tiles = tiles.into_iter().map(tile);
    let lines = (0..line_count).map(|_| {
        let line = Row::with_children(tiles.by_ref().take(per_line));
        line.spacing(gap).into()
    });
    let tiles = Column::with_children(lines).spacing(gap);
    let tiles = tiles.padding(Padding::from([0.0, PAD]).bottom(16));
    const TITLES: [(&str, &str); 4] = pairs! {
        "Recently played" => "recent", "Recently added" => "newest", "Most played" => "frequent",
        "Random picks" => "random"
    };
    let mut shelf_y = PAD + line_count as f32 * (size.height + gap) - gap + 16.0 + SHELF_GAP;
    let ((columns, width), (top, height)) = (app.grid(), app.list_window(0.0));
    let full = width + CARD_TEXT + 8.0 + 24.0 * theme::LINE;
    let near = top - full..top + height;
    let shelves = (0..=home.len()).map(|i| {
        let albums = home.get(i);
        let height = either(albums.map_or(playlists.len(), Vec::len) == 0, 0.0, full);
        let shown = near.contains(&shelf_y);
        shelf_y += height + SHELF_GAP;
        if !shown {
            return Space::new().height(height).into();
        }
        if let Some(albums) = albums {
            let (title, sort) = TITLES[i];
            let cards = albums.iter().take(columns);
            let cards = cards.map(|a| album_card(app, a, &*a.artist));
            shelf(app, title, Some(format!("albums:{sort}")), cards)
        } else {
            let cards = playlists.iter().take(columns);
            let cards = cards.map(|p| playlist_card(app, p));
            shelf(app, "Your playlists", None, cards)
        }
    });
    let body = down![SHELF_GAP; tiles].extend(shelves);
    let top = theme::dim(theme::limit(color, theme::HEAD));
    Some(fade(top, 256.0, body.padding([PAD, 16.0])))
}

pub fn avatar<'a>(name: &str, size: f32) -> Container<'a, Message> {
    let first = name.chars().next().map_or('?', |c| c.to_ascii_uppercase());
    let avatar = container(bold(first, size * 0.42).color(BG).center()).center(size);
    avatar.style(fill(theme::hue(first as usize), size / 2.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::advanced::renderer::{Headless, Style};
    use iced_test::runtime::user_interface::{Cache, UserInterface};

    #[test]
    fn lyrics_skeleton_draws_on_deep_background() {
        let mut a = App::default();
        a.route = "lyrics".into();
        a.queue = vec![Song {
            id: "s1".into(),
            title: "Track".into(),
            ..Default::default()
        }]
        .into();
        let mut r = iced::futures::executor::block_on(iced::Renderer::new(
            theme::figtree(Normal),
            16.into(),
            Some("tiny-skia"),
        ))
        .expect("tiny-skia");
        let mut ui = UserInterface::build(
            route(&a).0,
            Size::new(800.0, 600.0),
            Cache::default(),
            &mut r,
        );
        ui.draw(
            &mut r,
            &iced::Theme::Dark,
            &Style::default(),
            iced::mouse::Cursor::Unavailable,
        );
        let rgba = r.screenshot(Size::new(800, 600), 1.0, theme::PANEL);
        let deep = theme::deep(GREY).into_rgba8();
        assert_eq!(&rgba[(10 * 800 + 10) * 4..][..3], &deep[..3]);
        assert_ne!(&rgba[(10 * 800 + 10) * 4..][..3], &[0x12, 0x12, 0x12]);
    }
}
