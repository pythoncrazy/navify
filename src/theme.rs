use std::{cell::RefCell, collections::HashMap, rc::Rc};

use iced::font::Weight;
use iced::widget::button::{Status, Style as BtnStyle};
use iced::widget::{Space, button, container, pick_list, scrollable, slider, text, text_input};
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
pub const TRACK: Color = color!(0x4d4d4d);
pub const FIELD: Color = color!(0x727272);
pub const ERR: Color = color!(0xf3727f);
pub const RED: Color = color!(0xed2c3f);
pub const CLEAR: Color = Color::TRANSPARENT;
pub const LUCIDE: Font = Font::with_name("lucide");

pub type Txt<'a> = text::Text<'a, Theme, iced::Renderer>;
pub type Btn<'a, M> = button::Button<'a, M, Theme, iced::Renderer>;

pub fn tint(alpha: f32) -> Color {
    Color::WHITE.scale_alpha(alpha)
}

pub fn dim(c: Color, k: f32) -> Color {
    Color::from_rgb(c.r * k, c.g * k, c.b * k)
}

pub const HEAD: f32 = 0.2927;
pub const DEEP: f32 = 0.0238;

fn level(c: Color, y: f32, chroma: f32) -> Color {
    let luma = |c: &Color| {
        let part = [(c.r, 0.2126729), (c.g, 0.7151522), (c.b, 0.072175)];
        part.map(|(v, k)| v.powf(2.4) * k).iter().sum::<f32>()
    };
    if chroma == 1.0 && luma(&c) <= y {
        return c;
    }
    let mul = |m: [[f32; 3]; 3], v: [f32; 3]| m.map(|r| r[0] * v[0] + r[1] * v[1] + r[2] * v[2]);
    let [r, g, b, _] = c.into_linear();
    let lms = mul(
        [
            [0.41222146, 0.53633255, 0.051445995],
            [0.2119035, 0.6806995, 0.10739696],
            [0.08830246, 0.28171884, 0.6299787],
        ],
        [r, g, b],
    );
    let [_, a, b] = mul(
        [
            [0.21045426, 0.7936178, -0.004072047],
            [1.9779985, -2.4285922, 0.4505937],
            [0.025904037, 0.78277177, -0.80867577],
        ],
        lms.map(f32::cbrt),
    );
    let (a, b) = (a * chroma, b * chroma);
    let at = |l: f32| {
        let lms = [
            l + 0.39633778 * a + 0.21580376 * b,
            l - 0.105561346 * a - 0.06385417 * b,
            l - 0.08948418 * a - 1.2914855 * b,
        ];
        let [r, g, b] = mul(
            [
                [4.0767417, -3.3077116, 0.23096993],
                [-1.268438, 2.6097574, -0.34131938],
                [-0.0041960863, -0.7034186, 1.7076147],
            ],
            lms.map(|v| v.powi(3)),
        )
        .map(|v| v.clamp(0.0, 1.0));
        Color::from_linear_rgba(r, g, b, 1.0)
    };
    let cut = |(lo, hi), _| match (lo + hi) / 2.0 {
        l if luma(&at(l)) > y => (lo, l),
        l => (l, hi),
    };
    at((0..16).fold((-1.0, 1.0), cut).0)
}

pub fn limit(c: Color, y: f32) -> Color {
    level(c, y, 1.0)
}

pub fn pale(c: Color) -> Color {
    level(c, 0.595, 0.82)
}

pub fn fw(weight: Weight) -> Font {
    Font {
        weight,
        ..Font::with_name("Figtree")
    }
}

pub fn txt<'a>(t: impl text::IntoFragment<'a>, size: f32) -> Txt<'a> {
    text(t).size(size).font(fw(Weight::Medium))
}

pub fn bold<'a>(t: impl text::IntoFragment<'a>, size: f32) -> Txt<'a> {
    txt(t, size).font(fw(Weight::Bold))
}

pub fn sub<'a>(t: impl text::IntoFragment<'a>, size: f32) -> Txt<'a> {
    txt(t, size).font(fw(Weight::Normal)).color(SUB)
}

pub fn icon<'a>(c: char, size: f32) -> Txt<'a> {
    text(c).font(LUCIDE).size(size)
}

pub fn filled<'a>(c: char, size: f32) -> Txt<'a> {
    text(c).font(Font::with_name("Phosphor-Fill")).size(size)
}

pub fn saved<'a>(on: bool, size: f32) -> Txt<'a> {
    let big = size > 16.0;
    match on {
        true => icon([icon::SAVED, icon::SAVED_BIG][usize::from(big)], size).color(ACCENT),
        false => icon([icon::SAVE, icon::SAVE_BIG][usize::from(big)], size),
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

fn glyphs(s: &str, size: f32, w: Weight) -> Rc<[(f32, usize)]> {
    use iced::advanced::graphics::text::{cosmic_text as ct, font_system, to_attributes};
    use std::hash::{DefaultHasher, Hash, Hasher};
    type Memo = HashMap<u64, Rc<[(f32, usize)]>>;
    thread_local!(static MEMO: RefCell<Memo> = RefCell::default());
    MEMO.with_borrow_mut(|m| {
        if m.len() > 8192 {
            m.clear();
        }
        let mut h = DefaultHasher::new();
        (s, size.to_bits(), w).hash(&mut h);
        let shape = || {
            let mut fs = font_system().write().expect("font system");
            let fs = fs.raw();
            let mut b = ct::Buffer::new(fs, ct::Metrics::new(size, size * 1.3));
            b.set_text(fs, s, &to_attributes(fw(w)), ct::Shaping::Advanced, None);
            let end = |g: &ct::LayoutGlyph| (g.end, g.w);
            let mut g: Vec<_> = b
                .layout_runs()
                .flat_map(|r| r.glyphs.iter().map(end))
                .collect();
            g.sort_by_key(|g| g.0);
            let sum = |x: &mut f32, (end, w): (usize, f32)| {
                *x += w;
                Some((*x, end))
            };
            g.into_iter().scan(0.0, sum).collect()
        };
        m.entry(h.finish()).or_insert_with(shape).clone()
    })
}

pub fn width(s: &str, size: f32, w: Weight) -> f32 {
    glyphs(s, size, w).last().map_or(0.0, |g| g.0)
}

pub fn balance(s: &str, px: f32, size: f32, w: Weight) -> f32 {
    let g = glyphs(s, size, w);
    let blank = |g: &(f32, usize)| s[..g.1].ends_with(char::is_whitespace);
    let words: Vec<_> = g
        .split_inclusive(blank)
        .scan(0.0, |x, word| {
            let end = word.iter().rfind(|g| !blank(g)).map_or(*x, |g| g.0);
            Some((std::mem::replace(x, word.last()?.0), end))
        })
        .collect();
    let lines = |px: f32| {
        let cut = |(n, from): (u32, f32), &(x, end): &(f32, f32)| match end - from > px {
            true => (n + 1, x),
            false => (n, from),
        };
        words.iter().fold((1, 0.0), cut).0
    };
    let (most, wide) = (lines(px), |m: &(f32, f32)| m.1 - m.0);
    let least = words.iter().map(wide).fold(0.0, f32::max).min(px);
    let cut = |(lo, hi), _| match (lo + hi) / 2.0 {
        m if lines(m) > most => (m, hi),
        m => (lo, m),
    };
    (0..12).fold((least, px), cut).1.ceil() + 1.0
}

pub fn ell<'a>(s: impl Into<std::borrow::Cow<'a, str>>, px: f32, size: f32, w: Weight) -> Txt<'a> {
    let (s, breaks) = (s.into(), ['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}']);
    let mut s = match s.contains(breaks) {
        true => s.replace(breaks, " ").into(),
        false => s,
    };
    let g = glyphs(&s, size, w);
    if g.last().is_some_and(|g| g.0 > px) {
        let room = px - width("\u{2026}", size, w);
        let end = g.iter().take_while(|g| g.0 <= room).last();
        let end = end.map_or(0, |g| g.1);
        s = format!("{}\u{2026}", s[..end].trim_end()).into();
    }
    txt(s, size).font(fw(w)).wrapping(text::Wrapping::None)
}

pub fn btn(bg: [Color; 3], fg: [Color; 3], r: f32) -> impl Fn(&Theme, Status) -> BtnStyle {
    move |_, s| {
        let i = usize::from(s == Status::Hovered) + 2 * usize::from(s == Status::Pressed);
        let mut b = BtnStyle::default().with_background(bg[i]);
        (b.text_color, b.border) = (fg[i], Border::default().rounded(r));
        b
    }
}

pub fn link(c: Color) -> impl Fn(&Theme, Status) -> BtnStyle {
    let h = if c == ACCENT { color!(0x3be477) } else { TEXT };
    btn([CLEAR; 3], [c, h, h], 0.0)
}

pub fn track(a: f32) -> impl Fn(&Theme, Status) -> BtnStyle {
    btn([tint(a), tint(a.max(0.1)), tint(0.3)], [TEXT; 3], 4.0)
}

pub fn block<'a, M: 'a>(
    w: impl Into<Length>,
    h: impl Into<Length>,
    c: Color,
    r: f32,
) -> container::Container<'a, M> {
    container(Space::new().width(w).height(h)).style(fill(c, r))
}

pub fn solid(c: [Color; 3], fg: Color) -> impl Fn(&Theme, Status) -> BtnStyle {
    btn(c, [fg; 3], 500.0)
}

pub fn accent(t: &Theme, s: Status) -> BtnStyle {
    solid([ACCENT, color!(0x1fdf64), color!(0x1abc54)], BG)(t, s)
}

pub fn round(c: Color) -> impl Fn(&Theme, Status) -> BtnStyle {
    btn([c, CHIP, CHIP], [SUB, TEXT, TEXT], 500.0)
}

pub fn sq<'a, M>(c: impl Into<Element<'a, M>>, px: f32) -> Btn<'a, M> {
    button(c).width(px).height(px).padding(0)
}

pub fn link_btn<'a, M: Clone + 'a>(c: impl Into<Element<'a, M>>, fg: Color, m: M) -> Btn<'a, M> {
    button(c).padding(0).style(link(fg)).on_press(m)
}

pub fn underline<'a, M: 'a>(
    base: impl Into<Element<'a, M>>,
    x: f32,
    w: f32,
    size: f32,
) -> Element<'a, M> {
    let pad = iced::Padding::new(0.0).top((size * 1.12).round()).left(x);
    iced::widget::hover(base, container(block(w, 1, TEXT, 0.0)).padding(pad))
}

pub fn ulink<'a, M: Clone + 'a>(
    s: impl Into<std::borrow::Cow<'a, str>>,
    px: f32,
    size: f32,
    w: Weight,
    fg: Color,
    m: M,
) -> Element<'a, M> {
    let s = s.into();
    let line = width(&s, size, w).min(px);
    underline(link_btn(ell(s, px, size, w), fg, m), 0.0, line, size)
}

pub fn pill_btn<'a, M: Clone + 'a>(label: impl Into<Element<'a, M>>, m: M) -> Btn<'a, M> {
    let style = |t: &Theme, s| {
        let edge = if s == Status::Active { FIELD } else { TEXT };
        let mut b = link(TEXT)(t, s);
        b.border = Border::default().color(edge).width(1).rounded(500);
        b
    };
    button(label).style(style).padding([7, 15]).on_press(m)
}

pub fn chip_btn<'a, M: Clone + 'a>(label: &'a str, on: bool, m: M) -> Element<'a, M> {
    let bg = [[CHIP, color!(0x333333), CHIP], [TEXT; 3]][usize::from(on)];
    let style = solid(bg, if on { BG } else { TEXT });
    let b = button(txt(label, 14.0)).on_press(m);
    b.style(style).padding([6, 12]).into()
}

pub fn fill(c: impl Into<Background>, r: f32) -> impl Fn(&Theme) -> container::Style {
    let s = container::Style::default().background(c);
    move |_| s.border(Border::default().rounded(r))
}

pub fn wash(a: f32) -> impl Fn(&Theme) -> container::Style {
    let mut s = container::Style::default().border(Border::default().rounded(4));
    s.background = (a > 0.0).then(|| tint(a).into());
    move |_| s
}

pub fn hue(n: usize) -> Color {
    const P: [u32; 12] = [
        0xdc148c, 0x006450, 0x8400e7, 0x1e3264, 0xe8115b, 0x27856a, 0x477d95, 0xe13300, 0xba5d07,
        0x8d67ab, 0x509bf5, 0x148a08,
    ];
    let [_, r, g, b] = P[n % P.len()].to_be_bytes();
    Color::from_rgb8(r, g, b)
}

pub fn input(
    bg: [Color; 2],
    edge: [Color; 2],
    w: [f32; 2],
    r: f32,
) -> impl Fn(&Theme, text_input::Status) -> text_input::Style {
    move |t, s| {
        let focus = matches!(s, text_input::Status::Focused { .. });
        let hot = usize::from(focus || s == text_input::Status::Hovered);
        let border = Border::default().color(edge[hot]).rounded(r);
        let mut st = text_input::default(t, s);
        (st.background, st.border) = (bg[hot].into(), border.width(w[focus as usize]));
        (st.icon, st.placeholder, st.value, st.selection) = (SUB, SUB, TEXT, tint(0.3));
        st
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

pub fn seek(t: &Theme, s: slider::Status) -> slider::Style {
    let hot = s != slider::Status::Active;
    let mut st = slider::default(t, s);
    st.rail.backgrounds = (if hot { GREEN } else { TEXT }.into(), TRACK.into());
    st.handle.shape = slider::HandleShape::Circle { radius: 6.0 };
    st.handle.background = if hot { TEXT } else { CLEAR }.into();
    st
}

pub fn switch<'a, M: Clone + 'a>(on: bool, m: M) -> Btn<'a, M> {
    let x = [iced::Alignment::Start, iced::Alignment::End][usize::from(on)];
    let track = container(block(20, 20, TEXT, 10.0))
        .padding(2)
        .width(42)
        .align_x(x);
    let [a, h] = [[color!(0x535353), SUB], [GREEN, ACCENT]][usize::from(on)];
    let b = button(track).padding(0).on_press(m);
    b.style(btn([a, h, h], [TEXT; 3], 12.0))
}

pub fn pick(flat: bool) -> impl Fn(&Theme, pick_list::Status) -> pick_list::Style {
    move |t, s| {
        let hot = s != pick_list::Status::Active;
        let fg = if hot { TEXT } else { SUB };
        let bg = [[ELEVATED, CHIP], [CLEAR, tint(0.0)]][flat as usize][hot as usize];
        let mut st = pick_list::default(t, s);
        (st.text_color, st.placeholder_color) = (fg, SUB);
        (st.handle_color, st.background) = (fg, bg.into());
        st.border = Border::default().rounded(if flat { 0 } else { 4 });
        st
    }
}

pub fn pick_menu(t: &Theme) -> iced::overlay::menu::Style {
    let mut st = iced::overlay::menu::default(t);
    (st.background, st.border) = (MENU.into(), Border::default().rounded(4));
    (st.text_color, st.selected_text_color) = (TEXT, TEXT);
    st.selected_background = MENU_HOVER.into();
    st
}

pub fn scroll(t: &Theme, s: scrollable::Status) -> scrollable::Style {
    let a = match s {
        scrollable::Status::Active { .. } => 0.0,
        scrollable::Status::Hovered {
            is_vertical_scrollbar_hovered: false,
            ..
        } => 0.3,
        _ => 0.5,
    };
    let mut st = scrollable::default(t, s);
    for r in [&mut st.vertical_rail, &mut st.horizontal_rail] {
        (r.background, r.border) = (None, Border::default());
        (r.scroller.background, r.scroller.border) = (tint(a).into(), Border::default());
    }
    (st.auto_scroll.background, st.auto_scroll.icon) = (CLEAR.into(), CLEAR);
    (st.auto_scroll.border, st.auto_scroll.shadow) = (Border::default(), Shadow::default());
    st
}
