use std::borrow::Cow;
use std::sync::LazyLock;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use iced::font::Weight::{Black, Bold, Medium, Normal};
use iced::mouse::{Interaction, ScrollDelta};
use iced::widget::tooltip::Position::{Bottom, Left, Right, Top};
use iced::widget::{
    Button, Column, Container, MouseArea, Row, Scrollable, Space, Text, button, column, container,
    hover, image, mouse_area, row, scrollable, slider, stack, text, text_editor, text_input,
    tooltip,
};
use iced::{Background, Border, Center, Color, ContentFit, Element, Fill, FillPortion, Padding};
use iced::{border, color, padding};

use crate::api::{Album, Artist, Info, Playlist, Song};
use crate::app::{
    App, DOWN, Lib, MODS, Menu, MenuKind, Message, act, contains, key_label, set, task,
};
use crate::pages::{self, ADD_PANEL, ARTIST, DEVICE_PANEL, DOT, PLAYING_PANEL, QUEUE_PANEL, SONG};
use crate::theme::{
    self, ACCENT, BG, CHIP, CLEAR, ELEVATED, GREY, MENU, SUB, TEXT, bold, ell, fill, icon,
    link_btn, sub, tint, txt,
};

pub mod dialog;
mod glide;
mod library;
mod player;
mod wrap;

use self::wrap::{Mode, Wrap};

pub const SCROLL: &str = "main-scroll";
pub const SONGS_BG: Color = color!(0x006450);
pub const PLAYER_BAR: f32 = 88.0;
const TOP_BAR: f32 = 64.0;
pub const LAYER: &str = "layer";
const GAP: f32 = 8.0;

pub type El<'a> = Element<'a, Message>;

static CORNERS: LazyLock<[image::Handle; 4]> = LazyLock::new(|| {
    [(0, 0), (15, 0), (0, 15), (15, 15)].map(|(corner_x, corner_y)| {
        let pixels = (0..256).flat_map(|i: u32| {
            let x = (i % 16).abs_diff(corner_x) as f32;
            let y = (i / 16).abs_diff(corner_y) as f32;
            let to_center = |edge: f32, sample: u32| 15.875 - edge - sample as f32 / 4.0;
            let outside = |s: &u32| to_center(x, s % 4).hypot(to_center(y, s / 4)) > 16.0;
            [0, 0, 0, ((0..16).filter(outside).count() * 255 / 16) as u8]
        });
        image::Handle::from_rgba(16, 16, pixels.collect::<Vec<u8>>())
    })
});

static GLOW: LazyLock<image::Handle> = LazyLock::new(|| {
    let erf = |x: f32| {
        let (square, a) = (x * x, 0.147);
        let power = -square * (1.2732 + a * square) / (1.0 + a * square);
        x.signum() * (1.0 - power.exp()).sqrt()
    };
    let blur = |d: f32| (erf((116.0 - d) / 42.43) + erf((116.0 + d) / 42.43)) / 2.0;
    let pixels = (0..352 * 352).flat_map(|i: u32| {
        let [x, y] = [i % 352, i / 352].map(|v| v as f32 - 175.5);
        let outside = x.abs().max(y.abs()) > 115.0;
        let alpha = f32::from(outside) * 127.5 * blur(x) * blur(y - 4.0);
        [0, 0, 0, alpha.round() as u8]
    });
    image::Handle::from_rgba(352, 352, pixels.collect::<Vec<u8>>())
});

pub fn btn<'a>(content: impl Into<El<'a>>, message: Message) -> Button<'a, Message> {
    link_btn(content, TEXT, message)
}

pub fn go(kind: &str, id: &str) -> Message {
    match id.is_empty() {
        true => Message::Noop,
        false => Message::Nav(format!("{kind}:{id}")),
    }
}

pub fn open_menu(kind: MenuKind) -> Message {
    Message::Menu(Box::new(kind))
}

pub fn hovered(app: &App, tag: &str) -> bool {
    app.hover.as_deref() == Some(tag)
}

fn square_btn<'a>(glyph: Text<'a>, size: f32, message: Message) -> Button<'a, Message> {
    let button = theme::square(glyph.center(), size);
    button.style(theme::link(SUB)).on_press(message)
}

pub fn icon_btn<'a>(glyph: char, size: f32, message: Message) -> Button<'a, Message> {
    square_btn(icon(glyph, size), size * 2.0, message)
}

pub fn tool_btn<'a>(glyph: Text<'a>, message: Message) -> Button<'a, Message> {
    square_btn(glyph, 32.0, message)
}

pub fn picker<'a>(app: &App, kind: MenuKind, label: &'a str, glyph: char) -> Button<'a, Message> {
    let color = if app.menu_is(&kind) { TEXT } else { SUB };
    let label = txt(label, 14.0).font(theme::figtree(Normal));
    let content = row![label, icon(glyph, 16.0)].spacing(8).align_y(Center);
    link_btn(content, color, open_menu(kind))
}

fn wrap<'a>(content: impl Into<El<'a>>, mode: Mode<'a>) -> El<'a> {
    let content = content.into();
    Element::new(Wrap { content, mode })
}

pub fn focusable<'a>(
    content: impl Into<El<'a>>,
    message: Option<Message>,
    radius: f32,
    id: Option<&'static str>,
) -> El<'a> {
    let id = id.map(Into::into);
    let mode = Mode::Focus {
        message,
        radius,
        id,
    };
    wrap(content, mode)
}

pub fn live<'a>(
    clock: Box<dyn Fn() -> f32>,
    running: bool,
    build: impl Fn(f32) -> El<'a> + 'a,
) -> El<'a> {
    let shown = clock();
    let content = build(shown);
    let mode = Mode::Live {
        clock,
        build: Box::new(build),
        running,
        shown,
    };
    wrap(content, mode)
}

pub fn smooth(content: El<'_>, smooth: bool, lyric_line: usize, load_covers: bool) -> El<'_> {
    let mode = Mode::Root {
        smooth,
        lyric_line,
        load_covers,
    };
    wrap(content, mode)
}

pub fn scroll<'a>(content: impl Into<El<'a>>) -> Scrollable<'a, Message> {
    scrollable(wrap(content, Mode::Pane)).style(theme::scroll)
}

pub fn track_hover<'a>(
    area: MouseArea<'a, Message>,
    tag: String,
    outer: Option<&'static str>,
) -> MouseArea<'a, Message> {
    let left = tag.clone();
    area.on_enter(act(move |a| a.hover = Some(tag.clone())))
        .on_exit(act(move |a| {
            let other = a.hover.take().filter(|h| *h != left);
            a.hover = other.or(outer.map(Into::into));
        }))
}

pub fn album_of(song: &Song) -> Message {
    match song.url.is_empty() {
        true => go("album", &song.album_id),
        false => Message::Nav("radio".into()),
    }
}

pub fn shade<'a>(glyph: char, radius: f32, message: Message) -> El<'a> {
    let glyph = container(icon(glyph, 20.0).color(TEXT)).center(48);
    btn(glyph.style(fill(BG.scale_alpha(0.5), radius)), message).into()
}

pub fn grow<'a>(content: impl Into<El<'a>>, shadow: f32) -> El<'a> {
    wrap(content, Mode::Grow { shadow })
}

pub fn glow<'a>(content: impl Into<El<'a>>) -> El<'a> {
    wrap(content, Mode::Glow)
}

pub fn pill<'a>(label: &'a str, message: Message) -> El<'a> {
    grow(theme::pill_btn(bold(label, 14.0), message), 0.0)
}

pub fn rise<'a>(shown: bool, build: impl Fn(f32) -> El<'a> + 'a) -> El<'a> {
    let content = build(0.0);
    let build = Box::new(build);
    wrap(content, Mode::Rise { build, shown })
}

pub fn virtual_rows<'a>(content: impl Into<El<'a>>, first: usize) -> El<'a> {
    wrap(content, Mode::Rows { first })
}

pub fn turned<'a>(content: impl Into<El<'a>>, image: image::Handle, size: f32) -> El<'a> {
    wrap(content, Mode::Turned { image, size })
}

pub fn back<'a>(stops: &[(f32, Color)], height: Option<f32>, content: impl Into<El<'a>>) -> El<'a> {
    let stops = stops.to_vec();
    wrap(content, Mode::Bands { stops, height })
}

pub fn bands<'a>(stops: &[(f32, Color)]) -> El<'a> {
    back(stops, None, Space::new().width(Fill).height(Fill))
}

fn corner_radius(size: f32) -> f32 {
    if size < 100.0 { 4.0 } else { 6.0 }
}

pub fn art<'a>(size: f32, glyph: Text<'a>, background: impl Into<Background>) -> El<'a> {
    let glyph = container(glyph.size(size * 0.38).center()).center(size);
    glyph
        .style(fill(background.into(), corner_radius(size)))
        .into()
}

pub fn cover(app: &App, id: &str, size: f32, round: bool) -> El<'static> {
    let radius = if round {
        size / 2.0
    } else {
        corner_radius(size)
    };
    if let Some(handle) = app.image(id, app.bucket(size)) {
        let image = image(handle).width(size).height(size);
        return image
            .border_radius(radius)
            .content_fit(ContentFit::Cover)
            .into();
    }
    let glyph = if round { icon::USER } else { icon::MUSIC };
    let glyph = icon(glyph, size * 0.38).color(SUB).center();
    let blank = container(glyph).center(size);
    blank.style(fill(ELEVATED, radius)).into()
}

pub fn liked_art<'a>(size: f32) -> El<'a> {
    let heart = theme::filled(theme::fill::HEART, 0.0).color(TEXT);
    let colors = iced::gradient::Linear::new(2.4)
        .add_stop(0.0, color!(0x450af5))
        .add_stop(1.0, color!(0xc4efd9));
    art(size, heart, colors)
}

pub fn media<'a>(
    art: El<'a>,
    title: &'a str,
    line: impl Into<Cow<'a, str>>,
    width: f32,
    color: Color,
) -> Row<'a, Message> {
    let line = line.into();
    let line = (!line.is_empty()).then(|| ell(line, width, 14.0, Normal).color(SUB));
    let lines = column![ell(title, width, 16.0, Medium).color(color), line].spacing(2);
    row![art, lines.width(Fill)].spacing(12).align_y(Center)
}

pub fn artists_line<'a>(artists: &'a [Artist], size: f32, width: f32, color: Color) -> El<'a> {
    let comma = theme::width(", ", size, Normal);
    let mut room = width;
    let mut line = Row::new();
    for (n, artist) in artists.iter().enumerate() {
        if room < size {
            break;
        }
        let (name, left): (Cow<str>, f32) = match n {
            0 => ((&*artist.name).into(), 0.0),
            _ => (format!(", {}", artist.name).into(), comma),
        };
        let full = theme::width(&name, size, Normal);
        let name = ell(name, room, size, Normal);
        line = line.push(if artist.id.is_empty() {
            name.color(color).into()
        } else {
            let link = link_btn(name, color, go("artist", &artist.id));
            theme::underline(link, left, full.min(room) - left, size)
        });
        if n + 1 < artists.len() {
            room -= full;
        }
    }
    line.into()
}

pub fn byline<'a>(song: &'a Song, width: f32, color: Color) -> El<'a> {
    let explicit = song.explicit.then(|| {
        let letter = bold("E", 10.0).color(BG);
        container(letter).center(16).style(fill(SUB, 2.0))
    });
    let width = if song.explicit { width - 20.0 } else { width };
    let names = artists_line(&song.artists, 14.0, width, color);
    row![explicit, names].spacing(4).align_y(Center).into()
}

pub fn tag<'a>(label: Text<'a>, padding: [u16; 2]) -> Container<'a, Message> {
    let label = container(label.color(SUB)).padding(padding);
    label.style(fill(tint(0.1), 4.0))
}

pub fn fmt_dur(seconds: f32) -> String {
    let s = seconds as u64;
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

pub fn fmt_n(n: usize) -> String {
    let digits = n.to_string();
    let groups = digits.as_bytes().rchunks(3).rev();
    let groups = groups.map(|g| str::from_utf8(g).expect("digits"));
    groups.collect::<Vec<_>>().join(",")
}

pub fn fmt_long(seconds: f32) -> String {
    match seconds as u64 {
        s @ 3600.. => format!("{} hr {} min", s / 3600, s % 3600 / 60),
        s @ 60.. => format!("{} min {} sec", s / 60, s % 60),
        s => format!("{s} sec"),
    }
}

fn keycaps<'a>(combo: &str, size: f32, color: Color) -> Row<'a, Message> {
    let edge = border::rounded(4).color(theme::DIM).width(1);
    let keycap = |key: &str| {
        let key = txt(key.to_string(), size).color(color);
        let key = container(key).padding([0, 6]).center_y(size * 1.75);
        let style = move |_: &_| container::Style::default().border(edge);
        key.style(style).into()
    };
    Row::with_children(combo.split('+').map(keycap)).spacing(4)
}

pub fn tip<'a>(
    content: impl Into<El<'a>>,
    label: impl text::IntoFragment<'a>,
    side: tooltip::Position,
) -> El<'a> {
    let label = txt(label, 14.0).line_height(theme::line_height(20.0));
    let label = container(label).padding([4, 8]).style(fill(MENU, 4.0));
    let tip = tooltip(content, label, side).gap(8).padding(0);
    tip.delay(Duration::from_millis(200)).into()
}

fn search_bar(app: &App) -> El<'_> {
    const HINT: &str = "What do you want to play?";
    let empty = app.search_q.is_empty();
    let is_open = app.route.starts_with("search");
    let idle = if hovered(app, "search") {
        CHIP
    } else {
        ELEVATED
    };
    let field = text_input(HINT, &app.search_q)
        .id("search")
        .on_input(|text| task(move |a| a.type_search(text.clone(), 0, false)))
        .on_submit(task(|a| a.update(Message::Search(a.search_q.clone()))))
        .style(theme::input([idle, CHIP], [BG, TEXT], [0.0, 2.0], 500.0))
        .icon(theme::glass(24.0, 12.0))
        .font(theme::figtree(Medium))
        .size(16)
        .line_height(theme::line_height(22.0))
        .padding(Padding::new(13.0).left(12.0).right(100.0))
        .width(474);
    let open = Message::Nav("search".into());
    let click = if empty && !is_open {
        open.clone()
    } else {
        Message::Noop
    };
    let clear = Message::Search(String::new());
    let clear_btn = (!empty).then(|| tip(icon_btn(icon::X, 20.0, clear.clone()), "Clear", Bottom));
    let (glyph, color) = match app.route == "search" && empty {
        true => (icon::BROWSE_ON, TEXT),
        false => (icon::BROWSE, SUB),
    };
    let browse = link_btn(icon(glyph, 24.0), color, if is_open { clear } else { open });
    let divider = theme::block(1, 25, theme::DIM, 0.0);
    let tools = row![clear_btn, divider, tip(browse, "Browse", Bottom)].spacing(12);
    let tools = container(tools.align_y(Center)).padding(padding::right(16));
    let tools = tools.align_right(474).center_y(48);
    let field = stack![mouse_area(field).on_release(click), tools].clip(true);
    let keys = app.binding("search");
    let keys = (empty && !keys.is_empty()).then(|| keycaps(&key_label(keys), 14.0, SUB));
    let after_hint = 62.0 + theme::width(HINT, 16.0, Medium);
    let keys = container(keys)
        .padding(padding::left(after_hint))
        .center_y(48);
    track_hover(mouse_area(hover(field, keys)), "search".into(), None).into()
}

fn top_bar(app: &App) -> El<'_> {
    let arrow = |glyph: char, on: bool, label: &'static str, message: Message| {
        let color = if on { SUB } else { theme::DIM };
        let arrow = theme::square(icon(glyph, 24.0).center(), 32.0).style(theme::link(color));
        tip(arrow.on_press_maybe(on.then_some(message)), label, Bottom)
    };
    let newer = app.hi + 1 < app.history.len();
    let arrows = row![
        arrow(icon::LEFT, app.hi > 0, "Go back", Message::Back),
        arrow(icon::RIGHT, newer, "Go forward", Message::Fwd)
    ];
    let home = match app.route == "home" {
        true => icon(icon::HOME_ON, 24.0).color(TEXT),
        false => icon(icon::HOME, 24.0),
    };
    let home = theme::square(home.center(), 48.0).style(theme::round(ELEVATED));
    let home = home.on_press(Message::Nav("home".into()));
    let user = pages::user(app);
    let avatar = button(pages::avatar(user, 32.0)).padding(8);
    let avatar = avatar.style(theme::round(ELEVATED));
    let settings = icon_btn(icon::SETTINGS, 18.0, Message::Nav("settings".into()));
    let account = row![
        tip(settings, "Settings", Bottom),
        tip(avatar.on_press(open_menu(MenuKind::User)), user, Bottom),
    ];
    let account = account.spacing(8).align_y(Center);
    let bar = row![
        arrows.spacing(8).width(Fill),
        tip(home, "Home", Bottom),
        search_bar(app),
        container(account).align_right(Fill)
    ];
    let bar = bar.spacing(8).align_y(Center);
    bar.padding([0, 8]).height(TOP_BAR).into()
}

fn shield<'a>(content: impl Into<El<'a>>, message: Message) -> El<'a> {
    let area = mouse_area(content).on_press(message.clone());
    let area = area.on_right_press(message);
    area.interaction(Interaction::Idle).into()
}

fn scrim<'a>(color: Color) -> El<'a> {
    shield(theme::block(Fill, Fill, color, 0.0), Message::MenuClose)
}

fn menu_layer<'a>(app: &'a App, menu: &'a Menu) -> El<'a> {
    let (view_width, view_height) = app.view_size();
    let (max_x, max_y) = (view_width - GAP, view_height - GAP);
    let panel = pages::menu(app, menu, 0);
    let (width, height) = (panel.width, panel.height);
    let x = match menu.x + width > max_x {
        true => menu.x + menu.dx - width,
        false => menu.x,
    };
    let y = match menu.y + height > max_y {
        true => menu.y - 2.0 * menu.dy - height,
        false => menu.y,
    };
    let x = x.min(max_x - width).max(GAP);
    let y = y.min(max_y - height).max(GAP);
    let submenu = (menu.sub > 0).then(|| {
        let sub = pages::menu(app, menu, menu.sub);
        let left = match x + width + sub.width + 4.0 > view_width {
            true => x - sub.width + 4.0,
            false => x + width - 4.0,
        };
        let row = ((menu.sub_y - y - 4.0) / 40.0).floor();
        let top = (y + row * 40.0).min(max_y - sub.height).max(GAP);
        let at = padding::top(top).left(left.max(GAP));
        container(shield(sub.content, Message::Noop)).padding(at)
    });
    let main = container(shield(panel.content, Message::Noop));
    let main = main.padding(padding::top(y).left(x));
    stack![scrim(CLEAR), main, submenu].into()
}

fn overlays(app: &App) -> impl Iterator<Item = El<'_>> {
    let modal = app.modal.as_ref().map(|(id, kind)| {
        let dim = match *kind {
            dialog::DELETE_PLAYLIST | dialog::REPLACE_QUEUE => 0.5,
            _ => 0.7,
        };
        let card = shield(dialog::modal(app, id, *kind), Message::Noop);
        stack![scrim(BG.scale_alpha(dim)), container(card).center(Fill)].into()
    });
    let menu = app.menu.as_ref().map(|menu| menu_layer(app, menu));
    let toast = app.toast.as_ref().map(|(_, message)| {
        let message = container(txt(message, 14.0).color(BG)).padding([12, 16]);
        let toast = container(message.style(fill(TEXT, 8.0))).center_x(Fill);
        let above_player = padding::bottom(PLAYER_BAR + 16.0);
        toast.align_bottom(Fill).padding(above_player).into()
    });
    [modal, menu, toast].into_iter().flatten()
}

fn full_screen(app: &App) -> El<'_> {
    let song = app.current_song();
    let color = song.and_then(|s| app.covers.color(&s.cover));
    let source = song.map(|_| {
        let source = bold(&app.source, 14.0);
        column![txt("Playing from", 12.0), source].spacing(4)
    });
    let info = song.map(|s| {
        let width = app.view_size().0 - 428.0;
        let title = ell(&*s.title, width, 64.0, Black);
        let artists = artists_line(&s.artists, 24.0, width, TEXT);
        let lines = column![title, artists].spacing(8);
        let info = row![cover(app, &s.cover, 300.0, false), lines];
        info.spacing(32).align_y(iced::Bottom)
    });
    let body = column![source, Space::new().height(Fill), info];
    let body = column![body.padding(48).height(Fill), player::player_bar(app)];
    back(&[(0.0, color.unwrap_or(ELEVATED)), (1.0, BG)], None, body)
}

fn main_page(app: &App) -> El<'_> {
    let (page, sticky) = pages::route(app);
    let mut page = scroll(page).id(SCROLL).height(Fill);
    if !matches!(app.route.as_str(), "lyrics" | "settings") {
        let ((old_y, old_height), row_height) = (app.scroll(), app.row_h());
        let steps = [
            pages::grid_y(app) - 120.0,
            pages::hero_h(app) - 24.0,
            pages::banner_h(app) - 24.0,
            pages::list_y(app) - pages::HEAD - 64.0,
        ];
        let state = move |y: f32| ((y / row_height) as usize, steps.map(|step| y > step));
        page = page.on_scroll(move |v| {
            let (y, height) = (v.absolute_offset().y, v.bounds().height);
            app.at.set(y);
            match state(y) != state(old_y) || (height - old_height).abs() > 0.5 {
                true => Message::Scrolled(y, height, v.content_bounds().height),
                false => Message::Noop,
            }
        });
    }
    let page = container(stack![page].extend(sticky));
    page.width(Fill).height(Fill).clip(true).into()
}

fn panels(app: &App) -> Row<'_, Message> {
    let gap = || theme::block(GAP, Fill, BG, 0.0);
    let grip = |n| {
        let grip = mouse_area(gap()).interaction(Interaction::ResizingHorizontally);
        grip.on_press(Message::Drag(Some(n)))
    };
    let panels = row![gap(), library::lib_panel(app), grip(0), main_page(app)];
    let panel = match app.panel {
        PLAYING_PANEL => pages::now_playing(app),
        QUEUE_PANEL => pages::queue_panel(app),
        DEVICE_PANEL => pages::device_panel(app),
        ADD_PANEL => pages::add_panel(app),
        _ => {
            let show = icon_btn(icon::LEFT, 16.0, Message::Panel(PLAYING_PANEL));
            let show = tip(show, "Show Now Playing view", Left);
            let show = container(show).center_x(40).center_y(Fill);
            return panels.push(gap()).push(show);
        }
    };
    let panel = container(panel).width(app.right_w()).height(Fill);
    panels.push(grip(1)).push(panel).push(gap())
}

fn corners(app: &App) -> El<'_> {
    let corners = |width: f32| {
        let corner = |n: usize| image(CORNERS[n].clone()).width(8).height(8);
        let pair = |left, right| row![corner(left), Space::new().width(Fill), corner(right)];
        column![pair(0, 1), Space::new().height(Fill), pair(2, 3)].width(width)
    };
    let gap = || Space::new().width(GAP);
    let right = match app.panel {
        0 => container(corners(48.0)).width(40).clip(true),
        _ => container(corners(app.right_w())),
    };
    let (library, page) = (corners(app.lib_w()), corners(app.pane_w()));
    let panels = row![gap(), library, gap(), page, gap(), right].height(Fill);
    let top = Space::new().height(TOP_BAR);
    column![top, panels, Space::new().height(PLAYER_BAR)].into()
}

pub fn view(app: &App) -> El<'_> {
    if app.session.is_none() {
        return pages::login(app);
    }
    if app.full {
        return stack![full_screen(app)].extend(overlays(app)).into();
    }
    let black = |bar| container(bar).style(fill(BG, 0.0));
    let player = container(player::player_bar(app)).padding(padding::top(2));
    let window = column![
        black(top_bar(app)),
        panels(app).height(Fill),
        black(player.center_y(PLAYER_BAR).into())
    ];
    let window = stack![window, corners(app)].extend(overlays(app));
    let tag = app.hover.as_deref().unwrap_or_default();
    let window = iced::widget::sensor(window).key_ref(tag);
    match tag.split_once(':') {
        Some(("tile" | "lib", route))
            if route.contains(':') && route != app.route && !app.hidden =>
        {
            let warm = move |_| Message::Warm(route.into());
            let window = window.delay(Duration::from_millis(150));
            window.on_show(warm).into()
        }
        _ => window.into(),
    }
}
