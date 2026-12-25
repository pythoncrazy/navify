use std::{borrow::Cow, cell::RefCell, collections::HashMap, rc::Rc};

use iced::font::Weight;
use iced::gradient::Linear;
use iced::overlay::menu;
use iced::widget::button::Status;
use iced::widget::{Button, Container, Row, Space, Text, button, container, text};
use iced::widget::{pick_list, scrollable, slider, text_input};
use iced::{Background, Border, Color, Element, Font, Length, Padding, Theme, color};

use crate::app::Message;

macro_rules! across {
    ($gap:expr; $($child:expr),*) => {
        iced::widget::row![$($child),*].spacing($gap).align_y(iced::Center)
    };
}
macro_rules! down {
    ($gap:expr; $($child:expr),*) => { iced::widget::column![$($child),*].spacing($gap) };
}
macro_rules! pairs {
    ($($id:expr => $label:expr),*) => { [$(($id, $label)),*] };
}
pub(crate) use {across, down, pairs};

pub static FONTS: [&[u8]; 6] = [
    include_bytes!("../assets/fonts/Figtree-Regular.ttf"),
    include_bytes!("../assets/fonts/Figtree-Medium.ttf"),
    include_bytes!("../assets/fonts/Figtree-Bold.ttf"),
    include_bytes!("../assets/fonts/Figtree-Black.ttf"),
    include_bytes!("../assets/fonts/lucide.ttf"),
    include_bytes!("../assets/fonts/phosphor-fill.ttf"),
];

pub type El<'a> = Element<'a, Message>;
pub type Btn<'a> = Button<'a, Message>;
pub type Input<'a> = text_input::TextInput<'a, Message>;

pub const BG: Color = color!(0x000000);
pub const PANEL: Color = color!(0x121212);
pub const ELEVATED: Color = color!(0x1f1f1f);
pub const MENU: Color = color!(0x282828);
pub const MENU_HOVER: Color = color!(0x3e3e3e);
pub const CHIP: Color = color!(0x2a2a2a);
pub const TEXT: Color = color!(0xffffff);
pub const SUB: Color = color!(0xb3b3b3);
pub const DIM: Color = color!(0x7c7c7c);
pub const ACCENT: Color = color!(0x1ed760);
const GREEN: Color = color!(0x1db954);
pub const ACCENT_HOVER: Color = color!(0x3be477);
const ACCENT_LIGHT: Color = color!(0x1fdf64);
pub const ACCENT_DARK: Color = color!(0x1abc54);
pub const GREY: Color = color!(0x535353);
pub const TRACK: Color = color!(0x4d4d4d);
pub const FIELD: Color = color!(0x727272);
pub const ERR: Color = color!(0xf3727f);
pub const RED: Color = color!(0xed2c3f);
pub const CLEAR: Color = Color::TRANSPARENT;
pub const LUCIDE: Font = Font::with_name("lucide");
pub const LINE: f32 = 1.3;

pub fn either<T>(on: bool, yes: T, no: T) -> T {
    if on { yes } else { no }
}

pub fn tint(alpha: f32) -> Color {
    Color::WHITE.scale_alpha(alpha)
}

pub fn dim(c: Color) -> Color {
    Color::from_rgb(c.r * 0.4, c.g * 0.4, c.b * 0.4)
}

pub const HEAD: f32 = 0.2927;
const BASE: f32 = 0.068;
const DEEP: f32 = 0.0232;

type Matrix = [[f32; 3]; 3];

const RGB_TO_LMS: Matrix = [
    [0.41222146, 0.53633255, 0.051445995],
    [0.2119035, 0.6806995, 0.10739696],
    [0.08830246, 0.28171884, 0.6299787],
];
const LMS_TO_LAB: Matrix = [
    [0.21045426, 0.7936178, -0.004072047],
    [1.9779985, -2.4285922, 0.4505937],
    [0.025904037, 0.78277177, -0.80867577],
];
const LMS_TO_RGB: Matrix = [
    [4.0767417, -3.3077116, 0.23096993],
    [-1.268438, 2.6097574, -0.34131938],
    [-0.0041960863, -0.7034186, 1.7076147],
];

fn level(color: Color, max_luma: f32, chroma: f32) -> Color {
    let luma = |c: Color| {
        let part = [(c.r, 0.2126729), (c.g, 0.7151522), (c.b, 0.072175)];
        part.map(|(v, k)| v.powf(2.4) * k).iter().sum::<f32>()
    };
    if chroma == 1.0 && luma(color) <= max_luma {
        return color;
    }
    let mul = |m: Matrix, v: [f32; 3]| m.map(|r| r[0] * v[0] + r[1] * v[1] + r[2] * v[2]);
    let lab = |rgb| mul(LMS_TO_LAB, mul(RGB_TO_LMS, rgb).map(f32::cbrt));
    let [red, green, blue, _] = color.into_linear();
    let [_, a, b] = lab([red, green, blue]).map(|v| v * chroma);
    let with_lightness = |l: f32| {
        let with_chroma = |k: f32| {
            let (a, b) = (a * k, b * k);
            let lms = [
                l + 0.39633778 * a + 0.21580376 * b,
                l - 0.105561346 * a - 0.06385417 * b,
                l - 0.08948418 * a - 1.2914855 * b,
            ];
            let rgb = mul(LMS_TO_RGB, lms.map(|v| v.powi(3)));
            let clipped = rgb.map(|v| v.clamp(0.0, 1.0));
            let [x, y, z] = lab(clipped);
            let error = (x - l).hypot(y - a).hypot(z - b);
            (clipped, rgb == clipped || error < 0.02)
        };
        let [red, green, blue] = match with_chroma(1.0) {
            (whole, true) => whole,
            _ => with_chroma(bisect(12, (0.0, 1.0), |k| with_chroma(k).1).0).0,
        };
        Color::from_linear_rgba(red, green, blue, 1.0)
    };
    with_lightness(bisect(16, (0.0, 1.0), |l| luma(with_lightness(l)) <= max_luma).0)
}

fn bisect(steps: u32, range: (f32, f32), raise: impl Fn(f32) -> bool) -> (f32, f32) {
    let step = |(low, high), _| match (low + high) / 2.0 {
        middle if raise(middle) => (middle, high),
        middle => (low, middle),
    };
    (0..steps).fold(range, step)
}

pub fn limit(c: Color, y: f32) -> Color {
    level(c, y, 1.0)
}

pub fn deep(c: Color) -> Color {
    limit(limit(c, BASE), DEEP)
}

pub fn pale(c: Color) -> Color {
    level(c, 0.595, 0.82)
}

pub fn figtree(weight: Weight) -> Font {
    let mut font = Font::with_name("Figtree");
    font.weight = weight;
    font
}

pub fn txt<'a>(t: impl text::IntoFragment<'a>, size: f32) -> Text<'a> {
    text(t).size(size).font(figtree(Weight::Medium))
}

pub fn bold<'a>(t: impl text::IntoFragment<'a>, size: f32) -> Text<'a> {
    txt(t, size).font(figtree(Weight::Bold))
}

pub fn sub<'a>(t: impl text::IntoFragment<'a>, size: f32) -> Text<'a> {
    txt(t, size).font(figtree(Weight::Normal)).color(SUB)
}

pub fn icon<'a>(c: char, size: f32) -> Text<'a> {
    text(c).font(LUCIDE).size(size)
}

pub fn filled<'a>(c: char, size: f32) -> Text<'a> {
    text(c).font(Font::with_name("Phosphor-Fill")).size(size)
}

pub fn saved<'a>(on: bool, size: f32) -> Text<'a> {
    let save = either(on, icon::SAVED, icon::SAVE);
    let big = either(on, icon::SAVED_BIG, icon::SAVE_BIG);
    icon(either(size > 16.0, big, save), size).color_maybe(on.then_some(ACCENT))
}

macro_rules! icons {
    ($($name:ident $glyph:literal)*) => { $(pub const $name: char = $glyph;)* };
}

pub mod fill {
    icons! { HEART '\u{e2a8}'  CARET '\u{e136}'  CARET_UP '\u{e13c}'  PIN '\u{e3e2}' }
}

pub mod icon {
    icons! {
        SHUFFLE '\u{f000}'  REPEAT '\u{f003}'  REPEAT1 '\u{f004}'  SAVE '\u{f017}'
        SAVED '\u{f01f}'  HOME '\u{f00e}'  SEARCH '\u{f010}'  FULL '\u{f00c}'
        DEVICE '\u{f007}'  LAPTOP '\u{e1d8}'  WINDOW '\u{f00d}'  LIBRARY '\u{f015}'
        SIDE '\u{e12a}'  EXTERNAL '\u{e5a4}'  PIN '\u{e259}'  QUEUE '\u{e2e0}'
        EQ '\u{e55a}'  LYRICS '\u{f005}'  VOL2 '\u{f008}'  VOL1 '\u{f009}'  MUTE '\u{f00a}'
        PLAY '\u{f01d}'  PLUS '\u{f016}'  SETTINGS '\u{e154}'  MUSIC '\u{e122}'
        ALBUM '\u{e494}'  RADIO '\u{e142}'  LEFT '\u{f013}'  RIGHT '\u{f014}'  X '\u{e1b2}'
        CHECK '\u{e06c}'  DOTS '\u{f01c}'  CLOCK '\u{f01b}'  LISTPLUS '\u{e23f}'
        USER '\u{e19f}'  USERPLUS '\u{e1a2}'  STAR '\u{e176}'  FOLDER '\u{e0d7}'
        PENCIL '\u{e1f9}'  LIST '\u{f01a}'  GRID '\u{e0ff}'  GRID9 '\u{e3b1}'
        DOWN '\u{e06d}'  INFO '\u{e0f9}'  GLOBE '\u{e0e8}'  LOCK '\u{e10b}'
        MINUS '\u{e07e}'  COMPACT '\u{e115}'  ARROW_DOWN '\u{e042}'  ARROW_UP '\u{e04a}'
        BROWSE '\u{f011}'  PAUSE '\u{f01e}'  PREV '\u{f001}'  NEXT '\u{f002}'
        HOME_ON '\u{f00f}'  BROWSE_ON '\u{f012}'  SAVE_BIG '\u{f018}'  SAVED_BIG '\u{f020}'
        SHUFFLE_BIG '\u{f019}'  LINES '\u{f006}'
    }
}

#[derive(Clone, Copy)]
struct Glyph {
    right: f32,
    end: u32,
}

const MEMO: usize = 1024;

thread_local!(static SHAPED: RefCell<[HashMap<u64, Rc<[Glyph]>>; 2]> = RefCell::default());

fn glyphs(content: &str, size: f32, weight: Weight) -> Rc<[Glyph]> {
    use iced::advanced::graphics::text::{cosmic_text as ct, font_system, to_attributes};
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    (content, size.to_bits(), weight).hash(&mut hash);
    let shape = || {
        static LOADED: std::sync::Once = std::sync::Once::new();
        let mut fonts = font_system().write().expect("font system");
        LOADED.call_once(|| {
            FONTS
                .into_iter()
                .for_each(|font| fonts.load_font(font.into()));
        });
        let fonts = fonts.raw();
        let mut buffer = ct::Buffer::new(fonts, ct::Metrics::new(size, size * LINE));
        let style = to_attributes(figtree(weight));
        buffer.set_text(fonts, content, &style, ct::Shaping::Advanced, None);
        let lines = ct::LineIter::new(content).map(|line| line.0.start);
        let starts: Vec<_> = lines.chain([content.len()]).collect();
        let runs = buffer.layout_runs();
        let runs = runs.map(|run| (starts[run.line_i], run.glyphs));
        let glyphs = runs.flat_map(|(at, glyphs)| glyphs.iter().map(move |g| (at + g.end, g.w)));
        let mut glyphs: Vec<_> = glyphs.collect();
        glyphs.sort_by_key(|g| g.0);
        let add = |right: &mut f32, (end, width): (usize, f32)| {
            *right += width;
            Some(Glyph {
                right: *right,
                end: end as u32,
            })
        };
        glyphs.into_iter().scan(0.0, add).collect()
    };
    SHAPED.with_borrow_mut(|[new, old]| {
        if new.len() >= MEMO {
            *old = std::mem::take(new);
        }
        let key = hash.finish();
        let kept = old.remove(&key);
        let glyphs = new.entry(key).or_insert_with(|| kept.unwrap_or_else(shape));
        glyphs.clone()
    })
}

#[cfg(test)]
pub(crate) fn shaped() -> usize {
    SHAPED.with_borrow(|maps| maps.iter().map(HashMap::len).sum())
}

pub fn width(content: &str, size: f32, weight: Weight) -> f32 {
    let glyphs = glyphs(content, size, weight);
    glyphs.last().map_or(0.0, |g| g.right)
}

pub fn least(content: &str, size: f32, weight: Weight) -> f32 {
    let letter = content.chars().next().map_or(0, char::len_utf8);
    let short = width(&content[..letter], size, weight) + width("\u{2026}", size, weight);
    width(content, size, weight).min(short)
}

pub fn balance(content: &str, max_width: f32, size: f32, weight: Weight) -> f32 {
    let glyphs = glyphs(content, size, weight);
    let total = glyphs.last().map_or(0.0, |g| g.right);
    if total <= max_width && !content.ends_with(char::is_whitespace) {
        return total.ceil() + 1.0;
    }
    let blank = |g: &Glyph| content[..g.end as usize].ends_with(char::is_whitespace);
    let words = glyphs.split_inclusive(blank).scan(0.0, |left, word| {
        let right = word.iter().rfind(|g| !blank(g)).map_or(*left, |g| g.right);
        Some((std::mem::replace(left, word.last()?.right), right))
    });
    let words: Vec<(f32, f32)> = words.collect();
    let lines = |width: f32| {
        let wrap = |(count, start): (u32, f32), &(left, right): &(f32, f32)| {
            either(right - start > width, (count + 1, left), (count, start))
        };
        words.iter().fold((1, 0.0), wrap).0
    };
    let most = lines(max_width);
    let widths = words.iter().map(|(left, right)| right - left);
    let least = widths.fold(0.0, f32::max).min(max_width);
    let (_, fits) = bisect(12, (least, max_width), |width| lines(width) > most);
    fits.ceil() + 1.0
}

pub fn ell<'a>(text: impl Into<Cow<'a, str>>, max: f32, size: f32, weight: Weight) -> Text<'a> {
    const BREAKS: [char; 5] = ['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}'];
    let mut content = text.into();
    if content.contains(BREAKS) {
        content = content.replace(BREAKS, " ").into();
    }
    let glyphs = glyphs(&content, size, weight);
    if glyphs.last().is_some_and(|g| g.right > max) {
        let room = max - width("\u{2026}", size, weight);
        let end = glyphs.iter().take_while(|g| g.right <= room).last();
        let cut = end.map_or(0, |g| g.end as usize);
        content = format!("{}\u{2026}", content[..cut].trim_end()).into();
    }
    let label = txt(content, size).font(figtree(weight));
    label.wrapping(text::Wrapping::None)
}

pub fn line_height(px: f32) -> text::LineHeight {
    text::LineHeight::Absolute(px.into())
}

type Shades = [Color; 3];

pub fn btn(shades: Shades, text: Shades, radius: f32) -> impl Fn(&Theme, Status) -> button::Style {
    move |_, status| {
        let is = |other| usize::from(status == other);
        let n = is(Status::Hovered) + 2 * is(Status::Pressed);
        let mut style = button::Style::default().with_background(shades[n]);
        (style.text_color, style.border) = (text[n], Border::default().rounded(radius));
        style
    }
}

pub fn link(color: Color) -> impl Fn(&Theme, Status) -> button::Style {
    let hover = either(color == ACCENT, ACCENT_HOVER, TEXT);
    btn([CLEAR; 3], [color, hover, hover], 0.0)
}

pub fn track() -> impl Fn(&Theme, Status) -> button::Style {
    btn([0.0, 0.1, 0.3].map(tint), [TEXT; 3], 4.0)
}

pub fn solid(shades: Shades, text: Color) -> impl Fn(&Theme, Status) -> button::Style {
    btn(shades, [text; 3], 500.0)
}

pub fn accent(alpha: f32) -> impl Fn(&Theme, Status) -> button::Style {
    let shades = [ACCENT, ACCENT_LIGHT, ACCENT_DARK];
    solid(shades.map(|c| c.scale_alpha(alpha)), BG)
}

pub fn block<'a>(
    width: impl Into<Length>,
    height: impl Into<Length>,
    color: Color,
    radius: f32,
) -> Container<'a, Message> {
    container(Space::new().width(width).height(height)).style(fill(color, radius))
}

pub fn press<'a>(
    content: impl Into<El<'a>>,
    padding: impl Into<Padding>,
    style: impl Fn(&Theme, Status) -> button::Style + 'a,
    message: impl Into<Option<Message>>,
) -> Btn<'a> {
    let button = button(content).padding(padding).style(style);
    button.on_press_maybe(message.into())
}

pub fn square<'a>(
    content: impl Into<El<'a>>,
    size: f32,
    style: impl Fn(&Theme, Status) -> button::Style + 'a,
    message: impl Into<Option<Message>>,
) -> Btn<'a> {
    press(content, 0, style, message).width(size).height(size)
}

pub fn link_btn<'a>(content: impl Into<El<'a>>, color: Color, message: Message) -> Btn<'a> {
    press(content, 0, link(color), message)
}

pub fn underline<'a>(content: impl Into<El<'a>>, left: f32, width: f32, size: f32) -> El<'a> {
    let at = iced::padding::top((size * 1.12).round()).left(left);
    iced::widget::hover(content, container(block(width, 1, TEXT, 0.0)).padding(at))
}

pub fn ulink<'a>(
    content: impl Into<Cow<'a, str>>,
    max_width: f32,
    size: f32,
    weight: Weight,
    color: Color,
    message: Message,
) -> El<'a> {
    let content = content.into();
    let line = width(&content, size, weight).min(max_width);
    let label = ell(content, max_width, size, weight);
    underline(link_btn(label, color, message), 0.0, line, size)
}

pub const PILL_X: f32 = 15.0;

pub fn pill_btn<'a>(label: impl Into<El<'a>>, message: impl Into<Option<Message>>) -> Btn<'a> {
    let style = |theme: &Theme, status| {
        let edge = either(status == Status::Active, FIELD, TEXT);
        let mut style = link(TEXT)(theme, status);
        style.border = Border::default().color(edge).width(1).rounded(500);
        style
    };
    press(label, [7.0, PILL_X], style, message)
}

const CHIP_TEXT: f32 = 14.0;
const CHIP_X: f32 = 12.0;
const CHIP_Y: f32 = 6.0;
const CHIP_GAP: f32 = 8.0;

pub fn chip_btn(label: &str, on: bool, message: Message) -> El<'_> {
    let shades = either(on, [TEXT; 3], [CHIP, color!(0x333333), CHIP]);
    let style = solid(shades, either(on, BG, TEXT));
    press(txt(label, CHIP_TEXT), [CHIP_Y, CHIP_X], style, message).into()
}

pub fn chips<'a>(chips: impl IntoIterator<Item = El<'a>>) -> Container<'a, Message> {
    let chips = Row::with_children(chips).spacing(CHIP_GAP).wrap();
    container(chips.vertical_spacing(CHIP_GAP))
}

pub fn chips_wrap_h(labels: &[&str], room: f32) -> f32 {
    let flow = |(lines, x): (f32, f32), label: &&str| {
        let chip = width(label, CHIP_TEXT, Weight::Medium) + 2.0 * CHIP_X;
        let next = x + CHIP_GAP + chip;
        either(x >= 0.0 && next > room, (lines + 1.0, chip), (lines, next))
    };
    let lines = labels.iter().fold((1.0, -CHIP_GAP), flow).0;
    (lines - 1.0) * (CHIP_TEXT * LINE + 2.0 * CHIP_Y + CHIP_GAP)
}

pub fn fill(background: impl Into<Background>, radius: f32) -> impl Fn(&Theme) -> container::Style {
    let style = container::Style::default().background(background);
    move |_| style.border(Border::default().rounded(radius))
}

pub fn gradient(angle: f32, start: Color, end: Color) -> Linear {
    Linear::new(angle).add_stop(0.0, start).add_stop(1.0, end)
}

pub fn wash(alpha: f32) -> impl Fn(&Theme) -> container::Style {
    let mut style = container::Style::default().border(Border::default().rounded(4));
    style.background = (alpha > 0.0).then(|| tint(alpha).into());
    move |_| style
}

pub fn hue(n: usize) -> Color {
    const HUES: [u32; 12] = [
        0xdc148c, 0x006450, 0x8400e7, 0x1e3264, 0xe8115b, 0x27856a, 0x477d95, 0xe13300, 0xba5d07,
        0x8d67ab, 0x509bf5, 0x148a08,
    ];
    let [_, r, g, b] = HUES[n % HUES.len()].to_be_bytes();
    Color::from_rgb8(r, g, b)
}

pub fn input(
    background: [Color; 2],
    edge: [Color; 2],
    edge_width: [f32; 2],
    radius: f32,
) -> impl Fn(&Theme, text_input::Status) -> text_input::Style {
    move |theme, status| {
        let focused = matches!(status, text_input::Status::Focused { .. });
        let lit = usize::from(focused || status == text_input::Status::Hovered);
        let border = Border::default().color(edge[lit]).rounded(radius);
        let mut style = text_input::default(theme, status);
        style.border = border.width(edge_width[usize::from(focused)]);
        (style.background, style.selection) = (background[lit].into(), tint(0.3));
        (style.icon, style.placeholder, style.value) = (SUB, SUB, TEXT);
        style
    }
}

pub fn glass(size: f32, spacing: f32) -> text_input::Icon<Font> {
    text_input::Icon {
        font: LUCIDE,
        code_point: icon::SEARCH,
        size: Some(size.into()),
        spacing,
        side: text_input::Side::Left,
    }
}

pub fn seek(theme: &Theme, status: slider::Status) -> slider::Style {
    let idle = status == slider::Status::Active;
    let mut style = slider::default(theme, status);
    style.rail.backgrounds = (either(idle, TEXT, GREEN).into(), TRACK.into());
    style.handle.shape = slider::HandleShape::Circle { radius: 6.0 };
    style.handle.background = either(idle, CLEAR, TEXT).into();
    style
}

pub fn switch<'a>(on: bool, message: Message) -> Btn<'a> {
    let side = either(on, iced::Alignment::End, iced::Alignment::Start);
    let (idle, hover) = either(on, (GREEN, ACCENT), (GREY, SUB));
    let knob = container(block(20, 20, TEXT, 10.0)).padding(2);
    let style = btn([idle, hover, hover], [TEXT; 3], 12.0);
    press(knob.width(42).align_x(side), 0, style, message)
}

pub fn pick(flat: bool) -> impl Fn(&Theme, pick_list::Status) -> pick_list::Style {
    move |theme, status| {
        let hot = status != pick_list::Status::Active;
        let color = either(hot, TEXT, SUB);
        let [idle, hover] = either(flat, [CLEAR, tint(0.0)], [ELEVATED, CHIP]);
        let mut style = pick_list::default(theme, status);
        (style.text_color, style.handle_color) = (color, color);
        style.placeholder_color = SUB;
        style.background = either(hot, hover, idle).into();
        style.border = Border::default().rounded(either(flat, 0, 4));
        style
    }
}

pub fn pick_menu(theme: &Theme) -> menu::Style {
    let mut style = menu::default(theme);
    (style.background, style.border) = (MENU.into(), Border::default().rounded(4));
    (style.text_color, style.selected_text_color) = (TEXT, TEXT);
    style.selected_background = MENU_HOVER.into();
    style
}

pub fn scroll(theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    use scrollable::Status::{Active, Hovered};
    let alpha = match status {
        Active { .. } => 0.0,
        Hovered {
            is_vertical_scrollbar_hovered: false,
            ..
        } => 0.3,
        _ => 0.5,
    };
    let mut style = scrollable::default(theme, status);
    let rail = &mut style.vertical_rail;
    (rail.background, rail.border) = (None, Border::default());
    (rail.scroller.background, rail.scroller.border) = (tint(alpha).into(), Border::default());
    style
}
