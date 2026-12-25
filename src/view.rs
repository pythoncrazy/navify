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
use iced::{Background, Center, Color, ContentFit, Element, Fill, FillPortion, Length, Padding};
use iced::{Shrink, Size, border, border::Radius, color, padding};

use crate::api::{Artist, Info, Song};
use crate::app::{
    ARTIST, App, ArtistPage, DOWN, LARGE, Lib, Menu, MenuKind, Message, SONG, act, key_label,
    modal, panel, pressed_mods, set, task, with,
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

fn glow_image(round: bool) -> image::Handle {
    let erf = |x: f32| {
        let (square, a) = (x * x, 0.147);
        let power = -square * (1.2732 + a * square) / (1.0 + a * square);
        x.signum() * (1.0 - power.exp()).sqrt()
    };
    let blur = |d: f32| (erf((116.0 - d) / 42.43) + erf((116.0 + d) / 42.43)) / 2.0;
    let pixels = (0..352 * 352).flat_map(|i: u32| {
        let [x, y] = [i % 352, i / 352].map(|v| v as f32 - 175.5);
        let out = either(round, x.hypot(y), x.abs().max(y.abs())) > 115.0;
        let fall = either(round, blur(x.hypot(y - 4.0)), blur(x) * blur(y - 4.0));
        [0, 0, 0, (f32::from(out) * 127.5 * fall).round() as u8]
    });
    image::Handle::from_rgba(352, 352, pixels.collect::<Vec<u8>>())
}

static GLOW: LazyLock<image::Handle> = LazyLock::new(|| glow_image(false));
static GLOW_ROUND: LazyLock<image::Handle> = LazyLock::new(|| glow_image(true));

pub fn btn<'a>(content: impl Into<El<'a>>, message: impl Into<Option<Message>>) -> Btn<'a> {
    press(content, 0, theme::link(TEXT), message)
}

pub fn go(kind: &str, id: &str) -> Message {
    let open = Message::Nav(format!("{kind}:{id}"));
    either(id.is_empty(), Message::Noop, open)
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
    let open = with(App::open_menu, kind);
    link_btn(across![8; label, icon(glyph, 16.0)], color, open)
}

pub fn wrap<'a>(content: impl Into<El<'a>>, mode: Mode<'a>) -> El<'a> {
    Element::new(Wrap(content.into(), mode))
}

pub fn focus_btn(b: Btn<'_>, msg: impl Into<Option<Message>>, r: f32, layer: bool) -> El<'_> {
    let msg = msg.into();
    let focus = layer.then(|| LAYER.into());
    wrap(b.on_press_maybe(msg.clone()), Mode::Focus(msg, r, focus))
}

pub fn scroll<'a>(content: impl Into<El<'a>>) -> Scrollable<'a, Message> {
    use scrollable::{Direction, Scrollbar, Status::*};
    let bar = Scrollbar::new().width(8).scroller_width(8);
    scrollable(wrap(content, Mode::Pane))
        .direction(Direction::Vertical(bar))
        .style(|theme, status| {
            let alpha = match status {
                Active { .. } => 0.0,
                Hovered { .. } => 0.3,
                Dragged { .. } => 0.5,
            };
            let mut s = scrollable::default(theme, status);
            let (r, none) = (&mut s.vertical_rail, iced::Border::default());
            (r.background, r.border, r.scroller.border) = (None, none, none);
            r.scroller.background = tint(alpha).into();
            s
        })
}

pub fn stepped<'a>(
    c: impl Into<El<'a>>,
    id: &'static str,
    at: &'a Cell<f32>,
    step: f32,
) -> Scrollable<'a, Message> {
    let line = move |y: f32| (y / step) as usize;
    let shown = line(at.get());
    scroll(c).id(id).on_scroll(move |v| {
        at.set(v.absolute_offset().y);
        either(line(at.get()) == shown, Message::Noop, act(|_| {}))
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

pub fn cover_play<'a>(art: El<'a>, sz: f32, r: bool, over: Option<(bool, Message)>) -> El<'a> {
    let over = over.map(|(on, play)| {
        let glyph = either(on, icon::PAUSE, icon::PLAY);
        let glyph = icon(glyph, either(sz > 48.0, 24.0, 20.0));
        let bg = fill(BG.scale_alpha(0.5), either(r, sz / 2.0, 4.0));
        btn(container(glyph.color(TEXT)).center(sz).style(bg), play)
    });
    stack![art, over].into()
}

pub fn grow<'a>(content: impl Into<El<'a>>, shadow: f32) -> El<'a> {
    wrap(content, Mode::Grow(shadow))
}

pub fn pill<'a>(label: &'a str, message: Message) -> El<'a> {
    grow(theme::pill_btn(bold(label, 14.0), message), 0.0)
}

pub fn rise<'a>(shown: bool, build: impl Fn(f32) -> El<'a> + 'a) -> El<'a> {
    let blank = Space::new().width(Fill).height(Fill);
    wrap(blank, Mode::Rise(Box::new(build), shown))
}

pub fn back<'a>(stops: &[(f32, Color)], height: Option<f32>, content: impl Into<El<'a>>) -> El<'a> {
    assert!(stops.len() <= 3, "at most 3 band stops");
    let mut fixed = [(0.0, CLEAR); 3];
    fixed[..stops.len()].copy_from_slice(stops);
    wrap(content, Mode::Bands(fixed, stops.len() as u8, height))
}

pub fn art_r<'a>(
    size: f32,
    glyph: Text<'a>,
    bg: impl Into<Background> + 'a,
    radius: impl Into<border::Radius>,
) -> El<'a> {
    let glyph = glyph.size(size * either(size <= 24.0, 0.5, 0.38)).center();
    let style = fill(bg, radius.into());
    container(glyph).center(size).style(style).into()
}

pub fn art<'a>(size: f32, glyph: Text<'a>, background: impl Into<Background> + 'a) -> El<'a> {
    let radius = either(size <= 24.0, 2.0, either(size < 100.0, 4.0, 6.0));
    art_r(size, glyph, background, radius)
}

pub fn cover(app: &App, id: &str, size: f32, round: bool) -> El<'static> {
    cover_at(app, id, app.bucket(size), size, round)
}

pub fn cover_r(
    app: &App,
    id: &str,
    bucket: u32,
    size: f32,
    radius: impl Into<border::Radius>,
) -> El<'static> {
    let radius = radius.into();
    if let Some(handle) = app.image(id, bucket) {
        let img = image(handle).width(size).height(size).border_radius(radius);
        return img.content_fit(ContentFit::Cover).into();
    }
    let round = <[f32; 4]>::from(radius) == [size / 2.0; 4];
    let glyph = icon(either(round, icon::USER, icon::MUSIC), size * 0.38);
    let blank = container(glyph.color(SUB)).center(size);
    blank.style(fill(ELEVATED, radius)).into()
}

pub fn cover_at(app: &App, id: &str, bucket: u32, size: f32, round: bool) -> El<'static> {
    let radius = either(round, size / 2.0, either(size < 100.0, 4.0, 6.0));
    cover_r(app, id, bucket, size, radius)
}

pub fn wide_photo(handle: image::Handle, height: f32, radius: impl Into<Radius>) -> Image {
    let photo = image(handle).width(Fill).height(height);
    photo.border_radius(radius).content_fit(ContentFit::Fill)
}

pub fn liked_art_r<'a>(size: f32, radius: impl Into<border::Radius>) -> El<'a> {
    let colors = theme::gradient(2.4, color!(0x450af5), color!(0xc4efd9));
    art_r(
        size,
        theme::filled(fill::HEART, 0.0).color(TEXT),
        colors,
        radius,
    )
}

pub fn liked_art<'a>(size: f32) -> El<'a> {
    let radius = either(size <= 24.0, 2.0, either(size < 100.0, 4.0, 6.0));
    liked_art_r(size, radius)
}

pub fn media<'a>(
    art: El<'a>,
    title: &'a str,
    line: impl Into<Cow<'a, str>>,
    w: f32,
    c: Color,
) -> Row<'a, Message> {
    let line = line.into();
    let title = ell(title, w, 16.0, Medium).color(c);
    if line.is_empty() {
        return across![12; art, title.width(Fill)];
    }
    let line = ell(line, w, 14.0, Normal).color(SUB);
    across![12; art, down![2; title, line].width(Fill)]
}

pub fn artist_links<'a>(
    artists: impl IntoIterator<Item = (&'a str, &'a str)>,
    gap: &str,
    room: &mut f32,
    (size, weight, color): (f32, Weight, Color),
) -> Row<'a, Message> {
    let w = |s: &str| theme::width(s, size, weight);
    let (mut line, mut gap_w) = (Row::new(), None);
    for (n, (id, raw)) in artists.into_iter().enumerate() {
        let left = match n {
            0 => 0.0,
            _ => *gap_w.get_or_insert_with(|| w(gap)),
        };
        if *room <= left {
            break;
        }
        let name: Cow<str> = match n {
            0 => raw.into(),
            _ => format!("{gap}{raw}").into(),
        };
        let (label, right) = theme::ell_fit(name, *room, size, weight);
        if right >= *room {
            let letter = raw.chars().next().map_or(0, char::len_utf8);
            if *room < left + w(raw).min(w(&raw[..letter]) + w("\u{2026}")) {
                break;
            }
        }
        line = line.push(if id.is_empty() {
            label.color(color).into()
        } else {
            let link = link_btn(label, color, go("artist", id));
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
    badge.style(fill(tint(0.6), 2.0)).into()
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

fn glass(size: f32) -> text_input::Icon<iced::Font> {
    text_input::Icon {
        font: theme::LUCIDE,
        code_point: icon::SEARCH,
        size: Some(size.into()),
        spacing: size / 2.0,
        side: text_input::Side::Left,
    }
}

pub fn find_field<'a>(hint: &str, find: &str, color: Color, radius: f32) -> Input<'a> {
    let style = theme::input([color; 2], [color; 2], [0.0; 2], radius);
    let field = text_input(hint, find).on_submit(Message::Noop);
    field.icon(glass(16.0)).size(14).style(style)
}

pub fn find_box<'a>(
    app: &'a App,
    hint: &'a str,
    id: &'static str,
    width: f32,
    closed: impl FnOnce(Message) -> El<'a>,
) -> El<'a> {
    let lib = id == "libfind";
    let set = move |t: Option<String>, go: bool| {
        task(move |a| {
            if !lib {
                a.recording = None;
            }
            *either(lib, &mut a.search.library, &mut a.search.page) = t.clone();
            match (go, lib && t.is_some()) {
                (true, _) => iced::widget::operation::focus(id),
                (_, true) => a.lib_top(),
                _ => iced::Task::none(),
            }
        })
    };
    let Some(find) = either(lib, &app.search.library, &app.search.page) else {
        return closed(set(Some(String::new()), true));
    };
    let bg = [either(lib, CHIP, ELEVATED); 2];
    let pad = Padding::new(either(lib, 7.0, 8.0)).left(either(lib, 32.0, 12.0));
    let (pad, input) = (pad.right(28), move |t| set(Some(t), false));
    let style = theme::input(bg, bg, [0.0; 2], 4.0);
    let f = text_input(hint, find).id(id).on_submit(Message::Noop);
    let f = f.on_input(input).size(14).style(style).padding(pad);
    let close = right_center(icon_btn(icon::X, 14.0, set(None, false)));
    if !lib {
        let f = f.icon(glass(16.0)).width(width);
        return stack![f, close].width(width).into();
    }
    let f = f.width(Fill).line_height(theme::line_height(18.0));
    let search = tool_btn(icon(icon::SEARCH, 17.5), set(None, false));
    container(stack![f, search, close]).max_width(width).into()
}

fn big_search<'a>(find: &str, id: &'static str, field: usize) -> Input<'a> {
    let typed = move |text: String| task(move |a| a.type_search(text.clone(), field, false));
    let input = text_input(HINT, find).id(id).on_input(typed).size(16);
    let input = input.icon(glass(24.0)).font(theme::figtree(Medium));
    input.line_height(theme::line_height(22.0))
}

fn top_bar(app: &App) -> El<'_> {
    const WIDTH: f32 = 474.0;
    let (empty, is_open) = (app.search.text.is_empty(), app.route.starts_with("search"));
    let hot = color!(0x242424);
    let idle = either(hovered(app, "search"), hot, ELEVATED);
    let style = theme::input([idle, hot], [BG, TEXT], [0.0, 2.0], 500.0);
    let width = (app.view_size().0 - 272.0).min(WIDTH).floor().max(0.0);
    let pad = Padding::new(13.0).left(12.0).right(100.0);
    let field = big_search(&app.search.text, "search", 0).style(style);
    let field = field.on_submit(task(|a| a.search(a.search.text.clone())));
    let field = field.padding(pad).width(width);
    let open = Message::Nav("search".into());
    let clear = task(|a| a.search(String::new()));
    let click = either(empty && !is_open, open.clone(), Message::Noop);
    let clear_btn = (!empty).then(|| {
        let x = container(icon(icon::X, 26.0).center()).width(20);
        tip(link_btn(x, SUB, clear.clone()), "Clear", Bottom)
    });
    let on = app.route == "search" && empty;
    let (glyph, color) = either(on, (icon::BROWSE_ON, TEXT), (icon::BROWSE, SUB));
    let browse = link_btn(icon(glyph, 24.0), color, either(is_open, clear, open));
    let line = theme::block(1, 25, theme::DIM, 0.0);
    let tools = across![12; clear_btn, line, tip(browse, "Browse", Bottom)];
    let tools = right_center(tools.padding(padding::right(16)));
    let field = stack![mouse_area(field).on_release(click), tools].clip(true);
    let keys = app.binding("search");
    let shown = empty && width == WIDTH && !keys.is_empty();
    let keys = shown.then(|| keycaps(&key_label(keys), 14.0, SUB));
    let left = 62.0 + theme::width(HINT, 16.0, Medium);
    let keys = container(keys).padding(padding::left(left)).center_y(48);
    let search = track_hover(mouse_area(hover(field, keys)), "search".into());
    let arrow = |g: char, step, label: &'static str, m: Message| {
        let on = app.history.step(step).is_some();
        let style = theme::link(either(on, SUB, OFF));
        let b = square(icon(g, 24.0).center(), 32.0, style, on.then_some(m));
        tip(b, label, Bottom)
    };
    let back = arrow(icon::LEFT, -1, "Go back", Message::Back);
    let fwd = arrow(icon::RIGHT, 1, "Go forward", Message::Forward);
    let on = app.route == "home";
    let home = icon(either(on, icon::HOME_ON, icon::HOME), 24.0).center();
    let style = || theme::btn([ELEVATED, CHIP, CHIP], [SUB, TEXT, TEXT], 500.0);
    let home = home.color_maybe(on.then_some(TEXT));
    let home = square(home, 48.0, style(), Message::Nav("home".into()));
    let user = pages::user(app);
    let open = with(App::open_menu, MenuKind::User);
    let avatar = press(pages::avatar(user, 32.0), 8, style(), open);
    let settings = icon_btn(icon::SETTINGS, 18.0, Message::Nav("settings".into()));
    let account = across![8; tip(settings, "Settings", Bottom), tip(avatar, user, Bottom)];
    let left_w = ((app.view_size().0 - 88.0 - width) / 2.0).max(66.0).floor();
    let bar = across![8;
        row![back, fwd].spacing(2).width(left_w), tip(home, "Home", Bottom), search,
        container(account).align_right(Fill)
    ];
    bar.padding([0, 8]).height(TOP_BAR).into()
}

fn shield<'a>(content: impl Into<El<'a>>, message: Message) -> El<'a> {
    let area = mouse_area(content).on_press(message.clone());
    let area = area.on_right_press(message);
    area.interaction(Interaction::Idle).into()
}

fn menu_layer<'a>(app: &'a App, menu: &'a Menu) -> El<'a> {
    let (vw, vh) = app.view_size();
    let (max_x, max_y, room) = (vw - GAP, vh - GAP, vh - 2.0 * GAP);
    let fit = |(panel, size): (El<'a>, Size)| match size.height > room {
        true => {
            let panel = scroll(panel).id(LAYER_SCROLL).height(room).into();
            (panel, Size::new(size.width, room))
        }
        false => (panel, size),
    };
    let (panel, Size { width, height }) = fit(pages::menu(app, menu, 0, room));
    let x = either(menu.x + width > max_x, menu.x + menu.dx - width, menu.x);
    let above = menu.y - 2.0 * menu.dy - height;
    let y = either(menu.y + height > max_y, above, menu.y);
    let x = x.min(max_x - width).max(GAP);
    let y = y.min(max_y - height).max(GAP);
    let place = |el, x, y| container(shield(el, Message::Noop)).padding(padding::top(y).left(x));
    let submenu = (menu.sub > 0).then(|| {
        let (sub, size) = fit(pages::menu(app, menu, menu.sub, room));
        let fits = x + width + size.width + 4.0 <= vw;
        let left = (x + either(fits, width - 4.0, 4.0 - size.width)).max(GAP);
        let top = (y + menu.sub_y).min(max_y - size.height).max(GAP);
        place(sub, left, top)
    });
    let back = shield(theme::block(Fill, Fill, CLEAR, 0.0), Message::MenuClose);
    stack![back, place(panel, x, y), submenu].into()
}

fn overlays(app: &App) -> impl Iterator<Item = El<'_>> {
    let modal = app.modal.as_ref().map(|(id, kind)| {
        let asks = matches!(*kind, modal::DELETE | modal::REPLACE_QUEUE);
        let bg = theme::block(Fill, Fill, BG.scale_alpha(either(asks, 0.5, 0.7)), 0.0);
        let card = container(shield(dialog::modal(app, id, *kind), Message::Noop)).center(Fill);
        stack![shield(bg, Message::MenuClose), card.padding(16)].into()
    });
    let menu = app.menu.as_ref().map(|menu| menu_layer(app, menu));
    let toast = app.toast.as_ref().map(|(_, message)| {
        let msg = container(txt(message, 14.0).color(BG)).padding([12, 16]);
        let toast = container(msg.style(fill(TEXT, 8.0))).center_x(Fill);
        let pad = Padding::new(16.0).top(0).bottom(PLAYER_BAR + 16.0);
        toast.align_bottom(Fill).padding(pad).into()
    });
    [modal, menu, toast].into_iter().flatten()
}

fn panels(app: &App) -> Row<'_, Message> {
    let gap = || theme::block(GAP, Fill, BG, 0.0);
    let grip = |n| {
        let grip = mouse_area(gap()).interaction(Interaction::ResizingHorizontally);
        grip.on_press(act(move |a| a.drag = DOWN.load(Relaxed).then_some(n)))
    };
    let (page, sticky) = pages::route(app);
    let (old_y, old_height) = app.scroll();
    let disc = app.route.starts_with("discography:");
    let every = either(disc, app.row_h(), pages::SCROLL_STEP);
    let steps = pages::sticky_steps(app);
    let state = move |y: f32| ((y / every) as usize, steps.map(|step| y > step));
    let fixed = matches!(app.route.as_str(), "lyrics" | "settings");
    let page = scroll(page).id(SCROLL).height(Fill).on_scroll(move |v| {
        let (y, h) = (v.absolute_offset().y, v.bounds().height);
        app.at.set(y);
        let moved = state(y) != state(old_y) || (h - old_height).abs() > 0.5;
        let go = task(move |a| a.scrolled(y, h));
        either(moved && !fixed, go, Message::Noop)
    });
    let main = container(stack![page].extend(sticky));
    let main = main.width(Fill).height(Fill);
    let panels = row![gap(), library::lib_panel(app), grip(0), main.clip(true)];
    let panel = match app.side() {
        panel::PLAYING => pages::now_playing(app),
        panel::QUEUE => pages::queue_panel(app),
        panel::DEVICES => pages::device_panel(app),
        panel::ADD => pages::add_panel(app),
        _ => {
            let show = tool_btn(icon(icon::LEFT, 20.0), Message::Panel(panel::PLAYING));
            let show = tip(show, "Show Now Playing view", Left);
            let rail = container(app.side_room().then_some(show));
            return panels.push(gap()).push(rail.center_x(40).center_y(Fill));
        }
    };
    let panel = container(panel).width(app.right_w()).height(Fill);
    panels.push(grip(1)).push(panel).push(gap())
}

pub fn view(app: &App) -> El<'_> {
    if app.session.is_none() {
        return pages::login(app);
    }
    if app.full {
        let song = app.current_song();
        let color = song.and_then(|s| app.covers.color(&s.cover));
        let (vw, vh) = app.view_size();
        let source = song.map(|s| {
            let name = either(app.source.name.is_empty(), &*s.album, &*app.source.name);
            down![4; txt("Playing from", 12.0), ell(name, vw - 96.0, 14.0, Bold)]
        });
        let info = song.map(|s| {
            let side = (vh - 100.0 - theme::LINE * 26.0 - player::BAR).min(300.0);
            let width = vw - 128.0 - side;
            let artists = artists_line(&s.artists, 24.0, width, TEXT);
            let lines = down![8; ell(&*s.title, width, 64.0, Black), artists];
            let cover = wrap(cover_r(app, &s.cover, LARGE, side, 8.0), Mode::Glow);
            row![cover, lines].spacing(32).align_y(iced::Bottom)
        });
        let body = down![0; source, vertical(), info].padding(48).height(Fill);
        let body = down![0; body, player::player_bar(app)];
        let full = back(&[(0.0, color.unwrap_or(ELEVATED)), (1.0, BG)], None, body);
        return stack![full].extend(overlays(app)).into();
    }
    let black = |bar| container(bar).style(fill(BG, 0.0));
    let player = container(player::player_bar(app))
        .center_y(PLAYER_BAR)
        .into();
    let window = down![0; black(top_bar(app)), panels(app).height(Fill), black(player)];
    let corners = |width: f32| {
        let c = |n: usize| image(CORNERS[n].clone()).width(8).height(8);
        let pair = |l, r| row![c(l), horizontal(), c(r)];
        down![0; pair(0, 1), vertical(), pair(2, 3)].width(width)
    };
    let gap = || Space::new().width(GAP);
    let right = match app.side() {
        0 => container(corners(48.0)).width(40).clip(true),
        _ => container(corners(app.right_w())),
    };
    let (lib_c, page_c) = (corners(app.library_width()), corners(app.pane_w()));
    let frame = row![gap(), lib_c, gap(), page_c, gap(), right].height(Fill);
    let mask = down![0; Space::new().height(TOP_BAR), frame, Space::new().height(PLAYER_BAR)];
    let window = stack![window, mask].extend(overlays(app));
    let tag = app.hover.as_deref().unwrap_or_default();
    let window = iced::widget::sensor(window).key_ref(tag);
    let target = tag.strip_prefix("tile:").or(tag.strip_prefix("lib:"));
    let Some(route) =
        target.filter(|r| !r.is_empty() && *r != "liked" && *r != app.route && !app.hidden)
    else {
        return window.into();
    };
    let window = window.delay(Duration::from_millis(150));
    let warm = move |_| with(App::warm_page, route.into());
    window.on_show(warm).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Server, Session};
    use iced::advanced::renderer::{Headless, Style};
    use iced::{Point, Theme, mouse::Cursor};
    use iced_test::runtime::user_interface::{Cache, UserInterface};

    fn sim<'a>(size: (f32, f32), content: impl Into<El<'a>>) -> iced_test::Simulator<'a, Message> {
        let settings = iced::Settings {
            fonts: theme::FONTS.map(Into::into).into(),
            default_font: theme::figtree(Normal),
            ..Default::default()
        };
        iced_test::Simulator::with_size(settings, size, content)
    }

    fn render<'a>(size: (u32, u32), cursor: Cursor, content: impl Into<El<'a>>) -> Vec<u8> {
        let _ = sim((size.0 as f32, size.1 as f32), Space::new());
        let mut r = iced::futures::executor::block_on(iced::Renderer::new(
            theme::figtree(Normal),
            16.into(),
            Some("tiny-skia"),
        ))
        .expect("tiny-skia");
        let logical = Size::new(size.0 as f32, size.1 as f32);
        let mut ui = UserInterface::build(content, logical, Cache::default(), &mut r);
        ui.draw(&mut r, &Theme::Dark, &Style::default(), cursor);
        r.screenshot(Size::new(size.0, size.1), 1.0, BG)
    }

    fn logged_in(w: f32, h: f32) -> App {
        let mut app = App::default();
        let server = Server {
            id: "x".into(),
            url: "http://127.0.0.1:9".into(),
            ..Default::default()
        };
        app.session = Some(Session::new(server));
        app.cfg.settings.window = (w, h);
        app
    }

    #[test]
    fn top_bar_snaps_divider_on_odd_and_even_widths() {
        for (w, h) in [(2209.0, 1093.0), (2208.0, 1092.0), (800.0, 600.0)] {
            let app = logged_in(w, h);
            let mut ui = sim((w, TOP_BAR), container(top_bar(&app)).style(fill(BG, 0.0)));
            let back = ui.find(icon::LEFT.to_string()).expect("back").bounds();
            let fwd = ui.find(icon::RIGHT.to_string()).expect("fwd").bounds();
            assert_eq!((fwd.center_x() - back.center_x()).round(), 34.0);
            let home = ui.find(icon::HOME.to_string()).expect("home").bounds();
            assert_eq!(home.x.fract(), 0.0, "{w} {home:?}");
            let rgba = render(
                (w as u32, TOP_BAR as u32),
                Cursor::Unavailable,
                container(top_bar(&app)).style(fill(BG, 0.0)),
            );
            let row = (21 * w as usize) * 4;
            let px = |x: usize| &rgba[row + x * 4..row + x * 4 + 3];
            let hits: Vec<_> = (0..w as usize)
                .filter(|&x| px(x) == [0x7c, 0x7c, 0x7c])
                .collect();
            assert_eq!(hits.len(), 1, "{w} divider hits: {hits:?}");
            assert_eq!(px(hits[0] - 1), &[0x1f, 0x1f, 0x1f], "{w} left");
            assert_eq!(px(hits[0] + 1), &[0x1f, 0x1f, 0x1f], "{w} right");
        }
    }

    #[test]
    fn chip_height_and_player_scrub_stay_in_bounds() {
        let chip_rgba = render(
            (80, 40),
            Cursor::Unavailable,
            theme::chip_btn("All", false, Message::Noop),
        );
        let chip_h = (0..40)
            .filter(|&y| chip_rgba[(y * 80 + 20) * 4..][..3] != [0, 0, 0])
            .count();
        assert_eq!(chip_h, 32);
        let mut app = logged_in(1400.0, 900.0);
        let song = Song {
            id: "s".into(),
            title: "Track".into(),
            duration: 180.0,
            ..Default::default()
        };
        app.queue = vec![song].into();
        let make = || {
            let bar = container(player::player_bar(&app)).center_y(PLAYER_BAR);
            container(bar).style(fill(BG, 0.0))
        };
        let mut ui = sim((1400.0, PLAYER_BAR), make());
        let play = ui.find(icon::PLAY.to_string()).expect("play").bounds();
        assert_eq!((play.y, play.height), (16.0, 32.0));
        let rgba = render(
            (1400, PLAYER_BAR as u32),
            Cursor::Available(Point::new(700.0, 64.0)),
            make(),
        );
        let rows: Vec<_> = (0..88)
            .filter(|&y| rgba[(y * 1400 + 700) * 4..][..3] == [0x2a, 0x2a, 0x2a])
            .collect();
        assert!(!rows.is_empty(), "scrub tooltip missing");
        assert!(rows[0] >= 68, "overlaps play/rail: {rows:?}");
        assert!(*rows.last().unwrap() < 88, "clipped at bottom: {rows:?}");
    }

    #[test]
    fn glow_round_shadow_and_turned_render_cleanly() {
        let dot = image::Handle::from_rgba(4, 4, vec![255; 64]);
        let circle = wrap(theme::block(80, 80, TEXT, 40.0), Mode::GlowRound);
        let menu = wrap(theme::block(80, 80, MENU, 4.0), Mode::Shadow(4.0));
        let tile = wrap(
            theme::block(160, 90, theme::hue(0), 8.0),
            Mode::Turned(dot, 72.0),
        );
        let scene = container(across![24; circle, menu, tile])
            .padding(24)
            .style(fill(theme::PANEL, 0.0));
        let rgba = render((440, 160), Cursor::Unavailable, scene);
        let px = |x: usize, y: usize| rgba[(y * 440 + x) * 4];
        assert!(px(64, 112) < 0x12, "GlowRound shadow missing");
        assert!(px(168, 112) < 0x12, "Shadow quad missing");
    }
}
