use std::borrow::Cow;
use std::cell::Cell;
use std::sync::{Arc, LazyLock, atomic::Ordering::Relaxed};
use std::time::Duration;

use iced::font::Weight::{self, Black, Bold, Medium, Normal};
use iced::mouse::{Interaction, ScrollDelta};
use iced::widget::space::{horizontal, vertical};
use iced::widget::tooltip::Position::{self, Bottom, Left, Right, Top};
use iced::widget::{Column, Container, Image, MouseArea, Row, Scrollable, Space, Text};
use iced::widget::{container, hover, image, mouse_area, right_center, row, scrollable};
use iced::widget::{slider, stack, text, text_editor, text_input, tooltip};
use iced::{Background, Center, Color, ContentFit, Element, Fill, FillPortion, Padding, Size};
use iced::{border, border::Radius, color, padding};

use crate::api::{Artist, Info, Song};
use crate::app::{
    ARTIST, App, ArtistPage, DOWN, LARGE, Lib, Menu, MenuKind, Message, SONG, act, key_label,
    modal, panel, pressed_mods, set, task,
};
use crate::pages::{self, DOT};
use crate::theme::{self, ACCENT, BG, Btn, CHIP, CLEAR, ELEVATED, GREY, MENU, SUB, TEXT, press};
use crate::theme::{across, bold, down, either, ell, fill, icon, link_btn, square, sub, tint, txt};

pub mod dialog;
mod glide;
mod library;
mod player;
mod wrap;

pub use crate::theme::{El, Input};

pub use self::wrap::Mode;
use self::wrap::Wrap;

pub const SCROLL: &str = "main-scroll";
pub const SIDE: &str = "side-scroll";
pub const LAYER_SCROLL: &str = "layer-scroll";
pub const SONGS_BG: Color = color!(0x006450);
const PLAYER_BAR: f32 = 88.0;
const TOP_BAR: f32 = 64.0;
const OFF: Color = Color { a: 0.3, ..SUB };
const LAYER: &str = "layer";
const GAP: f32 = 8.0;
const HINT: &str = "What do you want to play?";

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
        let alpha = f32::from(x.abs().max(y.abs()) > 115.0) * 127.5 * blur(x) * blur(y - 4.0);
        [0, 0, 0, alpha.round() as u8]
    });
    image::Handle::from_rgba(352, 352, pixels.collect::<Vec<u8>>())
});

pub fn btn<'a>(content: impl Into<El<'a>>, message: impl Into<Option<Message>>) -> Btn<'a> {
    press(content, 0, theme::link(TEXT), message)
}

pub fn go(kind: &str, id: &str) -> Message {
    let open = Message::Nav(format!("{kind}:{id}"));
    either(id.is_empty(), Message::Noop, open)
}

pub fn open_menu(kind: MenuKind) -> Message {
    task(move |a| a.open_menu(kind.clone()))
}

pub fn hovered(app: &App, tag: &str) -> bool {
    app.hover.as_deref() == Some(tag)
}

pub fn icon_btn<'a>(glyph: char, size: f32, message: impl Into<Option<Message>>) -> Btn<'a> {
    let glyph = icon(glyph, size).center();
    square(glyph, size * 2.0, theme::link(SUB), message)
}

pub fn tool_btn<'a>(glyph: Text<'a>, message: impl Into<Option<Message>>) -> Btn<'a> {
    square(glyph.center(), 32.0, theme::link(SUB), message)
}

pub fn picker<'a>(app: &App, kind: MenuKind, label: &'a str, glyph: char) -> Btn<'a> {
    let color = either(app.menu_is(&kind), TEXT, SUB);
    let label = (!label.is_empty()).then(|| txt(label, 14.0).font(theme::figtree(Normal)));
    link_btn(across![8; label, icon(glyph, 16.0)], color, open_menu(kind))
}

pub fn wrap<'a>(content: impl Into<El<'a>>, mode: Mode<'a>) -> El<'a> {
    let content = content.into();
    Element::new(Wrap { content, mode })
}

pub fn focus_btn(button: Btn<'_>, message: impl Into<Option<Message>>, radius: f32) -> El<'_> {
    let message = message.into();
    let button = button.on_press_maybe(message.clone());
    wrap(button, Mode::Focus(message, radius, None))
}

pub fn layer_btn(button: Btn<'_>, message: impl Into<Option<Message>>, radius: f32) -> El<'_> {
    let message = message.into();
    let button = button.on_press_maybe(message.clone());
    wrap(button, Mode::Focus(message, radius, Some(LAYER.into())))
}

pub fn scroll<'a>(content: impl Into<El<'a>>) -> Scrollable<'a, Message> {
    scrollable(wrap(content, Mode::Pane)).style(theme::scroll)
}

pub fn stepped<'a>(
    content: impl Into<El<'a>>,
    id: &'static str,
    offset: &'a Cell<f32>,
    step: f32,
) -> Scrollable<'a, Message> {
    let line = move |y: f32| (y / step) as usize;
    let shown = line(offset.get());
    scroll(content).id(id).on_scroll(move |v| {
        offset.set(v.absolute_offset().y);
        either(line(offset.get()) == shown, Message::Noop, act(|_| {}))
    })
}

pub fn track_hover<'a>(area: MouseArea<'a, Message>, tag: String) -> MouseArea<'a, Message> {
    let tag: Arc<str> = tag.into();
    area.on_enter(Message::Hover(tag.clone(), true))
        .on_exit(Message::Hover(tag, false))
}

pub fn album_of(song: &Song) -> Message {
    let radio = Message::Nav("radio".into());
    either(song.url.is_empty(), go("album", &song.album_id), radio)
}

pub fn shade<'a>(glyph: Text<'a>, size: f32, radius: f32, message: Message) -> El<'a> {
    let glyph = container(glyph.color(TEXT)).center(size);
    btn(glyph.style(fill(BG.scale_alpha(0.5), radius)), message).into()
}

pub fn grow<'a>(content: impl Into<El<'a>>, shadow: f32) -> El<'a> {
    wrap(content, Mode::Grow(shadow))
}

pub fn pill<'a>(label: &'a str, message: Message) -> El<'a> {
    grow(theme::pill_btn(bold(label, 14.0), message), 0.0)
}

pub fn rise<'a>(shown: bool, build: impl Fn(f32) -> El<'a> + 'a) -> El<'a> {
    wrap(
        Space::new().width(Fill).height(Fill),
        Mode::Rise(Box::new(build), shown),
    )
}

pub fn back<'a>(stops: &[(f32, Color)], height: Option<f32>, content: impl Into<El<'a>>) -> El<'a> {
    assert!(stops.len() <= 3, "at most 3 band stops");
    let mut fixed = [(0.0, CLEAR); 3];
    fixed[..stops.len()].copy_from_slice(stops);
    wrap(content, Mode::Bands(fixed, stops.len() as u8, height))
}

pub fn bands<'a>(stops: &[(f32, Color)]) -> El<'a> {
    back(stops, None, Space::new().width(Fill).height(Fill))
}

fn corner_radius(size: f32) -> f32 {
    either(size < 100.0, 4.0, 6.0)
}

pub fn art<'a>(size: f32, glyph: Text<'a>, background: impl Into<Background> + 'a) -> El<'a> {
    let glyph = container(glyph.size(size * 0.38).center()).center(size);
    glyph.style(fill(background, corner_radius(size))).into()
}

pub fn cover(app: &App, id: &str, size: f32, round: bool) -> El<'static> {
    framed(app.image(id, app.bucket(size)), size, round)
}

pub fn large_cover(app: &App, id: &str, size: f32, round: bool) -> El<'static> {
    framed(app.image(id, LARGE), size, round)
}

fn framed(photo: Option<image::Handle>, size: f32, round: bool) -> El<'static> {
    let radius = either(round, size / 2.0, corner_radius(size));
    if let Some(handle) = photo {
        let image = image(handle).width(size).height(size).border_radius(radius);
        return image.content_fit(ContentFit::Cover).into();
    }
    let glyph = icon(either(round, icon::USER, icon::MUSIC), size * 0.38);
    let blank = container(glyph.color(SUB)).center(size);
    blank.style(fill(ELEVATED, radius)).into()
}

pub fn wide_photo(handle: image::Handle, height: f32, radius: impl Into<Radius>) -> Image {
    let photo = image(handle).width(Fill).height(height);
    photo.border_radius(radius).content_fit(ContentFit::Fill)
}

pub fn liked_art<'a>(size: f32) -> El<'a> {
    let colors = theme::gradient(2.4, color!(0x450af5), color!(0xc4efd9));
    art(size, theme::filled(fill::HEART, 0.0).color(TEXT), colors)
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
    across![12; art, down![2; ell(title, width, 16.0, Medium).color(color), line].width(Fill)]
}

pub fn artist_links<'a>(
    artists: impl IntoIterator<Item = (&'a str, &'a str)>,
    gap: &str,
    room: &mut f32,
    (size, weight, color): (f32, Weight, Color),
) -> Row<'a, Message> {
    let mut line = Row::new();
    for (n, (id, name)) in artists.into_iter().enumerate() {
        let gap = either(n == 0, "", gap);
        let left = theme::width(gap, size, weight);
        if *room < left + theme::least(name, size, weight) {
            break;
        }
        let name: Cow<str> = match n {
            0 => name.into(),
            _ => format!("{gap}{name}").into(),
        };
        let right = theme::width(&name, size, weight).min(*room);
        let name = ell(name, *room, size, weight);
        line = line.push(if id.is_empty() {
            name.color(color).into()
        } else {
            let link = link_btn(name, color, go("artist", id));
            theme::underline(link, left, right - left, size)
        });
        *room -= right;
    }
    line
}

pub fn artists_line<'a>(artists: &'a [Artist], size: f32, width: f32, color: Color) -> El<'a> {
    let artists = artists.iter().map(|a| (&*a.id, &*a.name));
    artist_links(artists, ", ", &mut { width }, (size, Normal, color)).into()
}

pub fn explicit_badge<'a>() -> El<'a> {
    let badge = container(bold("E", 10.0).color(BG)).center(16);
    badge.style(fill(SUB, 2.0)).into()
}

pub fn byline<'a>(song: &'a Song, width: f32, color: Color) -> El<'a> {
    let explicit = song.explicit.then(explicit_badge);
    let width = width - either(song.explicit, 20.0, 0.0);
    across![4; explicit, artists_line(&song.artists, 14.0, width, color)].into()
}

pub fn tag<'a>(label: Text<'a>, space: [u16; 2]) -> Container<'a, Message> {
    let label = container(label.color(SUB)).padding(space);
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
    let style = container::Style::default().border(border::rounded(4).color(theme::DIM).width(1));
    let keycap = |key: &str| {
        let key = container(txt(key.to_string(), size).color(color));
        let key = key.padding([0, 6]).center_y(size * 1.75);
        key.style(move |_| style).into()
    };
    let keys = combo.split('+').filter(|key| !key.is_empty());
    Row::with_children(keys.chain(combo.ends_with('+').then_some("+")).map(keycap)).spacing(4)
}

pub fn tip<'a>(content: impl Into<El<'a>>, label: &'a str, side: Position) -> El<'a> {
    let label = txt(label, 14.0).line_height(theme::line_height(20.0));
    let label = container(label).padding([4, 8]).style(fill(MENU, 4.0));
    let tip = tooltip(content, label, side).gap(8).padding(0);
    tip.delay(Duration::from_millis(200)).into()
}

fn big_search<'a>(find: &str, id: &'static str, field: usize) -> Input<'a> {
    let typed = move |text: String| task(move |a| a.type_search(text.clone(), field, false));
    let input = text_input(HINT, find).id(id).on_input(typed);
    let input = input.icon(theme::glass(24.0, 12.0)).size(16);
    let input = input.font(theme::figtree(Medium));
    input.line_height(theme::line_height(22.0))
}

fn search_bar(app: &App) -> El<'_> {
    const WIDTH: f32 = 474.0;
    let empty = app.search.text.is_empty();
    let is_open = app.route.starts_with("search");
    let idle = either(hovered(app, "search"), CHIP, ELEVATED);
    let style = theme::input([idle, CHIP], [BG, TEXT], [0.0, 2.0], 500.0);
    let width = (app.view_size().0 - 272.0).min(WIDTH);
    let field = big_search(&app.search.text, "search", 0).style(style);
    let field = field.on_submit(task(|a| a.search(a.search.text.clone())));
    let field = field.padding(Padding::new(13.0).left(12.0).right(100.0));
    let field = field.width(width);
    let open = Message::Nav("search".into());
    let click = either(empty && !is_open, open.clone(), Message::Noop);
    let clear = task(|a| a.search(String::new()));
    let clear_btn = (!empty).then(|| {
        tip(
            link_btn(icon(icon::X, 28.0), SUB, clear.clone()),
            "Clear",
            Bottom,
        )
    });
    let on = app.route == "search" && empty;
    let (glyph, color) = either(on, (icon::BROWSE_ON, TEXT), (icon::BROWSE, SUB));
    let browse = link_btn(icon(glyph, 24.0), color, if is_open { clear } else { open });
    let divider = theme::block(1, 25, theme::DIM, 0.0);
    let tools = across![12; clear_btn, divider, tip(browse, "Browse", Bottom)];
    let tools = right_center(tools.padding(padding::right(16)));
    let field = stack![mouse_area(field).on_release(click), tools].clip(true);
    let keys = app.binding("search");
    let shown = empty && width == WIDTH && !keys.is_empty();
    let keys = shown.then(|| keycaps(&key_label(keys), 14.0, SUB));
    let left = 62.0 + theme::width(HINT, 16.0, Medium);
    let keys = container(keys).padding(padding::left(left)).center_y(48);
    track_hover(mouse_area(hover(field, keys)), "search".into()).into()
}

fn top_bar(app: &App) -> El<'_> {
    let arrow = |glyph: char, step, label: &'static str, message: Message| {
        let on = app.history.step(step).is_some();
        let style = theme::link(either(on, SUB, OFF));
        let glyph = icon(glyph, 24.0).center();
        let arrow = square(glyph, 32.0, style, on.then_some(message));
        tip(arrow, label, Bottom)
    };
    let back = arrow(icon::LEFT, -1, "Go back", Message::Back);
    let arrows = row![back, arrow(icon::RIGHT, 1, "Go forward", Message::Forward)];
    let on = app.route == "home";
    let home = icon(either(on, icon::HOME_ON, icon::HOME), 24.0).center();
    let home = home.color_maybe(on.then_some(TEXT));
    let style = || theme::btn([ELEVATED, CHIP, CHIP], [SUB, TEXT, TEXT], 500.0);
    let home = square(home, 48.0, style(), Message::Nav("home".into()));
    let user = pages::user(app);
    let avatar = pages::avatar(user, 32.0);
    let avatar = press(avatar, 8, style(), open_menu(MenuKind::User));
    let settings = icon_btn(icon::SETTINGS, 18.0, Message::Nav("settings".into()));
    let account = across![8; tip(settings, "Settings", Bottom), tip(avatar, user, Bottom)];
    let bar = across![8;
        arrows.spacing(8).width(Fill), tip(home, "Home", Bottom), search_bar(app),
        container(account).align_right(Fill)
    ];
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
    let room = max_y - GAP;
    let fit = |(panel, size): (El<'a>, Size)| match size.height > room {
        true => (
            scroll(panel).id(LAYER_SCROLL).height(room).into(),
            Size::new(size.width, room),
        ),
        false => (panel, size),
    };
    let (panel, Size { width, height }) = fit(pages::menu(app, menu, 0, room));
    let x = either(menu.x + width > max_x, menu.x + menu.dx - width, menu.x);
    let above = menu.y - 2.0 * menu.dy - height;
    let y = either(menu.y + height > max_y, above, menu.y);
    let x = x.min(max_x - width).max(GAP);
    let y = y.min(max_y - height).max(GAP);
    let submenu = (menu.sub > 0).then(|| {
        let (sub, size) = fit(pages::menu(app, menu, menu.sub, room));
        let fits = x + width + size.width + 4.0 <= view_width;
        let left = x + either(fits, width - 4.0, 4.0 - size.width);
        let top = (y + menu.sub_y).min(max_y - size.height).max(GAP);
        container(shield(sub, Message::Noop)).padding(padding::top(top).left(left.max(GAP)))
    });
    let panel = container(shield(panel, Message::Noop)).padding(padding::top(y).left(x));
    stack![scrim(CLEAR), panel, submenu].into()
}

fn overlays(app: &App) -> impl Iterator<Item = El<'_>> {
    let modal = app.modal.as_ref().map(|(id, kind)| {
        let asks = matches!(*kind, modal::DELETE | modal::REPLACE_QUEUE);
        let dim = either(asks, 0.5, 0.7);
        let card = shield(dialog::modal(app, id, *kind), Message::Noop);
        let card = container(card).center(Fill).padding(16);
        stack![scrim(BG.scale_alpha(dim)), card].into()
    });
    let menu = app.menu.as_ref().map(|menu| menu_layer(app, menu));
    let toast = app.toast.as_ref().map(|(_, message)| {
        let message = container(txt(message, 14.0).color(BG)).padding([12, 16]);
        let toast = container(message.style(fill(TEXT, 8.0))).center_x(Fill);
        let above_player = Padding::new(16.0).top(0).bottom(PLAYER_BAR + 16.0);
        toast.align_bottom(Fill).padding(above_player).into()
    });
    [modal, menu, toast].into_iter().flatten()
}

fn full_screen(app: &App) -> El<'_> {
    let song = app.current_song();
    let color = song.and_then(|s| app.covers.color(&s.cover));
    let (view_width, view_height) = app.view_size();
    let source = song.map(|s| {
        let name = either(app.source.name.is_empty(), &*s.album, &*app.source.name);
        down![4; txt("Playing from", 12.0), ell(name, view_width - 2.0 * 48.0, 14.0, Bold)]
    });
    let info = song.map(|s| {
        let source_h = 4.0 + theme::LINE * (12.0 + 14.0);
        let side = (view_height - 2.0 * 48.0 - source_h - player::BAR).min(300.0);
        let width = view_width - 2.0 * 48.0 - 32.0 - side;
        let artists = artists_line(&s.artists, 24.0, width, TEXT);
        let lines = down![8; ell(&*s.title, width, 64.0, Black), artists];
        let cover = large_cover(app, &s.cover, side, false);
        row![cover, lines].spacing(32).align_y(iced::Bottom)
    });
    let body = down![0; source, vertical(), info].padding(48);
    let body = down![0; body.height(Fill), player::player_bar(app)];
    back(&[(0.0, color.unwrap_or(ELEVATED)), (1.0, BG)], None, body)
}

fn main_page(app: &App) -> El<'_> {
    let (page, sticky) = pages::route(app);
    let (old_y, old_height) = app.scroll();
    let discography = app.route.starts_with("discography:");
    let every = either(discography, app.row_h(), pages::SCROLL_STEP);
    let steps = pages::sticky_steps(app);
    let state = move |y: f32| ((y / every) as usize, steps.map(|step| y > step));
    let fixed = matches!(app.route.as_str(), "lyrics" | "settings");
    let page = scroll(page).id(SCROLL).height(Fill).on_scroll(move |v| {
        let (y, height) = (v.absolute_offset().y, v.bounds().height);
        app.at.set(y);
        let moved = state(y) != state(old_y) || (height - old_height).abs() > 0.5;
        let scrolled = task(move |a| a.scrolled(y, height));
        either(moved && !fixed, scrolled, Message::Noop)
    });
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
    let panel = match app.side() {
        panel::PLAYING => pages::now_playing(app),
        panel::QUEUE => pages::queue_panel(app),
        panel::DEVICES => pages::device_panel(app),
        panel::ADD => pages::add_panel(app),
        _ => {
            let show = icon_btn(icon::LEFT, 16.0, Message::Panel(panel::PLAYING));
            let show = app
                .side_room()
                .then(|| tip(show, "Show Now Playing view", Left));
            return panels
                .push(gap())
                .push(container(show).center_x(40).center_y(Fill));
        }
    };
    let panel = container(panel).width(app.right_w()).height(Fill);
    panels.push(grip(1)).push(panel).push(gap())
}

fn corners(app: &App) -> El<'_> {
    let corners = |width: f32| {
        let corner = |n: usize| image(CORNERS[n].clone()).width(8).height(8);
        let pair = |left, right| row![corner(left), horizontal(), corner(right)];
        down![0; pair(0, 1), vertical(), pair(2, 3)].width(width)
    };
    let gap = || Space::new().width(GAP);
    let right = match app.side() {
        0 => container(corners(48.0)).width(40).clip(true),
        _ => container(corners(app.right_w())),
    };
    let (library, page) = (corners(app.library_width()), corners(app.pane_w()));
    let panels = row![gap(), library, gap(), page, gap(), right].height(Fill);
    down![0; Space::new().height(TOP_BAR), panels, Space::new().height(PLAYER_BAR)].into()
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
    let window = down![0;
        black(top_bar(app)), panels(app).height(Fill),
        black(player.center_y(PLAYER_BAR).into())
    ];
    let window = stack![window, corners(app)].extend(overlays(app));
    let tag = app.hover.as_deref().unwrap_or_default();
    let window = iced::widget::sensor(window).key_ref(tag);
    let target = tag.strip_prefix("tile:").or(tag.strip_prefix("lib:"));
    let Some(route) = target.filter(|r| r.contains(':') && *r != app.route && !app.hidden) else {
        return window.into();
    };
    let window = window.delay(Duration::from_millis(150));
    window.on_show(move |_| Message::Warm(route.into())).into()
}
