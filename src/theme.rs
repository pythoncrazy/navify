use std::{borrow::Cow, cell::RefCell, collections::BTreeSet, rc::Rc};

use hashbrown::{DefaultHashBuilder, HashMap};

use iced::advanced::graphics::text::{cosmic_text as ct, font_system, to_attributes};
use iced::font::Weight;
use iced::gradient::Linear;
use iced::widget::{Button, Container, Space, Text, button, container, row, slider, text};
use iced::widget::{button::Status, text_input};
use iced::{Background, Color, Element, Font, Length, Padding, Theme, border, color};

use crate::app::Message;

macro_rules! across {
    ($gap:expr; $($c:expr),*) => { iced::widget::row![$($c),*].spacing($gap).align_y(iced::Center) };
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
pub const PILL_X: f32 = 15.0;
const BASE: f32 = 0.068;
const DEEP: f32 = 0.0232;
const CHIP_TEXT: f32 = 14.0;
const CHIP_X: f32 = 12.0;
const CHIP_H: f32 = 32.0;
const CHIP_GAP: f32 = 8.0;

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

type LevelRow = ([u32; 6], Color);
const NO_LEVELS: ([LevelRow; 16], usize) = ([([u32::MAX; 6], CLEAR); 16], 0);
thread_local!(static LEVELS: RefCell<([LevelRow; 16], usize)> = const { RefCell::new(NO_LEVELS) });

fn level(color: Color, max_luma: f32, chroma: f32) -> Color {
    let key = [color.r, color.g, color.b, color.a, max_luma, chroma].map(f32::to_bits);
    let hit = LEVELS.with_borrow(|(r, _)| r.iter().find_map(|&(k, v)| (k == key).then_some(v)));
    if let Some(hit) = hit {
        return hit;
    }
    let luma =
        |c: Color| c.r.powf(2.4) * 0.2126729 + c.g.powf(2.4) * 0.7151522 + c.b.powf(2.4) * 0.072175;
    let out = if chroma == 1.0 && luma(color) <= max_luma {
        color
    } else {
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
                let ok = rgb == clipped || (x - l).hypot(y - a).hypot(z - b) < 0.02;
                (clipped, ok)
            };
            let [r, g, b] = match with_chroma(1.0) {
                (whole, true) => whole,
                _ => with_chroma(bisect(12, (0.0, 1.0), |k| with_chroma(k).1).0).0,
            };
            Color::from_linear_rgba(r, g, b, 1.0)
        };
        with_lightness(bisect(16, (0.0, 1.0), |l| luma(with_lightness(l)) <= max_luma).0)
    };
    LEVELS.with_borrow_mut(|(r, i)| (r[*i], *i) = ((key, out), (*i + 1) % 16));
    out
}

fn bisect(steps: u32, range: (f32, f32), raise: impl Fn(f32) -> bool) -> (f32, f32) {
    (0..steps).fold(range, |(lo, hi), _| {
        let mid = (lo + hi) / 2.0;
        either(raise(mid), (mid, hi), (lo, mid))
    })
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
    let g = [[icon::SAVE, icon::SAVED], [icon::SAVE_BIG, icon::SAVED_BIG]];
    icon(g[usize::from(size > 16.0)][usize::from(on)], size).color_maybe(on.then_some(ACCENT))
}

macro_rules! icons {
    ($($name:ident $glyph:literal)*) => { $(pub const $name: char = $glyph;)* };
}

pub mod fill {
    icons! { HEART '\u{e2a8}'  CARET '\u{e136}'  CARET_UP '\u{e13c}'  PIN '\u{e3e2}' }
}

pub mod icon {
    icons! {
        SHUFFLE '\u{f000}' REPEAT '\u{f003}' REPEAT1 '\u{f004}' SAVE '\u{f017}' SAVED '\u{f01f}'
        HOME '\u{f00e}' SEARCH '\u{f010}' FULL '\u{f00c}' DEVICE '\u{f007}' LAPTOP '\u{e1d8}'
        WINDOW '\u{f00d}' LIBRARY '\u{f015}' SIDE '\u{e12a}' EXTERNAL '\u{e5a4}' PIN '\u{e259}'
        QUEUE '\u{e2e0}' EQ '\u{e55a}' LYRICS '\u{f005}' VOL2 '\u{f008}' VOL1 '\u{f009}'
        MUTE '\u{f00a}' PLAY '\u{f01d}' PLUS '\u{f016}' SETTINGS '\u{e154}' MUSIC '\u{e122}'
        ALBUM '\u{e494}' RADIO '\u{e142}' LEFT '\u{f013}' RIGHT '\u{f014}' X '\u{e1b2}'
        CHECK '\u{e06c}' DOTS '\u{f01c}' CLOCK '\u{f01b}' LISTPLUS '\u{e23f}' USER '\u{e19f}'
        USERPLUS '\u{e1a2}' STAR '\u{e176}' FOLDER '\u{e0d7}' PENCIL '\u{e1f9}' LIST '\u{f01a}'
        GRID '\u{e0ff}' GRID9 '\u{e3b1}' DOWN '\u{e06d}' INFO '\u{e0f9}' GLOBE '\u{e0e8}'
        LOCK '\u{e10b}' MINUS '\u{e07e}' COMPACT '\u{e115}' ARROW_DOWN '\u{e042}'
        ARROW_UP '\u{e04a}' BROWSE '\u{f011}' PAUSE '\u{f01e}' PREV '\u{f001}' NEXT '\u{f002}'
        HOME_ON '\u{f00f}' BROWSE_ON '\u{f012}' SAVE_BIG '\u{f018}' SAVED_BIG '\u{f020}'
        SHUFFLE_BIG '\u{f019}' LINES '\u{f006}' CARET_RIGHT '\u{f021}'
        NOW_PLAYING '\u{e431}'
    }
}

#[derive(Clone, Copy)]
struct Glyph(f32, u32);
const MEMO: usize = 1024;
type Shaped = (
    DefaultHashBuilder,
    [HashMap<u64, Rc<[Glyph]>>; 2],
    Option<ct::Buffer>,
    BTreeSet<ct::fontdb::ID>,
);
thread_local!(static SHAPED: RefCell<Shaped> = RefCell::default());

pub(crate) fn trim_shaped() {
    SHAPED.with_borrow_mut(|(_, maps, buf, _)| (*maps, *buf) = Default::default());
}

pub(crate) fn system_fonts_in_use() -> Vec<String> {
    use ct::fontdb::Source::{Binary, File, SharedFile};
    let mut fonts = font_system().write().expect("font system");
    let db = fonts.raw().db();
    let path = |&id: &ct::fontdb::ID| match &db.face(id)?.source {
        File(path) | SharedFile(path, _) => path.to_str().map(str::to_string),
        Binary(_) => None,
    };
    let mut paths: Vec<_> = SHAPED.with_borrow(|shaped| shaped.3.iter().filter_map(path).collect());
    paths.dedup();
    paths
}

fn glyphs(content: &str, size: f32, weight: Weight) -> Rc<[Glyph]> {
    if content.is_empty() {
        return Rc::default();
    }
    fn merge(iter: impl ExactSizeIterator<Item = (usize, f32)>) -> Rc<[Glyph]> {
        let (mut out, mut right) = (Vec::<Glyph>::with_capacity(iter.len()), 0.0);
        for (end, w) in iter {
            right += w;
            match out.last_mut().filter(|g| g.1 == end as u32) {
                Some(last) => last.0 = right,
                None => out.push(Glyph(right, end as u32)),
            }
        }
        out.into()
    }
    use std::hash::BuildHasher;
    let shape = |buf: &mut Option<ct::Buffer>, used: &mut BTreeSet<ct::fontdb::ID>| {
        static LOADED: std::sync::Once = std::sync::Once::new();
        let mut fonts = font_system().write().expect("font system");
        LOADED.call_once(|| FONTS.into_iter().for_each(|f| fonts.load_font(f.into())));
        let (fonts, metrics) = (fonts.raw(), ct::Metrics::new(size, size * LINE));
        let buffer = buf.get_or_insert_with(|| ct::Buffer::new_empty(metrics));
        buffer.lines.clear();
        buffer.set_metrics(fonts, metrics);
        let style = to_attributes(figtree(weight));
        buffer.set_text(fonts, content, &style, ct::Shaping::Advanced, None);
        let shown = buffer.layout_runs().flat_map(|run| run.glyphs);
        used.extend(shown.filter(|g| g.glyph_id != 0).map(|g| g.font_id));
        let mut runs = buffer.layout_runs();
        if let (Some(run), None) = (runs.next(), runs.next())
            && run.line_i == 0
            && run.glyphs.is_sorted_by_key(|g| g.end)
        {
            return merge(run.glyphs.iter().map(|g| (g.end, g.w)));
        }
        let lines = ct::LineIter::new(content).map(|l| l.0.start);
        let starts: Vec<_> = lines.chain([content.len()]).collect();
        let runs = buffer.layout_runs().map(|r| (starts[r.line_i], r.glyphs));
        let flat = runs.flat_map(|(at, gs)| gs.iter().map(move |g| (at + g.end, g.w)));
        let mut glyphs: Vec<_> = flat.collect();
        glyphs.sort_by_key(|g| g.0);
        merge(glyphs.into_iter())
    };
    SHAPED.with_borrow_mut(|(hash, [new, old], buf, used)| {
        let key = hash.hash_one((content, size.to_bits(), weight));
        if let Some(hit) = new.get(&key) {
            return hit.clone();
        }
        if new.len() >= MEMO {
            std::mem::swap(new, old);
            new.clear();
        }
        let glyphs = old.remove(&key).unwrap_or_else(|| shape(buf, used));
        new.insert(key, glyphs.clone());
        glyphs
    })
}

pub fn width(content: &str, size: f32, weight: Weight) -> f32 {
    glyphs(content, size, weight).last().map_or(0.0, |g| g.0)
}

const ASCII_W: [u8; 95] = [
    62, 82, 125, 159, 141, 210, 163, 72, 103, 103, 124, 161, 72, 105, 72, 119, 164, 108, 150, 142,
    162, 147, 149, 144, 154, 149, 87, 87, 161, 161, 161, 131, 249, 188, 154, 183, 178, 149, 142,
    191, 188, 77, 147, 180, 139, 218, 194, 200, 157, 200, 169, 154, 154, 177, 188, 253, 185, 172,
    161, 91, 119, 91, 153, 110, 76, 137, 152, 138, 152, 142, 104, 154, 146, 73, 78, 147, 68, 223,
    145, 146, 153, 152, 105, 123, 107, 145, 148, 221, 149, 156, 123, 101, 65, 101, 190,
];

pub(crate) fn fits_ascii(s: &str, max: f32, size: f32) -> bool {
    let mut sum = 0u32;
    for b in s.bytes() {
        let Some(&w) = b.checked_sub(0x20).and_then(|i| ASCII_W.get(i as usize)) else {
            return false;
        };
        sum = sum.saturating_add(u32::from(w));
    }
    sum as f32 * (size / 250.0) <= max
}

fn word_spans<'a>(content: &'a str, glyphs: &'a [Glyph]) -> impl Iterator<Item = (f32, f32)> + 'a {
    let blank = move |g: &Glyph| content[..g.1 as usize].ends_with(char::is_whitespace);
    glyphs.split_inclusive(blank).scan(0.0, move |left, word| {
        let right = word.iter().rfind(|g| !blank(g)).map_or(*left, |g| g.0);
        Some((std::mem::replace(left, word.last()?.0), right))
    })
}

fn wrap_count(words: impl Iterator<Item = (f32, f32)>, width: f32) -> usize {
    let step = |(n, s), (l, r)| either(r - s > width, (n + 1, l), (n, s));
    words.fold((1, 0.0), step).0
}

pub fn balance(content: &str, max_width: f32, size: f32, weight: Weight) -> f32 {
    let max_width = max_width.max(0.0);
    let glyphs = glyphs(content, size, weight);
    let total = glyphs.last().map_or(0.0, |g| g.0);
    if total <= max_width && !content.ends_with(char::is_whitespace) {
        return total.ceil() + 1.0;
    }
    let words: Vec<_> = word_spans(content, &glyphs).collect();
    let lines = |width| wrap_count(words.iter().copied(), width);
    let most = lines(max_width);
    let max_w = words.iter().map(|(l, r)| r - l).fold(0.0, f32::max);
    let w = bisect(12, (max_w.min(max_width), max_width), |w| lines(w) > most).1;
    w.ceil() + 1.0
}

pub fn wrapped_lines(content: &str, max_width: f32, size: f32, weight: Weight) -> usize {
    let glyphs = glyphs(content, size, weight);
    match max_width > 0.0 && glyphs.last().is_some_and(|g| g.0 > max_width) {
        true => wrap_count(word_spans(content, &glyphs), max_width),
        false => 1,
    }
}

pub fn ell_fit<'a>(s: impl Into<Cow<'a, str>>, max: f32, size: f32, w: Weight) -> (Text<'a>, f32) {
    const BREAKS: [char; 5] = ['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}'];
    let max = max.max(0.0);
    let mut content = s.into();
    if content.contains(BREAKS) {
        content = content.replace(BREAKS, " ").into();
    }
    let glyphs = glyphs(&content, size, w);
    let full = glyphs.last().map_or(0.0, |g| g.0);
    if full > max {
        let mut end = glyphs.partition_point(|g| g.0 <= max - width("\u{2026}", size, w));
        let cut_at = |n: usize| {
            let cut = n.checked_sub(1).map_or(0, |i| glyphs[i].1 as usize);
            format!("{}\u{2026}", content[..cut].trim_end())
        };
        let mut shown = cut_at(end);
        while !content.is_ascii() && end > 0 && width(&shown, size, w) > max {
            end -= 1;
            shown = cut_at(end);
        }
        content = shown.into();
    }
    let label = txt(content, size).font(figtree(w));
    (label.wrapping(text::Wrapping::None), full.min(max))
}

pub fn ell<'a>(text: impl Into<Cow<'a, str>>, max: f32, size: f32, weight: Weight) -> Text<'a> {
    let content = text.into();
    if fits_ascii(&content, max, size) {
        let t = txt(content, size).font(figtree(weight));
        return t.wrapping(text::Wrapping::None);
    }
    ell_fit(content, max, size, weight).0
}

pub fn line_height(px: f32) -> text::LineHeight {
    text::LineHeight::Absolute(px.into())
}

type Shades = [Color; 3];

pub fn btn(shades: Shades, text: Shades, radius: f32) -> impl Fn(&Theme, Status) -> button::Style {
    move |_, status| {
        let n = usize::from(status == Status::Hovered) + 2 * usize::from(status == Status::Pressed);
        let mut style = button::Style::default().with_background(shades[n]);
        (style.text_color, style.border) = (text[n], border::rounded(radius));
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
    let shades = [ACCENT, color!(0x1fdf64), ACCENT_DARK];
    solid(shades.map(|c| c.scale_alpha(alpha)), BG)
}

pub fn block<'a>(
    w: impl Into<Length>,
    h: impl Into<Length>,
    c: Color,
    r: f32,
) -> Container<'a, Message> {
    container(Space::new().width(w).height(h)).style(fill(c, r))
}

pub fn press<'a>(
    c: impl Into<El<'a>>,
    p: impl Into<Padding>,
    s: impl Fn(&Theme, Status) -> button::Style + 'a,
    m: impl Into<Option<Message>>,
) -> Btn<'a> {
    button(c).padding(p).style(s).on_press_maybe(m.into())
}

pub fn square<'a>(
    c: impl Into<El<'a>>,
    sz: f32,
    s: impl Fn(&Theme, Status) -> button::Style + 'a,
    m: impl Into<Option<Message>>,
) -> Btn<'a> {
    press(c, 0, s, m).width(sz).height(sz)
}

pub fn link_btn<'a>(content: impl Into<El<'a>>, color: Color, message: Message) -> Btn<'a> {
    press(content, 0, link(color), message)
}

pub fn underline<'a>(c: impl Into<El<'a>>, left: f32, w: impl Into<Length>, size: f32) -> El<'a> {
    let at = iced::padding::top((size * 1.12).round()).left(left);
    iced::widget::hover(c, container(block(w, 1, TEXT, 0.0)).padding(at))
}

pub fn ulink<'a>(
    content: impl Into<Cow<'a, str>>,
    max: f32,
    size: f32,
    weight: Weight,
    color: Color,
    message: Message,
) -> El<'a> {
    let content = content.into();
    let (label, line) = if fits_ascii(&content, max, size) {
        let label = txt(content, size).font(figtree(weight));
        (label.wrapping(text::Wrapping::None), Length::Fill)
    } else {
        let (label, line) = ell_fit(content, max, size, weight);
        (label, Length::Fixed(line))
    };
    underline(link_btn(label, color, message), 0.0, line, size)
}

pub fn pill_btn<'a>(label: impl Into<El<'a>>, message: impl Into<Option<Message>>) -> Btn<'a> {
    let style = |theme: &Theme, status| {
        let mut style = link(TEXT)(theme, status);
        let edge = either(status == Status::Active, FIELD, TEXT);
        style.border = border::rounded(500).color(edge).width(1);
        style
    };
    press(label, [7.0, PILL_X], style, message)
}

pub fn chip_btn(label: &str, on: bool, message: Message) -> El<'_> {
    let shades = either(on, [TEXT; 3], [CHIP, color!(0x333333), CHIP]);
    let style = solid(shades, either(on, BG, TEXT));
    let label = container(txt(label, CHIP_TEXT)).center_y(CHIP_H);
    press(label, [0.0, CHIP_X], style, message).into()
}

pub fn chips<'a>(chips: impl IntoIterator<Item = El<'a>>) -> Container<'a, Message> {
    let chips = row(chips).spacing(CHIP_GAP).wrap();
    container(chips.vertical_spacing(CHIP_GAP))
}

pub fn chips_wrap_h(labels: &[&str], room: f32) -> f32 {
    let flow = |(lines, x): (f32, f32), label: &&str| {
        let chip = width(label, CHIP_TEXT, Weight::Medium) + 2.0 * CHIP_X;
        let next = x + CHIP_GAP + chip;
        either(x >= 0.0 && next > room, (lines + 1.0, chip), (lines, next))
    };
    let lines = labels.iter().fold((1.0, -CHIP_GAP), flow).0;
    (lines - 1.0) * (CHIP_H + CHIP_GAP)
}

pub fn bordered(
    bg: impl Into<Background>,
    r: impl Into<border::Radius>,
    color: Color,
    width: f32,
) -> impl Fn(&Theme) -> container::Style {
    let edge = border::rounded(r).color(color).width(width);
    let style = container::Style::default().background(bg).border(edge);
    move |_| style
}

pub fn fill(
    bg: impl Into<Background>,
    r: impl Into<border::Radius>,
) -> impl Fn(&Theme) -> container::Style {
    bordered(bg, r, CLEAR, 0.0)
}

pub fn gradient(angle: f32, start: Color, end: Color) -> Linear {
    Linear::new(angle).add_stop(0.0, start).add_stop(1.0, end)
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
    bg: [Color; 2],
    edge: [Color; 2],
    w: [f32; 2],
    r: f32,
) -> impl Fn(&Theme, text_input::Status) -> text_input::Style {
    move |theme, status| {
        let focused = matches!(status, text_input::Status::Focused { .. });
        let lit = usize::from(focused || status == text_input::Status::Hovered);
        let border = border::rounded(r).color(edge[lit]);
        let mut s = text_input::default(theme, status);
        s.border = border.width(w[usize::from(focused)]);
        (s.background, s.selection) = (bg[lit].into(), tint(0.3));
        (s.icon, s.placeholder, s.value) = (SUB, SUB, TEXT);
        s
    }
}

pub fn seek(theme: &Theme, status: slider::Status) -> slider::Style {
    let idle = status == slider::Status::Active;
    let mut s = slider::default(theme, status);
    s.rail.backgrounds = (either(idle, TEXT, GREEN).into(), TRACK.into());
    s.handle.shape = slider::HandleShape::Circle { radius: 6.0 };
    s.handle.background = either(idle, CLEAR, TEXT).into();
    s
}

pub fn switch<'a>(on: bool, message: Message) -> Btn<'a> {
    let side = either(on, iced::Alignment::End, iced::Alignment::Start);
    let (idle, hover) = either(on, (GREEN, ACCENT), (GREY, SUB));
    let knob = container(block(20, 20, TEXT, 10.0)).padding(2);
    let style = btn([idle, hover, hover], [TEXT; 3], 12.0);
    press(knob.width(42).align_x(side), 0, style, message)
}
