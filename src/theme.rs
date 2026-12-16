use std::{borrow::Cow, cell::RefCell, collections::HashMap, rc::Rc};

use iced::font::Weight;
use iced::overlay::menu;
use iced::widget::button::Status;
use iced::widget::{
    Button, Container, Space, Text, button, container, pick_list, scrollable, slider, text,
    text_input,
};
use iced::{Background, Border, Color, Element, Font, Length, Shadow, Theme, color};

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
pub const GREEN: Color = color!(0x1db954);
pub const ACCENT_HOVER: Color = color!(0x3be477);
pub const ACCENT_LIGHT: Color = color!(0x1fdf64);
pub const ACCENT_DARK: Color = color!(0x1abc54);
pub const GREY: Color = color!(0x535353);
pub const TRACK: Color = color!(0x4d4d4d);
pub const FIELD: Color = color!(0x727272);
pub const ERR: Color = color!(0xf3727f);
pub const RED: Color = color!(0xed2c3f);
pub const CLEAR: Color = Color::TRANSPARENT;
pub const LUCIDE: Font = Font::with_name("lucide");

pub fn tint(alpha: f32) -> Color {
    Color::WHITE.scale_alpha(alpha)
}

pub fn dim(c: Color, k: f32) -> Color {
    Color::from_rgb(c.r * k, c.g * k, c.b * k)
}

pub const HEAD: f32 = 0.2927;
pub const DEEP: f32 = 0.0238;

const RGB_TO_LMS: [[f32; 3]; 3] = [
    [0.41222146, 0.53633255, 0.051445995],
    [0.2119035, 0.6806995, 0.10739696],
    [0.08830246, 0.28171884, 0.6299787],
];
const LMS_TO_LAB: [[f32; 3]; 3] = [
    [0.21045426, 0.7936178, -0.004072047],
    [1.9779985, -2.4285922, 0.4505937],
    [0.025904037, 0.78277177, -0.80867577],
];
const LMS_TO_RGB: [[f32; 3]; 3] = [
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
    let mul = |m: [[f32; 3]; 3], v: [f32; 3]| m.map(|r| r[0] * v[0] + r[1] * v[1] + r[2] * v[2]);
    let [r, g, b, _] = color.into_linear();
    let [_, a, b] = mul(LMS_TO_LAB, mul(RGB_TO_LMS, [r, g, b]).map(f32::cbrt));
    let (a, b) = (a * chroma, b * chroma);
    let with_lightness = |l: f32| {
        let lms = [
            l + 0.39633778 * a + 0.21580376 * b,
            l - 0.105561346 * a - 0.06385417 * b,
            l - 0.08948418 * a - 1.2914855 * b,
        ];
        let [r, g, b] = mul(LMS_TO_RGB, lms.map(|v| v.powi(3))).map(|v| v.clamp(0.0, 1.0));
        Color::from_linear_rgba(r, g, b, 1.0)
    };
    let halve = |(low, high), _| match (low + high) / 2.0 {
        l if luma(with_lightness(l)) > max_luma => (low, l),
        l => (l, high),
    };
    with_lightness((0..16).fold((-1.0, 1.0), halve).0)
}

pub fn limit(c: Color, y: f32) -> Color {
    level(c, y, 1.0)
}

pub fn pale(c: Color) -> Color {
    level(c, 0.595, 0.82)
}

pub fn figtree(weight: Weight) -> Font {
    Font {
        weight,
        ..Font::with_name("Figtree")
    }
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
    match (on, size > 16.0) {
        (true, true) => icon(icon::SAVED_BIG, size).color(ACCENT),
        (true, false) => icon(icon::SAVED, size).color(ACCENT),
        (false, true) => icon(icon::SAVE_BIG, size),
        (false, false) => icon(icon::SAVE, size),
    }
}

pub mod fill {
    pub const HEART: char = '\u{e2a8}';
    pub const CARET: char = '\u{e136}';
    pub const CARET_UP: char = '\u{e13c}';
    pub const PIN: char = '\u{e3e2}';
}

pub mod icon {
    pub const SHUFFLE: char = '\u{f000}';
    pub const REPEAT: char = '\u{f003}';
    pub const REPEAT1: char = '\u{f004}';
    pub const SAVE: char = '\u{f017}';
    pub const SAVED: char = '\u{f01f}';
    pub const HOME: char = '\u{f00e}';
    pub const SEARCH: char = '\u{f010}';
    pub const FULL: char = '\u{f00c}';
    pub const DEVICE: char = '\u{f007}';
    pub const LAPTOP: char = '\u{e1d8}';
    pub const WINDOW: char = '\u{f00d}';
    pub const LIBRARY: char = '\u{f015}';
    pub const SIDE: char = '\u{e12a}';
    pub const EXTERNAL: char = '\u{e5a4}';
    pub const PIN: char = '\u{e259}';
    pub const QUEUE: char = '\u{e2e0}';
    pub const EQ: char = '\u{e55a}';
    pub const LYRICS: char = '\u{f005}';
    pub const VOL2: char = '\u{f008}';
    pub const VOL1: char = '\u{f009}';
    pub const MUTE: char = '\u{f00a}';
    pub const PLAY: char = '\u{f01d}';
    pub const PLUS: char = '\u{f016}';
    pub const SETTINGS: char = '\u{e154}';
    pub const MUSIC: char = '\u{e122}';
    pub const ALBUM: char = '\u{e494}';
    pub const RADIO: char = '\u{e142}';
    pub const LEFT: char = '\u{f013}';
    pub const RIGHT: char = '\u{f014}';
    pub const X: char = '\u{e1b2}';
    pub const CHECK: char = '\u{e06c}';
    pub const DOTS: char = '\u{f01c}';
    pub const CLOCK: char = '\u{f01b}';
    pub const LISTPLUS: char = '\u{e23f}';
    pub const USER: char = '\u{e19f}';
    pub const USERPLUS: char = '\u{e1a2}';
    pub const STAR: char = '\u{e176}';
    pub const FOLDER: char = '\u{e0d7}';
    pub const PENCIL: char = '\u{e1f9}';
    pub const LIST: char = '\u{f01a}';
    pub const GRID: char = '\u{e0ff}';
    pub const GRID9: char = '\u{e3b1}';
    pub const DOWN: char = '\u{e06d}';
    pub const INFO: char = '\u{e0f9}';
    pub const GLOBE: char = '\u{e0e8}';
    pub const LOCK: char = '\u{e10b}';
    pub const MINUS: char = '\u{e07e}';
    pub const COMPACT: char = '\u{e115}';
    pub const ARROW_DOWN: char = '\u{e042}';
    pub const ARROW_UP: char = '\u{e04a}';
    pub const BROWSE: char = '\u{f011}';
    pub const PAUSE: char = '\u{f01e}';
    pub const PREV: char = '\u{f001}';
    pub const NEXT: char = '\u{f002}';
    pub const HOME_ON: char = '\u{f00f}';
    pub const BROWSE_ON: char = '\u{f012}';
    pub const SAVE_BIG: char = '\u{f018}';
    pub const SAVED_BIG: char = '\u{f020}';
    pub const SHUFFLE_BIG: char = '\u{f019}';
    pub const LINES: char = '\u{f006}';
    pub const MINI: char = '\u{f00b}';
}

#[derive(Clone, Copy)]
struct Glyph {
    right: f32,
    end: usize,
}

fn glyphs(content: &str, size: f32, weight: Weight) -> Rc<[Glyph]> {
    use iced::advanced::graphics::text::{cosmic_text as ct, font_system, to_attributes};
    use std::hash::{DefaultHasher, Hash, Hasher};
    thread_local!(static MEMO: RefCell<HashMap<u64, Rc<[Glyph]>>> = RefCell::default());
    let mut hash = DefaultHasher::new();
    (content, size.to_bits(), weight).hash(&mut hash);
    let shape = || {
        let mut fonts = font_system().write().expect("font system");
        let fonts = fonts.raw();
        let mut buffer = ct::Buffer::new(fonts, ct::Metrics::new(size, size * 1.3));
        let style = to_attributes(figtree(weight));
        buffer.set_text(fonts, content, &style, ct::Shaping::Advanced, None);
        let runs = buffer.layout_runs();
        let mut glyphs: Vec<_> = runs
            .flat_map(|r| r.glyphs.iter().map(|g| (g.end, g.w)))
            .collect();
        glyphs.sort_by_key(|g| g.0);
        let add = |right: &mut f32, (end, width): (usize, f32)| {
            *right += width;
            Some(Glyph { right: *right, end })
        };
        glyphs.into_iter().scan(0.0, add).collect()
    };
    MEMO.with_borrow_mut(|memo| {
        if memo.len() > 8192 {
            memo.clear();
        }
        memo.entry(hash.finish()).or_insert_with(shape).clone()
    })
}

pub fn width(content: &str, size: f32, weight: Weight) -> f32 {
    glyphs(content, size, weight)
        .last()
        .map_or(0.0, |g| g.right)
}

pub fn balance(content: &str, max_width: f32, size: f32, weight: Weight) -> f32 {
    let glyphs = glyphs(content, size, weight);
    let blank = |g: &Glyph| content[..g.end].ends_with(char::is_whitespace);
    let words: Vec<(f32, f32)> = glyphs
        .split_inclusive(blank)
        .scan(0.0, |left, word| {
            let right = word.iter().rfind(|g| !blank(g)).map_or(*left, |g| g.right);
            Some((std::mem::replace(left, word.last()?.right), right))
        })
        .collect();
    let lines = |width: f32| {
        let wrap = |(count, start): (u32, f32), &(left, right): &(f32, f32)| {
            if right - start > width {
                (count + 1, left)
            } else {
                (count, start)
            }
        };
        words.iter().fold((1, 0.0), wrap).0
    };
    let most = lines(max_width);
    let widest = words
        .iter()
        .map(|(left, right)| right - left)
        .fold(0.0, f32::max);
    let halve = |(low, high), _| match (low + high) / 2.0 {
        middle if lines(middle) > most => (middle, high),
        middle => (low, middle),
    };
    (0..12)
        .fold((widest.min(max_width), max_width), halve)
        .1
        .ceil()
        + 1.0
}

pub fn ell<'a>(
    content: impl Into<Cow<'a, str>>,
    max_width: f32,
    size: f32,
    weight: Weight,
) -> Text<'a> {
    const BREAKS: [char; 5] = ['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}'];
    let mut content = content.into();
    if content.contains(BREAKS) {
        content = content.replace(BREAKS, " ").into();
    }
    let glyphs = glyphs(&content, size, weight);
    if glyphs.last().is_some_and(|g| g.right > max_width) {
        let room = max_width - width("\u{2026}", size, weight);
        let end = glyphs
            .iter()
            .take_while(|g| g.right <= room)
            .last()
            .map_or(0, |g| g.end);
        content = format!("{}\u{2026}", content[..end].trim_end()).into();
    }
    txt(content, size)
        .font(figtree(weight))
        .wrapping(text::Wrapping::None)
}

pub fn line_height(px: f32) -> text::LineHeight {
    text::LineHeight::Absolute(px.into())
}

pub fn btn(
    [idle, hovered, pressed]: [Color; 3],
    [text, hovered_text, pressed_text]: [Color; 3],
    radius: f32,
) -> impl Fn(&Theme, Status) -> button::Style {
    move |_, status| {
        let (background, text_color) = match status {
            Status::Hovered => (hovered, hovered_text),
            Status::Pressed => (pressed, pressed_text),
            _ => (idle, text),
        };
        button::Style {
            text_color,
            border: Border::default().rounded(radius),
            ..button::Style::default().with_background(background)
        }
    }
}

pub fn link(color: Color) -> impl Fn(&Theme, Status) -> button::Style {
    let hover = if color == ACCENT { ACCENT_HOVER } else { TEXT };
    btn([CLEAR; 3], [color, hover, hover], 0.0)
}

pub fn track(alpha: f32) -> impl Fn(&Theme, Status) -> button::Style {
    let shades = [alpha, alpha.max(0.1), 0.3];
    btn(shades.map(tint), [TEXT; 3], 4.0)
}

pub fn solid(background: [Color; 3], text: Color) -> impl Fn(&Theme, Status) -> button::Style {
    btn(background, [text; 3], 500.0)
}

pub fn accent(theme: &Theme, status: Status) -> button::Style {
    solid([ACCENT, ACCENT_LIGHT, ACCENT_DARK], BG)(theme, status)
}

pub fn round(color: Color) -> impl Fn(&Theme, Status) -> button::Style {
    btn([color, CHIP, CHIP], [SUB, TEXT, TEXT], 500.0)
}

pub fn block<'a, M: 'a>(
    width: impl Into<Length>,
    height: impl Into<Length>,
    color: Color,
    radius: f32,
) -> Container<'a, M> {
    container(Space::new().width(width).height(height)).style(fill(color, radius))
}

pub fn square<'a, M>(content: impl Into<Element<'a, M>>, size: f32) -> Button<'a, M> {
    button(content).width(size).height(size).padding(0)
}

pub fn link_btn<'a, M: Clone + 'a>(
    content: impl Into<Element<'a, M>>,
    color: Color,
    message: M,
) -> Button<'a, M> {
    button(content)
        .padding(0)
        .style(link(color))
        .on_press(message)
}

pub fn underline<'a, M: 'a>(
    content: impl Into<Element<'a, M>>,
    left: f32,
    width: f32,
    size: f32,
) -> Element<'a, M> {
    let at = iced::padding::top((size * 1.12).round()).left(left);
    iced::widget::hover(content, container(block(width, 1, TEXT, 0.0)).padding(at))
}

pub fn ulink<'a, M: Clone + 'a>(
    content: impl Into<Cow<'a, str>>,
    max_width: f32,
    size: f32,
    weight: Weight,
    color: Color,
    message: M,
) -> Element<'a, M> {
    let content = content.into();
    let line = width(&content, size, weight).min(max_width);
    let label = ell(content, max_width, size, weight);
    underline(link_btn(label, color, message), 0.0, line, size)
}

pub fn pill_btn<'a, M: Clone + 'a>(label: impl Into<Element<'a, M>>, message: M) -> Button<'a, M> {
    let style = |theme: &Theme, status| {
        let edge = if status == Status::Active {
            FIELD
        } else {
            TEXT
        };
        button::Style {
            border: Border::default().color(edge).width(1).rounded(500),
            ..link(TEXT)(theme, status)
        }
    };
    button(label)
        .style(style)
        .padding([7, 15])
        .on_press(message)
}

pub fn chip_btn<'a, M: Clone + 'a>(label: &'a str, on: bool, message: M) -> Element<'a, M> {
    let style = match on {
        true => solid([TEXT; 3], BG),
        false => solid([CHIP, color!(0x333333), CHIP], TEXT),
    };
    let chip = button(txt(label, 14.0)).padding([6, 12]);
    chip.style(style).on_press(message).into()
}

pub fn fill(background: impl Into<Background>, radius: f32) -> impl Fn(&Theme) -> container::Style {
    let style = container::Style::default().background(background);
    move |_| style.border(Border::default().rounded(radius))
}

pub fn wash(alpha: f32) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: (alpha > 0.0).then(|| tint(alpha).into()),
        border: Border::default().rounded(4),
        ..Default::default()
    }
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
    move |_, status| {
        let focused = matches!(status, text_input::Status::Focused { .. });
        let lit = usize::from(focused || status == text_input::Status::Hovered);
        let border = Border::default().color(edge[lit]).rounded(radius);
        text_input::Style {
            background: background[lit].into(),
            border: border.width(edge_width[usize::from(focused)]),
            icon: SUB,
            placeholder: SUB,
            value: TEXT,
            selection: tint(0.3),
        }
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
    let (rail, handle) = match status {
        slider::Status::Active => (TEXT, CLEAR),
        _ => (GREEN, TEXT),
    };
    let mut style = slider::default(theme, status);
    style.rail.backgrounds = (rail.into(), TRACK.into());
    style.handle.shape = slider::HandleShape::Circle { radius: 6.0 };
    style.handle.background = handle.into();
    style
}

pub fn switch<'a, M: Clone + 'a>(on: bool, message: M) -> Button<'a, M> {
    let (side, idle, hover) = match on {
        true => (iced::Alignment::End, GREEN, ACCENT),
        false => (iced::Alignment::Start, GREY, SUB),
    };
    let knob = container(block(20, 20, TEXT, 10.0)).padding(2);
    let style = btn([idle, hover, hover], [TEXT; 3], 12.0);
    let switch = button(knob.width(42).align_x(side)).padding(0);
    switch.style(style).on_press(message)
}

pub fn pick(flat: bool) -> impl Fn(&Theme, pick_list::Status) -> pick_list::Style {
    move |_, status| {
        let hot = status != pick_list::Status::Active;
        let color = if hot { TEXT } else { SUB };
        let background = match (flat, hot) {
            (false, false) => ELEVATED,
            (false, true) => CHIP,
            (true, false) => CLEAR,
            (true, true) => tint(0.0),
        };
        pick_list::Style {
            text_color: color,
            placeholder_color: SUB,
            handle_color: color,
            background: background.into(),
            border: Border::default().rounded(if flat { 0 } else { 4 }),
        }
    }
}

pub fn pick_menu(_: &Theme) -> menu::Style {
    menu::Style {
        background: MENU.into(),
        border: Border::default().rounded(4),
        text_color: TEXT,
        selected_text_color: TEXT,
        selected_background: MENU_HOVER.into(),
        shadow: Shadow::default(),
    }
}

pub fn scroll(theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let alpha = match status {
        scrollable::Status::Active { .. } => 0.0,
        scrollable::Status::Hovered {
            is_vertical_scrollbar_hovered: false,
            ..
        } => 0.3,
        _ => 0.5,
    };
    let rail = scrollable::Rail {
        background: None,
        border: Border::default(),
        scroller: scrollable::Scroller {
            background: tint(alpha).into(),
            border: Border::default(),
        },
    };
    scrollable::Style {
        vertical_rail: rail,
        horizontal_rail: rail,
        auto_scroll: scrollable::AutoScroll {
            background: CLEAR.into(),
            border: Border::default(),
            shadow: Shadow::default(),
            icon: CLEAR,
        },
        ..scrollable::default(theme, status)
    }
}
