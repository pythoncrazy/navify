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
    ALBUM, ARTIST, App, ArtistPage, DOWN, LARGE, Lib, Menu, MenuKind, Message, SONG, act,
    key_label, menu_below, modal, panel, pressed_mods, set, task, with,
};
use crate::pages::{self, DOT};
use crate::theme::{self, ACCENT, BG, Btn, CHIP, CLEAR, ELEVATED, GREY, MENU, SUB, TEXT, press};
use crate::theme::{across, bold, down, either, ell, fill, icon, link_btn, square, sub, tint, txt};

pub mod dialog;
mod glide;
mod library;
pub(crate) mod player;
mod wrap;

pub use crate::theme::{El, Input};

pub use self::wrap::Mode;
use self::wrap::Wrap;

pub const SCROLL: &str = "main-scroll";
pub const SIDE: &str = "side-scroll";
pub const LAYER_SCROLL: &str = "layer-scroll";
pub const SONGS_BG: Color = color!(0x006450);
pub(crate) const PLAYER_BAR: f32 = 88.0;
pub(crate) const TOP_BAR: f32 = 64.0;
const OFF: Color = Color { a: 0.3, ..SUB };
const LAYER: &str = "layer";
const GAP: f32 = 8.0;
const HINT: &str = "What do you want to play?";

fn corner_image((cx, cy): (u32, u32), [r, g, b]: [u8; 3]) -> image::Handle {
    let pixels = (0..256).flat_map(|i: u32| {
        let (x, y) = ((i % 16).abs_diff(cx) as f32, (i / 16).abs_diff(cy) as f32);
        let to_center = |edge: f32, sample: u32| 15.875 - edge - sample as f32 / 4.0;
        let outside = |s: &u32| to_center(x, s % 4).hypot(to_center(y, s / 4)) > 16.0;
        [r, g, b, ((0..16).filter(outside).count() * 255 / 16) as u8]
    });
    image::Handle::from_rgba(16, 16, pixels.collect::<Vec<u8>>())
}

static CORNERS: LazyLock<[image::Handle; 4]> =
    LazyLock::new(|| [(0, 0), (15, 0), (0, 15), (15, 15)].map(|c| corner_image(c, [0; 3])));

pub(super) static PANEL_CORNER: LazyLock<image::Handle> =
    LazyLock::new(|| corner_image((15, 15), [0x12; 3]));

fn glow_image(round: bool) -> image::Handle {
    let erf = |x: f32| {
        let s = x * x;
        x.signum() * (1.0 - (-s * (1.2732 + 0.147 * s) / (1.0 + 0.147 * s)).exp()).sqrt()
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
    match id.is_empty() {
        true => Message::Noop,
        false => Message::Nav(format!("{kind}:{id}")),
    }
}

pub fn fit_title<'a>(title: &'a str, width: f32, height: f32, sizes: &[f32]) -> Text<'a> {
    let fits = |&&s: &&f32| theme::width(title, s, Black) <= width && s * 1.1 <= height;
    let size = sizes.iter().find(fits).copied().unwrap_or(32.0);
    ell(title, width, size, Black)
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

pub fn star_btn<'a>(app: &App, kind: usize, id: &str, starred: bool, size: f32) -> El<'a> {
    let on = app.star_state(kind, id).unwrap_or(starred);
    let args = (kind, id.into(), !on);
    let flip = with(|a, (k, id, on)| a.set_starred(k, vec![id], on), args);
    if kind == ARTIST {
        return pill(either(on, "Following", "Follow"), flip);
    }
    let labels = match kind {
        ALBUM => ["Add to Your Library", "Remove from Your Library"],
        _ => ["Add to Liked Songs", "Remove from Liked Songs"],
    };
    let label = labels[usize::from(on)];
    tip(tool_btn(theme::saved(on, size), flip), label, Top)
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
    r: impl Into<Radius>,
) -> El<'a> {
    let glyph = glyph.size(size * either(size <= 24.0, 0.5, 0.38)).center();
    let style = fill(bg, r.into());
    container(glyph).center(size).style(style).into()
}

pub fn cover(app: &App, id: &str, size: f32, round: bool) -> El<'static> {
    let radius = either(round, size / 2.0, either(size < 100.0, 4.0, 6.0));
    cover_r(app, id, app.bucket(size), size, radius)
}

pub fn cover_r(app: &App, id: &str, bucket: u32, size: f32, r: impl Into<Radius>) -> El<'static> {
    let r = r.into();
    if let Some(handle) = app.image(id, bucket) {
        let img = image(handle).width(size).height(size).border_radius(r);
        return img.content_fit(ContentFit::Cover).into();
    }
    let round = <[f32; 4]>::from(r) == [size / 2.0; 4];
    let glyph = icon(either(round, icon::USER, icon::MUSIC), size * 0.38);
    let blank = container(glyph.color(SUB)).center(size);
    blank.style(fill(ELEVATED, r)).into()
}

pub fn wide_photo(handle: image::Handle, height: f32, radius: impl Into<Radius>) -> Image {
    let photo = image(handle).width(Fill).height(height);
    photo.border_radius(radius).content_fit(ContentFit::Fill)
}

pub fn liked_art_r<'a>(size: f32, radius: impl Into<Radius>) -> El<'a> {
    let colors = theme::gradient(2.4, color!(0x450af5), color!(0xc4efd9));
    let heart = theme::filled(fill::HEART, 0.0).color(TEXT);
    art_r(size, heart, colors, radius)
}

pub fn media<'a>(
    art: El<'a>,
    title: &'a str,
    line: impl Into<Cow<'a, str>>,
    w: f32,
    c: Color,
) -> Row<'a, Message> {
    let (line, title) = (line.into(), ell(title, w, 16.0, Medium).color(c));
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
        let (left, name): (f32, Cow<str>) = match n {
            0 => (0.0, raw.into()),
            _ => (
                *gap_w.get_or_insert_with(|| w(gap)),
                format!("{gap}{raw}").into(),
            ),
        };
        if *room <= left {
            break;
        }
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
    if let [a] = artists
        && !a.name.is_empty()
        && a.name.bytes().all(|b| (0x20..0x7f).contains(&b))
        && a.name.len() as f32 * size * 1.05 <= width
    {
        let label = txt(&*a.name, size).font(theme::figtree(Normal));
        let label = label.wrapping(text::Wrapping::None);
        if a.id.is_empty() {
            return label.color(color).into();
        }
        let link = link_btn(label, color, go("artist", &a.id));
        let line = container(theme::block(Fill, 1, TEXT, 0.0));
        return hover(link, line.padding(padding::top((size * 1.12).round())));
    }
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

pub fn fmt_n(mut n: usize) -> String {
    let (mut buf, mut i, mut d) = ([0u8; 26], 26, 0);
    loop {
        if d > 0 && d % 3 == 0 {
            i -= 1;
            buf[i] = b',';
        }
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        (n, d) = (n / 10, d + 1);
        if n == 0 {
            break;
        }
    }
    str::from_utf8(&buf[i..]).expect("digits").into()
}

pub fn fmt_long(seconds: f32) -> String {
    match seconds as u64 {
        s @ 3600.. => format!("{} hr {} min", s / 3600, s % 3600 / 60),
        s @ 60.. => format!("{} min {} sec", s / 60, s % 60),
        s => format!("{s} sec"),
    }
}

fn keycaps<'a>(combo: &str, size: f32, color: Color) -> Row<'a, Message> {
    let keycap = |key: &str| {
        let key = container(txt(key.to_string(), size).color(color));
        let key = key.padding([0, 6]).center_y(size * 1.75);
        key.style(theme::bordered(CLEAR, 4, theme::DIM, 1.0)).into()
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
    let f = match lib {
        true => f.width(Fill).line_height(theme::line_height(18.0)),
        false => f.icon(glass(16.0)).width(width),
    };
    let search = lib.then(|| tool_btn(icon(icon::SEARCH, 17.5), set(None, false)));
    container(stack![f, search, close]).max_width(width).into()
}

fn big_search<'a>(find: &str, id: &'static str, field: usize) -> Input<'a> {
    let typed = move |text: String| task(move |a| a.type_search(text.clone(), field, false));
    let input = text_input(HINT, find).id(id).on_input(typed).size(16);
    let input = input.icon(glass(24.0)).font(theme::figtree(Medium));
    input.line_height(theme::line_height(22.0))
}

pub(crate) fn top_bar(app: &App) -> El<'_> {
    const WIDTH: f32 = 474.0;
    let (empty, is_open) = (app.search.text.is_empty(), app.route.starts_with("search"));
    let hot = color!(0x242424);
    let idle = either(hovered(app, "search"), hot, ELEVATED);
    let edge = either(is_open, [BG, TEXT], [BG, BG]);
    let border_w = either(is_open, [0.0, 2.0], [0.0, 0.0]);
    let style = theme::input([idle, hot], edge, border_w, 500.0);
    let vw = app.view_size().0;
    let width = (vw - 246.0).min(WIDTH).floor().max(0.0);
    let show_browse = width >= 140.0;
    let show_clear = !empty && width >= 96.0;
    let right_pad =
        either(show_browse, 64.0, 12.0) + either(show_clear, either(show_browse, 24.0, 28.0), 0.0);
    let pad = Padding::new(13.0).left(12.0).right(right_pad);
    let field = big_search(&app.search.text, "search", 0).style(style);
    let field = field.on_submit(task(|a| a.search(a.search.text.clone())));
    let field = field.padding(pad).width(width);
    let open = Message::Nav("search".into());
    let clear = task(|a| a.search(String::new()));
    let click = either(empty && !is_open, open.clone(), Message::Noop);
    let clear_btn = show_clear.then(|| {
        let x = container(icon(icon::X, 26.0).center()).width(20);
        tip(link_btn(x, SUB, clear.clone()), "Clear", Bottom)
    });
    let on = app.route == "search" && empty;
    let (glyph, color) = either(on, (icon::BROWSE_ON, TEXT), (icon::BROWSE, SUB));
    let browse = show_browse.then(|| {
        let btn = link_btn(icon(glyph, 24.0), color, either(is_open, clear, open));
        tip(btn, "Browse", Bottom)
    });
    let line = show_browse.then(|| theme::block(1, 25, theme::DIM, 0.0));
    let tools = across![12; across![7; clear_btn, line], browse];
    let tools = right_center(tools.padding(padding::right(either(show_browse, 16, 12))));
    let field = container(stack![mouse_area(field).on_release(click), tools])
        .width(width)
        .clip(true);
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
    let max_left = (vw - 180.0 - width).max(66.0);
    let left_w = ((vw - 88.0 - width) / 2.0).min(max_left).max(66.0).floor();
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
    let fit = |(p, s): (El<'a>, Size)| match s.height > room {
        true => (
            scroll(p).id(LAYER_SCROLL).height(room).into(),
            Size::new(s.width, room),
        ),
        false => (p, s),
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
        let right_room = (max_x - (x + width - 4.0)).max(0.0);
        let left_room = (x + 4.0 - GAP).max(0.0);
        let on_right = size.width <= right_room || right_room >= left_room;
        let sub_w = size.width.min(either(on_right, right_room, left_room));
        let left = either(on_right, x + width - 4.0, (x + 4.0 - sub_w).max(GAP));
        let top = (y + menu.sub_y).min(max_y - size.height).max(GAP);
        let sub = match sub_w < size.width {
            true => container(sub).max_width(sub_w).into(),
            false => sub,
        };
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
        let parts = message.split(['\n', '\r']).map(str::trim);
        let text: Vec<_> = parts.filter(|s| !s.is_empty()).collect();
        let msg = container(txt(text.join(" "), 14.0).color(BG)).padding([12, 16]);
        let toast = container(msg.style(fill(TEXT, 8.0))).center_x(Fill);
        let pad = Padding::new(16.0).top(0).bottom(PLAYER_BAR + 16.0);
        toast.align_bottom(Fill).padding(pad).into()
    });
    [modal, menu, toast].into_iter().flatten()
}

fn panels(app: &App) -> Row<'_, Message> {
    let gap = || theme::block(GAP, Fill, BG, 0.0);
    let bar = |color| {
        container(theme::block(1, Fill, color, 0.0))
            .width(GAP)
            .padding(padding::left(3))
    };
    let grip = |n| {
        let content: El = match app.drag == Some(n) {
            true => bar(TEXT).style(fill(BG, 0.0)).into(),
            false => hover(gap(), bar(theme::FIELD)),
        };
        let grip = mouse_area(content).interaction(Interaction::ResizingHorizontally);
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
        _ if !app.side_room() => return panels.push(gap()),
        _ => {
            let show = tool_btn(icon(icon::LEFT, 20.0), Message::Panel(panel::PLAYING));
            let rail = container(tip(show, "Show Now Playing view", Left));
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
        let color = song
            .and_then(|s| app.covers.color(&s.cover))
            .map(|c| theme::limit(c, theme::HEAD));
        let (vw, vh) = app.view_size();
        let pad = either(vh < 450.0, 24.0, 48.0);
        let source = song.map(|s| {
            let name = either(app.source.name.is_empty(), &*s.album, &*app.source.name);
            down![4; txt("Playing from", 12.0), ell(name, vw - 2.0 * pad, 14.0, Bold)]
        });
        let info = song.map(|s| {
            let side = (vh - 2.0 * pad - 48.0 - theme::LINE * 26.0 - player::BAR)
                .min(vw * 0.35)
                .clamp(96.0, 300.0);
            let width = (vw - 2.0 * pad - 32.0 - side).max(1.0);
            let open = (!s.album_id.is_empty() || !s.url.is_empty()).then(|| album_of(s));
            let title = btn(fit_title(&s.title, width, side, &[64.0, 48.0]), open);
            let menu = s
                .url
                .is_empty()
                .then(|| with(App::open_menu, MenuKind::Song(vec![s.clone()], None)));
            let actions = menu.as_ref().map(|open| {
                let like = star_btn(app, SONG, &s.id, s.starred, 24.0);
                let more = menu_below(open.clone(), 0.0, 8.0);
                let more = focus_btn(tool_btn(icon(icon::DOTS, 24.0), None), more, 16.0, false);
                across![8; like, tip(more, "More options", Top)]
            });
            let lines = down![8; title, artists_line(&s.artists, 24.0, width, TEXT), actions];
            let cover = wrap(cover_r(app, &s.cover, LARGE, side, 8.0), Mode::Glow(false));
            let row = row![cover, lines].spacing(32).align_y(iced::Bottom);
            match menu {
                Some(open) => El::from(mouse_area(row).on_right_press(open)),
                None => row.into(),
            }
        });
        let body = down![0; source, vertical(), info].padding(pad).height(Fill);
        let body = down![0; body, player::player_bar(app)];
        let full = back(&[(0.0, color.unwrap_or(ELEVATED)), (1.0, BG)], None, body);
        return stack![full].extend(overlays(app)).into();
    }
    let black = |bar| container(bar).style(fill(BG, 0.0));
    let player = container(player::player_bar(app)).center_y(PLAYER_BAR);
    let window = down![0; black(top_bar(app)), panels(app).height(Fill), black(player.into())];
    let corners = |width: f32| {
        let c = |n: usize| image(CORNERS[n].clone()).width(8).height(8);
        let pair = |l, r| row![c(l), horizontal(), c(r)];
        down![0; pair(0, 1), vertical(), pair(2, 3)].width(width)
    };
    let gap = || Space::new().width(GAP);
    let right = match (app.side(), app.side_room()) {
        (0, false) => None,
        (0, true) => Some(container(corners(48.0)).width(40).clip(true)),
        _ => Some(container(corners(app.right_w()))),
    };
    let (lib_c, page_c) = (corners(app.library_width()), corners(app.pane_w()));
    let frame = row![gap(), lib_c, gap(), page_c, gap()]
        .push(right)
        .height(Fill);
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
    use crate::api::{Album, Server, Session};
    use iced::advanced::renderer::{Headless, Style};
    use iced::mouse::{Button, Cursor, Event::*};
    use iced::{Event, Point, Theme};
    use iced_test::runtime::user_interface::{Cache, UserInterface};

    fn sim<'a>((w, h): (f32, f32), el: impl Into<El<'a>>) -> iced_test::Simulator<'a, Message> {
        let settings = iced::Settings {
            fonts: theme::FONTS.map(Into::into).into(),
            default_font: theme::figtree(Normal),
            ..Default::default()
        };
        iced_test::Simulator::with_size(settings, (w, h), el)
    }

    fn render<'a>((w, h): (u32, u32), cursor: Cursor, bg: Color, el: impl Into<El<'a>>) -> Vec<u8> {
        let _ = sim((w as f32, h as f32), Space::new());
        let mut r = iced::futures::executor::block_on(iced::Renderer::new(
            theme::figtree(Normal),
            16.into(),
            Some("tiny-skia"),
        ))
        .expect("tiny-skia");
        let mut ui =
            UserInterface::build(el, Size::new(w as f32, h as f32), Cache::default(), &mut r);
        ui.draw(&mut r, &Theme::Dark, &Style::default(), cursor);
        r.screenshot(Size::new(w, h), 1.0, bg)
    }

    fn demo_app(w: f32, h: f32) -> App {
        let mut a = App::default();
        a.session = Some(Session::new(Server {
            id: "x".into(),
            url: "http://127.0.0.1:9".into(),
            ..Default::default()
        }));
        a.route = "home".into();
        a.cfg.settings.window = (w, h);
        a
    }

    fn sample_song(duration: f32, url: &str) -> Song {
        Song {
            id: "s1".into(),
            title: "Track One".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            album_id: "al1".into(),
            cover: "c1".into(),
            duration,
            url: url.into(),
            ..Default::default()
        }
    }

    #[test]
    fn player_bar_now_playing_toggle_context_menu_and_zero_duration() {
        let mut a = demo_app(1280.0, 800.0);
        a.queue = vec![sample_song(0.0, "")].into();
        let mut ui = sim((1280.0, PLAYER_BAR), player::player_bar(&a));
        let np = ui
            .find(icon::NOW_PLAYING.to_string())
            .expect("now playing")
            .bounds();
        let lyrics = ui.find(icon::LYRICS.to_string()).expect("lyrics").bounds();
        let queue = ui.find(icon::LINES.to_string()).expect("queue").bounds();
        assert!(np.x < lyrics.x && lyrics.x < queue.x);
        assert!(ui.find("-:--").is_ok() && ui.find("0:00").is_ok());

        let title = ui.find("Track One").expect("title").bounds().center();
        ui.point_at(title);
        ui.simulate([
            Event::Mouse(CursorMoved { position: title }),
            Event::Mouse(ButtonPressed(Button::Right)),
        ]);
        let msgs: Vec<_> = ui.into_messages().collect();
        msgs.into_iter().for_each(|m| drop(a.update(m)));
        assert!(matches!(
            a.menu.as_ref().map(|m| &m.kind),
            Some(MenuKind::Song(..))
        ));

        a.menu = None;
        a.queue = vec![sample_song(0.0, "http://radio")].into();
        let mut ui = sim((1280.0, PLAYER_BAR), player::player_bar(&a));
        let title = ui.find("Track One").expect("radio title").bounds().center();
        ui.point_at(title);
        ui.simulate([
            Event::Mouse(CursorMoved { position: title }),
            Event::Mouse(ButtonPressed(Button::Right)),
        ]);
        let msgs: Vec<_> = ui.into_messages().collect();
        msgs.into_iter().for_each(|m| drop(a.update(m)));
        assert!(a.menu.is_none());

        a.queue = vec![sample_song(180.0, "")].into();
        for (w, shown) in [(1280.0, true), (620.0, false)] {
            a.cfg.settings.window = (w, 800.0);
            let mut ui = sim((w, PLAYER_BAR), player::player_bar(&a));
            assert_eq!(ui.find(icon::NOW_PLAYING.to_string()).is_ok(), shown, "{w}");
        }
    }

    #[test]
    fn fullscreen_limits_color_has_actions_and_clickable_title() {
        let capped = theme::limit(Color::WHITE, theme::HEAD);
        assert!(
            capped.r < 0.7 && capped.g < 0.7 && capped.b < 0.7,
            "{capped:?}"
        );

        let mut a = demo_app(1280.0, 800.0);
        a.full = true;
        a.queue = vec![sample_song(180.0, "")].into();

        let mut ui = sim((1280.0, 800.0), view(&a));
        assert!(ui.find(icon::SAVE_BIG.to_string()).is_ok());
        assert!(ui.find(icon::DOTS.to_string()).is_ok());
        let title = ui.find("Track One").expect("title").bounds().center();
        ui.point_at(title);
        ui.simulate([
            Event::Mouse(CursorMoved { position: title }),
            Event::Mouse(ButtonPressed(Button::Right)),
        ]);
        let msgs: Vec<_> = ui.into_messages().collect();
        msgs.into_iter().for_each(|m| drop(a.update(m)));
        assert!(matches!(
            a.menu.as_ref().map(|m| &m.kind),
            Some(MenuKind::Song(..))
        ));

        a.menu = None;
        let mut ui = sim((1280.0, 800.0), view(&a));
        let _ = ui.click("Track One").expect("title click");
        let msgs: Vec<_> = ui.into_messages().collect();
        msgs.into_iter().for_each(|m| drop(a.update(m)));
        assert!(!a.full && a.route == "album:al1");

        a.full = true;
        a.queue = vec![sample_song(0.0, "http://radio")].into();
        let mut ui = sim((1280.0, 800.0), view(&a));
        assert!(ui.find(icon::SAVE_BIG.to_string()).is_err());
        assert!(ui.find(icon::DOTS.to_string()).is_err());
    }

    #[test]
    fn panel_divider_draws_hover_and_drag_bars() {
        let mut a = demo_app(1280.0, 800.0);
        let div_x = (GAP + a.library_width()) as usize;
        let sample = |rgba: &[u8]| -> Vec<[u8; 3]> {
            (div_x..div_x + 8)
                .map(|x| {
                    let p = &rgba[(400 * 1280 + x) * 4..];
                    [p[0], p[1], p[2]]
                })
                .collect()
        };
        let idle = sample(&render(
            (1280, 800),
            Cursor::Unavailable,
            theme::PANEL,
            view(&a),
        ));
        assert!(idle.iter().all(|&p| p == [0, 0, 0]), "{idle:?}");

        let hovered = sample(&render(
            (1280, 800),
            Cursor::Available(Point::new(div_x as f32 + 4.0, 400.0)),
            theme::PANEL,
            view(&a),
        ));
        assert_eq!(
            hovered.iter().filter(|&&p| p == [0x72, 0x72, 0x72]).count(),
            1,
            "{hovered:?}"
        );

        a.drag = Some(0);
        let dragged = sample(&render(
            (1280, 800),
            Cursor::Unavailable,
            theme::PANEL,
            view(&a),
        ));
        assert_eq!(
            dragged.iter().filter(|&&p| p == [0xff, 0xff, 0xff]).count(),
            1,
            "{dragged:?}"
        );
    }

    #[test]
    fn collapsed_sidebar_shows_two_line_tooltip_and_scrub_clamps_to_bounds() {
        let mut a = demo_app(1280.0, 800.0);
        a.cfg.settings.lib_collapsed = true;
        let album = Album {
            id: "al1".into(),
            name: "Kind of Blue".into(),
            artist: "Miles Davis".into(),
            ..Default::default()
        };
        let lib = Lib {
            albums: vec![album],
            songs: Arc::new(vec![sample_song(180.0, "")]),
            ..Default::default()
        };
        a.pages.put("lib".into(), Arc::new(lib));
        let pos = sim((1280.0, 800.0), view(&a))
            .find(theme::fill::HEART.to_string())
            .expect("liked heart")
            .bounds()
            .center();
        let mut r = iced::futures::executor::block_on(iced::Renderer::new(
            theme::figtree(Normal),
            16.into(),
            Some("tiny-skia"),
        ))
        .expect("tiny-skia");
        let mut iface =
            UserInterface::build(view(&a), Size::new(1280.0, 800.0), Cache::default(), &mut r);
        let mut msgs = Vec::new();
        let _ = iface.update(
            &[Event::Mouse(CursorMoved { position: pos })],
            Cursor::Available(pos),
            &mut r,
            &mut iced::advanced::clipboard::Null,
            &mut msgs,
        );
        std::thread::sleep(Duration::from_millis(210));
        let _ = iface.update(
            &[Event::Window(iced::window::Event::RedrawRequested(
                std::time::Instant::now(),
            ))],
            Cursor::Available(pos),
            &mut r,
            &mut iced::advanced::clipboard::Null,
            &mut msgs,
        );
        iface.draw(
            &mut r,
            &Theme::Dark,
            &Style::default(),
            Cursor::Available(pos),
        );
        let rgba = r.screenshot(Size::new(1280, 800), 1.0, BG);
        let card_h = (pos.y as usize - 40..pos.y as usize + 40)
            .filter(|&y| (76..120).any(|x| rgba[(y * 1280 + x) * 4..][..3] == [0x28, 0x28, 0x28]))
            .count();
        assert!(
            card_h >= 44,
            "expected 2-line tooltip card height >= 44px, got {card_h}"
        );

        for cursor_x in [51.0f32, 149.0] {
            let scrub = container(wrap(
                Space::new().width(100).height(16),
                Mode::Scrub(50.0, 180.0),
            ))
            .padding([30, 50]);
            let rgba = render(
                (200, 80),
                Cursor::Available(Point::new(cursor_x, 38.0)),
                BG,
                scrub,
            );
            let xs: Vec<usize> = (0..200)
                .filter(|&x| (40..66).any(|y| rgba[(y * 200 + x) * 4..][..3] == [0x2a, 0x2a, 0x2a]))
                .collect();
            assert!(!xs.is_empty(), "scrub pill missing at {cursor_x}");
            assert!(
                *xs.first().unwrap() >= 50 && *xs.last().unwrap() < 150,
                "{cursor_x}: {xs:?}"
            );
        }
    }
}
