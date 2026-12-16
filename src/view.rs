use self::wrap::{Mode, Wrap};
use iced::font::Weight::{Black, Bold, Medium, Normal};
use iced::mouse::{Interaction, ScrollDelta};
use iced::widget::tooltip::Position::{Bottom, Left, Right, Top};
use iced::widget::{
    Column, Row, Scrollable, Space, button, column, container, hover, image, mouse_area, row,
    scrollable, slider, stack, text, text_editor, text_input, tooltip,
};
use iced::{Background, Border, Center, Color, Element, Fill, FillPortion, color, padding};
use std::borrow::Cow;

use crate::api::{Artist, Playlist, Song};
use crate::app::{App, Lib, MenuKind, Message, act, contains, set, task};
use crate::pages;
use crate::theme::{
    self, ACCENT, BG, Btn, CHIP, ELEVATED, SUB, TEXT, Txt, bold, fill, icon as i, sub, txt,
};

pub const SCROLL: &str = "main-scroll";
pub const SONGS_BG: Color = color!(0x006450);
pub type El<'a> = Element<'a, Message>;

static CAPS: std::sync::LazyLock<[image::Handle; 4]> = std::sync::LazyLock::new(|| {
    [(0, 0), (15, 0), (0, 15), (15, 15)].map(|(fx, fy)| {
        let px = (0..256).flat_map(|i: u32| {
            let (x, y) = ((i % 16).abs_diff(fx) as f32, (i / 16).abs_diff(fy) as f32);
            let d = |a: f32, s: u32| 15.875 - a - s as f32 / 4.0;
            let out = (0..16).filter(|s| d(x, s % 4).hypot(d(y, s / 4)) > 16.0);
            [0, 0, 0, (out.count() * 255 / 16) as u8]
        });
        image::Handle::from_rgba(16, 16, px.collect::<Vec<u8>>())
    })
});

static GLOW: std::sync::LazyLock<image::Handle> = std::sync::LazyLock::new(|| {
    let erf = |x: f32| {
        let (x2, a) = (x * x, 0.147);
        x.signum() * (1.0 - (-x2 * (1.2732 + a * x2) / (1.0 + a * x2)).exp()).sqrt()
    };
    let soft = |d: f32| (erf((116.0 - d) / 42.43) + erf((116.0 + d) / 42.43)) / 2.0;
    let px = (0..352 * 352).flat_map(|i: u32| {
        let [x, y] = [i % 352, i / 352].map(|v| v as f32 - 175.5);
        let a = f32::from(x.abs().max(y.abs()) > 115.0) * 127.5 * soft(x) * soft(y - 4.0);
        [0, 0, 0, a.round() as u8]
    });
    image::Handle::from_rgba(352, 352, px.collect::<Vec<u8>>())
});

pub fn btn<'a>(c: impl Into<El<'a>>, msg: Message) -> Btn<'a, Message> {
    theme::link_btn(c, TEXT, msg)
}

pub fn go(kind: &str, id: &str) -> Message {
    match id.is_empty() {
        true => Message::Noop,
        false => Message::Nav(format!("{kind}:{id}")),
    }
}

pub fn icon_btn<'a>(c: char, size: f32, msg: Message) -> Btn<'a, Message> {
    let b = theme::sq(i(c, size).center(), size * 2.0);
    b.on_press(msg).style(theme::link(SUB))
}

pub fn tool_btn<'a>(glyph: Txt<'a>, msg: Message) -> Btn<'a, Message> {
    let b = theme::sq(glyph.center(), 32.0);
    b.on_press(msg).style(theme::link(SUB))
}

pub fn picker<'a>(app: &App, k: MenuKind, label: &'a str, glyph: char) -> Btn<'a, Message> {
    let fg = [SUB, TEXT][usize::from(app.menu_is(&k))];
    let r = row![txt(label, 14.0).font(theme::fw(Normal)), i(glyph, 16.0)].spacing(8);
    theme::link_btn(r.align_y(Center), fg, Message::Menu(Box::new(k)))
}

fn wrap<'a>(el: impl Into<El<'a>>, mode: Mode<'a>) -> El<'a> {
    Element::new(Wrap {
        el: el.into(),
        mode,
    })
}

pub fn focusable<'a>(
    c: impl Into<El<'a>>,
    msg: Option<Message>,
    radius: f32,
    id: Option<&'static str>,
) -> El<'a> {
    let id = id.map(iced::advanced::widget::Id::from);
    wrap(c, Mode::Focus(msg, radius, id))
}

pub fn live<'a>(
    clock: Box<dyn Fn() -> f32>,
    run: bool,
    build: impl Fn(f32) -> El<'a> + 'a,
) -> El<'a> {
    let p = clock();
    wrap(build(p), Mode::Live(clock, Box::new(build), run, p))
}

pub fn smooth(c: El<'_>, on: bool, lyr: usize, load: bool) -> El<'_> {
    wrap(c, Mode::Root(on, lyr, load))
}

pub fn scroll<'a>(c: impl Into<El<'a>>) -> Scrollable<'a, Message> {
    scrollable(wrap(c, Mode::Pane)).style(theme::scroll)
}

pub fn hov<'a>(
    m: iced::widget::MouseArea<'a, Message>,
    tag: String,
    back: Option<&'static str>,
) -> iced::widget::MouseArea<'a, Message> {
    let t = tag.clone();
    m.on_enter(act(move |a| a.hover = Some(tag.clone())))
        .on_exit(act(move |a| {
            a.hover = a.hover.take().filter(|h| *h != t).or(back.map(Into::into))
        }))
}

pub fn album_of(s: &Song) -> Message {
    match s.url.is_empty() {
        true => go("album", &s.album_id),
        false => Message::Nav("radio".into()),
    }
}

pub fn shade<'a>(g: char, r: f32, m: Message) -> El<'a> {
    let top = container(i(g, 20.0).color(TEXT)).center(48);
    let top = button(top.style(fill(BG.scale_alpha(0.5), r))).padding(0);
    top.style(theme::link(TEXT)).on_press(m).into()
}

pub fn grow<'a>(c: impl Into<El<'a>>, shadow: f32) -> El<'a> {
    wrap(c, Mode::Grow(shadow))
}

pub fn glow<'a>(c: impl Into<El<'a>>) -> El<'a> {
    wrap(c, Mode::Glow)
}

pub fn pill<'a>(label: impl Into<El<'a>>, m: Message) -> El<'a> {
    grow(theme::pill_btn(label, m), 0.0)
}

pub fn rise<'a>(on: bool, build: impl Fn(f32) -> El<'a> + 'a) -> El<'a> {
    wrap(build(0.0), Mode::Rise(Box::new(build), on))
}

pub fn vgap<'a>(c: impl Into<El<'a>>, lo: usize) -> El<'a> {
    wrap(c, Mode::Gap(lo))
}

pub fn turned<'a>(c: impl Into<El<'a>>, h: image::Handle, px: f32) -> El<'a> {
    wrap(c, Mode::Turned(h, px))
}

pub fn back<'a>(stops: &[(f32, Color)], h: f32, c: impl Into<El<'a>>) -> El<'a> {
    wrap(c, Mode::Bands(stops.to_vec(), h))
}

pub fn bands<'a>(stops: &[(f32, Color)]) -> El<'a> {
    back(stops, 0.0, Space::new().width(Fill).height(Fill))
}

mod wrap {
    use super::{El, Message, TEXT};
    use crate::app::bits;
    use iced::advanced::image::{Handle, Image, Renderer as _};
    use iced::advanced::renderer::{Quad, Style};
    use iced::advanced::widget::{Id, Operation, Tree, Widget, operation::Focusable, tree};
    use iced::advanced::{Clipboard, Layout, Renderer, Shell, layout};
    use iced::keyboard::{Event::KeyPressed, Event::ModifiersChanged, Key, key::Named};
    use iced::mouse::Event::{ButtonPressed, ButtonReleased, CursorMoved, WheelScrolled};
    use iced::mouse::{Button::Left, Cursor, Interaction, ScrollDelta};
    use iced::window::Event::{RedrawRequested, Resized};
    use iced::{Color, Event, Length, Point, Radians, Rectangle as Rect, Size, Transformation};
    use std::sync::atomic::Ordering::Relaxed;
    type R = iced::Renderer;
    type T = iced::Theme;
    pub enum Mode<'a> {
        Focus(Option<Message>, f32, Option<Id>),
        Live(
            Box<dyn Fn() -> f32>,
            Box<dyn Fn(f32) -> El<'a> + 'a>,
            bool,
            f32,
        ),
        Root(bool, usize, bool),
        Pane,
        Gap(usize),
        Bands(Vec<(f32, Color)>, f32),
        Turned(Handle, f32),
        Glow,
        Grow(f32),
        Rise(Box<dyn Fn(f32) -> El<'a> + 'a>, bool),
        Scrub(f32, f32),
    }
    pub struct Wrap<'a> {
        pub el: El<'a>,
        pub mode: Mode<'a>,
    }
    #[derive(Default)]
    struct Ring {
        focused: bool,
        y: f32,
        due: Option<std::time::Instant>,
        at: Point,
        hold: bool,
        lo: usize,
        goal: Option<(f32, Option<std::time::Instant>, f32)>,
    }
    struct Scan(Option<(Rect, Rect, f32)>, Option<(f32, f32)>, Option<f32>);
    impl Operation for Scan {
        fn traverse(&mut self, f: &mut dyn FnMut(&mut dyn Operation)) {
            if self.0.is_none() || self.1.is_none() && self.2.is_none() {
                f(self);
            }
        }
        fn scrollable(
            &mut self,
            id: Option<&Id>,
            b: Rect,
            c: Rect,
            v: iced::Vector,
            s: &mut dyn iced::advanced::widget::operation::Scrollable,
        ) {
            if id == Some(&Id::from(super::SCROLL)) {
                self.0 = Some((b, c, v.y));
                if let Some(y) = self.2 {
                    s.scroll_to(iced::widget::operation::AbsoluteOffset {
                        x: Some(0.0),
                        y: Some(y),
                    });
                }
            }
        }
        fn container(&mut self, id: Option<&Id>, b: Rect) {
            if id == Some(&Id::from("lyric")) {
                self.1 = Some((b.y, b.height));
            }
        }
    }
    impl Focusable for Ring {
        fn is_focused(&self) -> bool {
            self.focused
        }
        fn focus(&mut self) {
            self.focused = true;
        }
        fn unfocus(&mut self) {
            self.focused = false;
        }
    }
    impl Widget<Message, T, R> for Wrap<'_> {
        fn size(&self) -> Size<Length> {
            self.el.as_widget().size()
        }
        fn layout(&mut self, t: &mut Tree, r: &R, l: &layout::Limits) -> layout::Node {
            if let Mode::Rise(build, _) = &self.mode {
                let k = t.state.downcast_ref::<Ring>().y;
                self.el = build(k * k * (3.0 - 2.0 * k));
                t.diff_children(std::slice::from_ref(&self.el));
            }
            self.el.as_widget_mut().layout(&mut t.children[0], r, l)
        }
        fn draw(&self, t: &Tree, r: &mut R, th: &T, s: &Style, l: Layout, c: Cursor, v: &Rect) {
            if let Mode::Bands(stops, bh) = &self.mode
                && !stops.is_empty()
            {
                let mut b = l.bounds();
                if *bh > 0.0 {
                    b.height = b.height.min(*bh);
                }
                let n = (b.height / 4.0).ceil().max(1.0);
                let at = |f: f32| {
                    let i = stops
                        .iter()
                        .position(|s| s.0 >= f)
                        .unwrap_or(stops.len() - 1);
                    let (a, z) = (stops[i.saturating_sub(1)], stops[i]);
                    let k = ((f - a.0) / (z.0 - a.0)).clamp(0.0, 1.0);
                    let m = |x: f32, y: f32| x + (y - x) * if k.is_nan() { 1.0 } else { k };
                    let (a, z) = (a.1, z.1);
                    Color::from_rgba(m(a.r, z.r), m(a.g, z.g), m(a.b, z.b), m(a.a, z.a))
                };
                if b.intersects(v) {
                    for i in 0..n as usize {
                        let y0 = (b.y + b.height * i as f32 / n).round();
                        let y1 = (b.y + b.height * (i + 1) as f32 / n).round();
                        let (mut q, c) = (Quad::default(), at((i as f32 + 0.5) / n));
                        q.bounds = Rect::new(Point::new(b.x, y0), Size::new(b.width, y1 - y0));
                        if q.bounds.intersects(v) && c.a > 0.0 {
                            r.fill_quad(q, c);
                        }
                    }
                }
            }
            let w = self.el.as_widget();
            let b = l.bounds();
            let shift = match &self.mode {
                Mode::Glow => {
                    let at = b.expand(b.width * 60.0 / 232.0);
                    r.draw_image(Image::new(super::GLOW.clone()), at, at);
                    None
                }
                Mode::Grow(shadow) => {
                    for i in (0..4).filter(|_| *shadow > 0.0) {
                        let down = iced::Vector::new(0.0, 8.0);
                        let q = Quad {
                            bounds: b.expand(3.0 - 2.0 * i as f32) + down,
                            border: iced::border::rounded(500),
                            ..Quad::default()
                        };
                        r.fill_quad(q, Color::BLACK.scale_alpha(0.085 * shadow));
                    }
                    let k = match c.is_over(b) {
                        true if crate::app::DOWN.load(Relaxed) => 0.98,
                        true => 1.04,
                        false => 1.0,
                    };
                    let o = b.center();
                    let back = Transformation::translate(-o.x, -o.y);
                    (k != 1.0).then(|| {
                        Transformation::translate(o.x, o.y) * Transformation::scale(k) * back
                    })
                }
                Mode::Rise(..) => match t.state.downcast_ref::<Ring>().y {
                    0.0 => return,
                    k => {
                        let y = 8.0 * (1.0 - k * k * (3.0 - 2.0 * k));
                        (y > 0.0).then(|| Transformation::translate(0.0, y))
                    }
                },
                _ => None,
            };
            if let Some(m) = shift {
                r.with_transformation(m, |r| w.draw(&t.children[0], r, th, s, l, c, v));
                return;
            }
            let busy = matches!(self.mode, Mode::Pane) && t.state.downcast_ref::<Ring>().hold;
            let c = [c, Cursor::Unavailable][usize::from(busy)];
            match l
                .bounds()
                .intersection(v)
                .filter(|_| matches!(self.mode, Mode::Pane))
            {
                Some(mut b) => {
                    b.height -= (v.y * 0.618).fract() * 0.01;
                    let e = b.expand(1.0);
                    r.with_layer(b, |r| w.draw(&t.children[0], r, th, s, l, c, &e));
                }
                None => w.draw(&t.children[0], r, th, s, l, c, v),
            }
            let b = l.bounds();
            if let Mode::Turned(h, px) = &self.mode
                && let Some(v) = b.intersection(v)
            {
                let at = Point::new(
                    b.x + b.width * 0.85 - px / 2.0,
                    b.y + b.height * 0.64 - px / 2.0,
                );
                let img = Image::new(h.clone()).rotation(Radians(25f32.to_radians()));
                let at = Rect::new(at, Size::new(*px, *px));
                r.with_layer(v, |r| r.draw_image(img.snap(true), at, b));
            }
            if let Mode::Scrub(pos, len) = self.mode
                && let Some(x) = c.position_over(b).map(|p| p.x - b.x)
            {
                let k = x / b.width;
                let from = 12.0 + (b.width - 12.0) * pos / len;
                let y = b.center_y().round();
                let mut q = Quad {
                    bounds: Rect::new(Point::new(b.x + from, y - 2.0), Size::new(x - from, 4.0)),
                    ..Quad::default()
                };
                if x > from {
                    r.fill_quad(q, iced::color!(0xcacaca));
                }
                let label = super::fmt_dur(k * len);
                let w = crate::theme::width(&label, 14.0, iced::font::Weight::Medium) + 16.0;
                let at = Point::new((b.x + x - w / 2.0).round(), y - 30.0);
                q.bounds = Rect::new(at, Size::new(w.ceil(), 24.0));
                q.border = iced::border::rounded(4);
                let words = iced::advanced::Text {
                    content: label,
                    bounds: q.bounds.size(),
                    size: 14.0.into(),
                    line_height: Default::default(),
                    font: crate::theme::fw(iced::font::Weight::Medium),
                    align_x: iced::advanced::text::Alignment::Center,
                    align_y: iced::alignment::Vertical::Center,
                    shaping: Default::default(),
                    wrapping: iced::advanced::text::Wrapping::None,
                };
                r.with_layer(q.bounds, |r| {
                    r.fill_quad(q, crate::theme::CHIP);
                    let o = q.bounds.center();
                    iced::advanced::text::Renderer::fill_text(r, words, o, TEXT, q.bounds);
                });
            }
            if let Mode::Focus(_, rad, _) = self.mode
                && t.state.downcast_ref::<Ring>().focused
            {
                let (e, mut q) = (rad.min(4.0), Quad::default());
                q.border = iced::border::rounded(rad + e).color(TEXT).width(2);
                q.bounds = l.bounds().expand(e);
                r.fill_quad(q, Color::TRANSPARENT);
            }
        }
        fn tag(&self) -> tree::Tag {
            tree::Tag::of::<Ring>()
        }
        fn state(&self) -> tree::State {
            tree::State::new(Ring {
                y: match self.mode {
                    Mode::Pane => f32::NAN,
                    Mode::Rise(_, true) => 1.0,
                    _ => 0.0,
                },
                lo: match self.mode {
                    Mode::Gap(lo) => lo,
                    _ => usize::MAX,
                },
                ..Ring::default()
            })
        }
        fn children(&self) -> Vec<Tree> {
            vec![Tree::new(&self.el)]
        }
        fn diff(&self, t: &mut Tree) {
            if let Mode::Gap(lo) = self.mode {
                let old = std::mem::replace(&mut t.state.downcast_mut::<Ring>().lo, lo);
                let c = &mut t.children[0].children;
                let (m, d) = (c.len().saturating_sub(2), lo.abs_diff(old));
                if d > 0 && d < m {
                    match lo > old {
                        true => c[1..=m].rotate_left(d),
                        false => c[1..=m].rotate_right(d),
                    }
                }
            }
            t.diff_children(std::slice::from_ref(&self.el));
        }
        fn operate(&mut self, t: &mut Tree, l: Layout, r: &R, op: &mut dyn Operation) {
            if let Mode::Focus(_, _, id) = &self.mode {
                op.focusable(id.as_ref(), l.bounds(), t.state.downcast_mut::<Ring>());
            }
            let el = &mut self.el;
            op.traverse(&mut |op| el.as_widget_mut().operate(&mut t.children[0], l, r, op));
        }
        fn update(
            &mut self,
            t: &mut Tree,
            e: &Event,
            l: Layout,
            c: Cursor,
            r: &R,
            cb: &mut dyn Clipboard,
            sh: &mut Shell<Message>,
            v: &Rect,
        ) {
            if let (Event::Window(RedrawRequested(now)), Mode::Live(clock, build, true, last)) =
                (e, &mut self.mode)
            {
                let p = clock();
                if p.floor() != last.floor() {
                    (self.el, *last) = (build(p), p);
                    t.diff_children(std::slice::from_ref(&self.el));
                    let size = l.bounds().size();
                    let limits = layout::Limits::new(size, size);
                    let w = self.el.as_widget_mut();
                    w.layout(&mut t.children[0], r, &limits);
                }
                let wait = p.floor() + 1.15 - p;
                sh.request_redraw_at(*now + std::time::Duration::from_secs_f32(wait));
            }
            let frame = std::time::Duration::from_millis(16);
            if let Mode::Scrub(..) = self.mode {
                let ring = t.state.downcast_mut::<Ring>();
                let (at, over) = (c.position().unwrap_or_default(), c.is_over(l.bounds()));
                if (over || ring.hold) && (over, at) != (ring.hold, ring.at) {
                    sh.request_redraw();
                }
                (ring.hold, ring.at) = (over, at);
            }
            if let Mode::Rise(_, on) = self.mode {
                let ring = t.state.downcast_mut::<Ring>();
                let goal = f32::from(on || c.is_over(l.bounds()));
                match e {
                    _ if ring.y == goal => ring.due = None,
                    Event::Window(RedrawRequested(now)) => {
                        let dt = ring.due.map_or(frame, |d| *now - d).as_secs_f32() / 0.3;
                        ring.y += (goal - ring.y).clamp(-dt, dt);
                        ring.due = Some(*now);
                        if ring.y != goal {
                            sh.request_redraw_at(*now + frame);
                        }
                        let size = l.bounds().size();
                        self.layout(t, r, &layout::Limits::new(size, size));
                    }
                    _ => sh.request_redraw(),
                }
            }
            let w = self.el.as_widget_mut();
            let c0 = &mut t.children[0];
            let scan = |w: &mut dyn Widget<Message, T, R>, c0: &mut Tree, a, b| {
                let mut s = Scan(None, a, b);
                w.operate(c0, l, r, &mut s);
                (s.0, s.1)
            };
            let place = |w: &mut dyn Widget<Message, T, R>, c0: &mut Tree| {
                scan(w, c0, Some((0.0, 0.0)), None).0
            };
            let wheel = |y: f32| {
                let delta = ScrollDelta::Pixels { x: 0.0, y };
                Event::Mouse(WheelScrolled { delta })
            };
            let ring = t.state.downcast_mut::<Ring>();
            let Mode::Root(smooth, line, load) = &mut self.mode else {
                let pane = matches!(self.mode, Mode::Pane);
                if pane {
                    match e {
                        Event::Mouse(CursorMoved { .. } | ButtonPressed(_) | ButtonReleased(_)) => {
                            (ring.due, ring.hold) = (None, false);
                        }
                        Event::Window(RedrawRequested(now)) => {
                            let old = std::mem::replace(&mut ring.y, v.y);
                            if (v.y - old).abs() > 1e-3 {
                                let due = *now + std::time::Duration::from_millis(80);
                                ring.due = Some(due);
                                sh.request_redraw_at(due);
                                if std::mem::replace(&mut ring.hold, true) {
                                    return;
                                }
                            } else if let Some(due) = ring.due.filter(|d| *d > *now) {
                                sh.request_redraw_at(due);
                                return;
                            } else {
                                (ring.due, ring.hold) = (None, false);
                            }
                        }
                        _ => {}
                    }
                }
                let c = [c, Cursor::Unavailable][usize::from(pane && ring.hold)];
                let shift = bits(l.bounds().x - v.x, l.bounds().y - v.y);
                let old = pane.then(|| crate::app::SHIFT.swap(shift, Relaxed));
                w.update(c0, e, l, c, r, cb, sh, v);
                if let Some(o) = old {
                    crate::app::SHIFT.store(o, Relaxed);
                }
                let Mode::Focus(msg, ..) = &self.mode else {
                    return;
                };
                let key = |k| matches!(e, Event::Keyboard(KeyPressed { key, .. }) if *key == k);
                let go = key(Key::Named(Named::Enter)) || key(Key::Named(Named::Space));
                let press = matches!(e, Event::Mouse(ButtonPressed(_)));
                let hit = press && c.is_over(l.bounds()) || go && ring.focused;
                if hit {
                    let (sx, sy) = crate::app::point(crate::app::SHIFT.load(Relaxed));
                    let d = c.position().map_or(iced::Vector::new(sx, sy), |p| {
                        let (x, y) = crate::app::cursor();
                        iced::Vector::new(x - p.x, y - p.y)
                    });
                    *crate::app::ANCHOR.lock().expect("the anchor lock") = l.bounds() + d;
                }
                match e {
                    _ if !ring.focused => return,
                    Event::Mouse(ButtonPressed(_)) => ring.focused = false,
                    _ if key(Key::Named(Named::Escape)) => ring.focused = false,
                    _ if go && !sh.is_event_captured() => {
                        msg.iter().for_each(|m| sh.publish(m.clone()));
                    }
                    _ => return,
                }
                if matches!(e, Event::Keyboard(_)) {
                    sh.capture_event();
                }
                sh.request_redraw();
                return;
            };
            let (smooth, line) = (*smooth, *line);
            let mut plain = e.clone();
            if let Event::Keyboard(KeyPressed {
                key: Key::Character(_),
                modifiers: m,
                text,
                ..
            }) = &mut plain
                && m.command() != m.alt()
                && !(cfg!(target_os = "macos") && m.alt())
            {
                *text = None;
            }
            let e = &plain;
            if crate::app::STILL.swap(false, Relaxed) {
                (ring.y, ring.due) = (0.0, None);
            }
            if matches!(e, Event::Window(RedrawRequested(_))) && std::mem::take(load) {
                sh.publish(Message::Covers);
            }
            match e {
                Event::Mouse(CursorMoved { position: p }) => {
                    crate::app::CURSOR.store(bits(p.x, p.y), Relaxed);
                }
                Event::Mouse(ButtonPressed(button)) => {
                    (ring.y, ring.due) = (0.0, None);
                    if *button == Left {
                        crate::app::DOWN.store(true, Relaxed);
                    }
                }
                Event::Mouse(ButtonReleased(Left)) => crate::app::DOWN.store(false, Relaxed),
                Event::Keyboard(ModifiersChanged(m)) => {
                    crate::app::MODS.store(m.bits(), Relaxed);
                    ring.hold = !m.is_empty();
                }
                Event::Window(Resized(_)) => ring.lo = usize::MAX,
                _ => {}
            }
            let c = match (e, c) {
                (Event::Mouse(_), Cursor::Available(_)) => {
                    let (x, y) = crate::app::cursor();
                    Cursor::Available(Point::new(x, y))
                }
                _ => c,
            };
            let mut pass = |w: &mut dyn Widget<Message, T, R>,
                            c0: &mut Tree,
                            e: &Event,
                            c: Cursor,
                            sh: &mut Shell<Message>,
                            glide: bool|
             -> bool {
                let mut msgs = Vec::new();
                let mut sub = Shell::new(&mut msgs);
                w.update(c0, e, l, c, r, cb, &mut sub, v);
                let hit = sub.is_event_captured();
                if hit && !glide {
                    sh.capture_event();
                }
                if sub.is_layout_invalid() {
                    sh.invalidate_layout();
                }
                if sub.are_widgets_invalid() {
                    sh.invalidate_widgets();
                }
                if !glide {
                    sh.request_redraw_at(sub.redraw_request());
                }
                sh.request_input_method(sub.input_method());
                for m in msgs {
                    if !matches!(m, Message::Noop) {
                        sh.publish(m);
                    }
                }
                hit
            };
            let lyr = line < usize::MAX - 1;
            if !lyr {
                (ring.lo, ring.goal) = (line, None);
            } else if let Event::Window(RedrawRequested(now)) = e {
                if ring.lo != line
                    && let (Some((b, ch, off)), Some((ly, lh))) = scan(w, c0, None, None)
                {
                    let old = std::mem::replace(&mut ring.lo, line);
                    let max = (ch.height - b.height).max(0.0);
                    let y = (ly - ch.y + lh * 0.5 - b.height * 0.45).clamp(0.0, max);
                    let near = old == usize::MAX - 1 || (y - off).abs() < b.height;
                    match smooth && old != usize::MAX && near && (y - off).abs() >= 1.0 {
                        true => ring.goal = Some((y, ring.goal.and_then(|g| g.1), f32::NAN)),
                        false => {
                            ring.goal = None;
                            scan(w, c0, None, Some(y));
                        }
                    }
                }
                if let Some((y, t, last)) = ring.goal {
                    match t.map(|t| t + frame).filter(|d| d > now) {
                        Some(due) => sh.request_redraw_at(due),
                        None => {
                            let at = place(w, c0);
                            let y = at.map_or(y, |x| y.min((x.1.height - x.0.height).max(0.0)));
                            let off = at.map_or(y, |x| x.2);
                            let dt = t.map_or(1.0 / 60.0, |t| (*now - t).as_secs_f32());
                            let rem = y - off;
                            let next = match rem.abs() < 1.0 || (off - last).abs() < 0.25 {
                                true => {
                                    ring.goal = None;
                                    y
                                }
                                false => {
                                    ring.goal = Some((y, Some(*now), off));
                                    sh.request_redraw_at(*now + frame);
                                    off + rem * (1.0 - (-dt / 0.08).exp())
                                }
                            };
                            scan(w, c0, None, Some(next));
                        }
                    }
                }
            }
            if lyr
                && matches!(e, Event::Mouse(WheelScrolled { .. }))
                && place(w, c0).is_some_and(|x| c.is_over(x.0))
            {
                (ring.lo, ring.goal) = (usize::MAX - 1, None);
                sh.publish(super::act(|a| a.lyric = false));
            }
            if let Event::Mouse(WheelScrolled {
                delta: ScrollDelta::Lines { x, y },
            }) = e
                && *x == 0.0
                && !ring.hold
                && c.position().is_some_and(|p| p.y < l.bounds().height - 88.0)
            {
                if !smooth {
                    pass(w, c0, &wheel(y * 112.0), c, sh, false);
                    return;
                }
                ring.at = c.position().expect("the cursor is on the window");
                if ring.y * y < 0.0 {
                    (ring.y, ring.due) = (0.0, None);
                }
                ring.y += y * 112.0;
                if ring.due.is_none() {
                    let step = ring.y * 0.35;
                    (ring.y, ring.due) = (ring.y - step, Some(std::time::Instant::now()));
                    if !pass(w, c0, &wheel(step), Cursor::Available(ring.at), sh, false) {
                        (ring.y, ring.due) = (0.0, None);
                    }
                } else {
                    sh.capture_event();
                }
                return;
            }
            if let Event::Window(RedrawRequested(now)) = e
                && ring.y != 0.0
            {
                match ring.due.map(|t| t + frame).filter(|d| d > now) {
                    Some(due) => sh.request_redraw_at(due),
                    None => {
                        let dt = ring.due.map_or(1.0 / 60.0, |t| (*now - t).as_secs_f32());
                        let glide = ring.y * (1.0 - (-dt / 0.04).exp());
                        let step = [glide, ring.y][usize::from(ring.y.abs() < 3.0)];
                        (ring.y, ring.due) = (ring.y - step, Some(*now));
                        match pass(w, c0, &wheel(step), Cursor::Available(ring.at), sh, true) {
                            false => (ring.y, ring.due) = (0.0, None),
                            true if ring.y != 0.0 => sh.request_redraw_at(*now + frame),
                            true => ring.due = None,
                        }
                    }
                }
            }
            let drag = lyr && matches!(e, Event::Mouse(CursorMoved { .. } | ButtonPressed(_)));
            let pre = drag.then(|| place(w, c0)).flatten();
            pass(w, c0, e, c, sh, false);
            if pre.is_some_and(|o| place(w, c0).is_some_and(|x| (x.2 - o.2).abs() > 0.5)) {
                (ring.lo, ring.goal) = (usize::MAX - 1, None);
                sh.publish(super::act(|a| a.lyric = false));
            }
        }
        fn overlay<'b>(
            &'b mut self,
            t: &'b mut Tree,
            l: Layout<'b>,
            r: &R,
            v: &Rect,
            tr: iced::Vector,
        ) -> Option<iced::advanced::overlay::Element<'b, Message, T, R>> {
            self.el
                .as_widget_mut()
                .overlay(&mut t.children[0], l, r, v, tr)
        }
        fn mouse_interaction(
            &self,
            t: &Tree,
            l: Layout,
            c: Cursor,
            v: &Rect,
            r: &R,
        ) -> Interaction {
            let held = matches!(self.mode, Mode::Pane) && t.state.downcast_ref::<Ring>().hold;
            if held || matches!(self.mode, Mode::Rise(..)) {
                return Interaction::None;
            }
            let w = self.el.as_widget();
            w.mouse_interaction(&t.children[0], l, c, v, r)
        }
    }
}

pub fn art<'a>(px: f32, glyph: Txt<'a>, bg: impl Into<Background>) -> El<'a> {
    let r = if px < 100.0 { 4.0 } else { 6.0 };
    let g = container(glyph.size(px * 0.38).center()).center(px);
    g.style(fill(bg.into(), r)).into()
}

pub fn cover(app: &App, id: &str, px: f32, round: bool) -> El<'static> {
    let r = [[6.0, 4.0][usize::from(px < 100.0)], px / 2.0][usize::from(round)];
    let Some(h) = app.image(id, app.bucket(px)) else {
        let g = i([i::MUSIC, i::USER][usize::from(round)], px * 0.38).color(SUB);
        let g = container(g.center()).center(px);
        return g.style(fill(ELEVATED, r)).into();
    };
    let img = image(h).width(px).height(px).border_radius(r);
    img.content_fit(iced::ContentFit::Cover).into()
}

pub fn liked_art<'a>(px: f32) -> El<'a> {
    let g = iced::gradient::Linear::new(2.4).add_stop(0.0, color!(0x450af5));
    let heart = theme::filled(theme::fill::HEART, 0.0).color(TEXT);
    art(px, heart, g.add_stop(1.0, color!(0xc4efd9)))
}

pub fn media<'a>(
    art: El<'a>,
    title: &'a str,
    sub: impl Into<Cow<'a, str>>,
    w: f32,
    fg: Color,
) -> Row<'a, Message> {
    let (title, sub) = (theme::ell(title, w, 16.0, Medium).color(fg), sub.into());
    let sub = (!sub.is_empty()).then(|| theme::ell(sub, w, 14.0, Normal).color(SUB));
    let lines = column![title].push(sub);
    let r = row![art, lines.spacing(2).width(Fill)];
    r.spacing(12).align_y(Center)
}

pub fn artists_line<'a>(artists: &'a [Artist], size: f32, w: f32, fg: Color) -> El<'a> {
    let mut left = w;
    let mut r = Row::new();
    for (n, a) in artists.iter().enumerate() {
        if left < size {
            break;
        }
        let name: Cow<'a, str> = match n {
            0 => (&*a.name).into(),
            _ => format!(", {}", a.name).into(),
        };
        let full = theme::width(&name, size, Normal);
        let x = [0.0, theme::width(", ", size, Normal)][usize::from(n > 0)];
        let t = theme::ell(name, left, size, Normal);
        let line = full.min(left) - x;
        left -= [0.0, full][usize::from(n + 1 < artists.len())];
        r = r.push(match a.id.is_empty() {
            true => El::from(t.color(fg)),
            false => theme::underline(theme::link_btn(t, fg, go("artist", &a.id)), x, line, size),
        });
    }
    r.into()
}

pub fn byline<'a>(s: &'a Song, w: f32, fg: Color) -> El<'a> {
    let tag = s.explicit.then(|| {
        let e = container(bold("E", 10.0).color(BG)).center(16);
        e.style(fill(SUB, 2.0))
    });
    let w = w - [0.0, 20.0][usize::from(s.explicit)];
    let names = artists_line(&s.artists, 14.0, w, fg);
    row![tag, names].spacing(4).align_y(Center).into()
}

pub fn fmt_dur(s: f32) -> String {
    let s = s as u64;
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

pub fn fmt_n(n: usize) -> String {
    let s = n.to_string();
    let comma = |i: usize| (i > 0 && (s.len() - i).is_multiple_of(3)).then_some(',');
    let digits = s.chars().enumerate();
    let digits = digits.flat_map(|(i, c)| comma(i).into_iter().chain([c]));
    digits.collect()
}

pub fn fmt_long(s: f32) -> String {
    match s as u64 {
        s @ 3600.. => format!("{} hr {} min", s / 3600, s % 3600 / 60),
        s @ 60.. => format!("{} min {} sec", s / 60, s % 60),
        s => format!("{s} sec"),
    }
}

fn caps<'a>(combo: &str, size: f32, color: Color) -> Row<'a, Message> {
    let edge = iced::border::rounded(4).color(color!(0x7c7c7c)).width(1);
    let cap = |k: &str| -> El<'a> {
        let k = container(txt(k.to_string(), size).color(color)).padding([0, 6]);
        k.center_y(size * 1.75)
            .style(move |_| container::Style::default().border(edge))
            .into()
    };
    Row::with_children(combo.split('+').map(cap)).spacing(4)
}

pub fn tip<'a>(
    c: impl Into<El<'a>>,
    label: impl text::IntoFragment<'a>,
    at: tooltip::Position,
) -> El<'a> {
    let label = txt(label, 14.0).line_height(text::LineHeight::Absolute(20.0.into()));
    let body = container(label).padding([4, 8]);
    let body = body.style(fill(theme::MENU, 4.0));
    let delay = std::time::Duration::from_millis(200);
    tooltip(c, body, at).gap(8).padding(0).delay(delay).into()
}

fn top_bar(app: &App) -> El<'_> {
    let nav = |c: char, on: bool, label: &'static str, m: Message| {
        let b = theme::sq(i(c, 24.0).center(), 32.0);
        let b = b.style(theme::link(if on { SUB } else { theme::DIM }));
        tip(b.on_press_maybe(on.then_some(m)), label, Bottom)
    };
    let user = app.session.as_ref().map_or("", |s| s.server.user.as_str());
    let avatar = button(pages::avatar(user, 32.0)).padding(8);
    let avatar = avatar.style(theme::round(ELEVATED));
    let home = match app.route == "home" {
        true => i(i::HOME_ON, 24.0).color(TEXT),
        false => i(i::HOME, 24.0),
    };
    let idle = [ELEVATED, CHIP][usize::from(app.hover.as_deref() == Some("search"))];
    let style = theme::input([idle, CHIP], [BG, TEXT], [0.0, 2.0], 500.0);
    let hint = "What do you want to play?";
    let search = text_input(hint, &app.search_q);
    let search = search
        .id("search")
        .on_input(|v| task(move |a| a.type_search(v.clone(), 0, false)));
    let search = search.on_submit(task(|a| a.update(Message::Search(a.search_q.clone()))));
    let search = search.style(style).icon(theme::glass(24.0, 12.0));
    let search = search.width(474).size(16).font(theme::fw(Medium));
    let search = search.padding(iced::Padding::new(13.0).left(12.0).right(100.0));
    let search = search.line_height(text::LineHeight::Absolute(22.0.into()));
    let on = app.route == "search" && app.search_q.is_empty();
    let here = app.route.starts_with("search");
    let to_search = Message::Nav("search".into());
    let browse = match here || !app.search_q.is_empty() {
        true => Message::Noop,
        false => to_search.clone(),
    };
    let clear = Message::Search(String::new());
    let x = (!app.search_q.is_empty())
        .then(|| tip(icon_btn(i::X, 20.0, clear.clone()), "Clear", Bottom));
    let bar = theme::block(1, 25, theme::DIM, 0.0);
    let all = match on {
        true => i(i::BROWSE_ON, 24.0),
        false => i(i::BROWSE, 24.0),
    };
    let all = button(all).padding(0);
    let all = all.style(theme::link([SUB, TEXT][usize::from(on)]));
    let all = all.on_press(if here { clear } else { to_search });
    let all = tip(all, "Browse", Bottom);
    let tail = row![x, bar, all].spacing(12).align_y(Center);
    let tail = container(tail).padding(padding::right(16));
    let tail = tail.align_right(474).center_y(48);
    let search = stack![mouse_area(search).on_release(browse)].push(tail);
    let search = search.clip(true);
    let keys = (app.search_q.is_empty() && !app.binding("search").is_empty())
        .then(|| caps(&crate::app::key_label(app.binding("search")), 14.0, SUB));
    let x = 62.0 + theme::width(hint, 16.0, Medium);
    let keys = container(keys).padding(padding::left(x)).center_y(48);
    let search = hover(search, keys);
    let search = hov(mouse_area(search), "search".into(), None);
    let fwd = app.hi + 1 < app.history.len();
    let settings = Message::Nav("settings".into());
    let menu = Message::Menu(Box::new(MenuKind::User));
    let right = row![
        tip(icon_btn(i::SETTINGS, 18.0, settings), "Settings", Bottom),
        tip(avatar.on_press(menu), user, Bottom),
    ];
    let back = nav(i::LEFT, app.hi > 0, "Go back", Message::Back);
    let right = container(right.spacing(8).align_y(Center)).align_right(Fill);
    let left = row![back, nav(i::RIGHT, fwd, "Go forward", Message::Fwd)];
    let home = button(container(home.center()).center(48)).padding(0);
    let home = home.style(theme::round(ELEVATED));
    let home = tip(home.on_press(Message::Nav("home".into())), "Home", Bottom);
    let bar = row![left.spacing(8).width(Fill), home, search, right];
    let bar = bar.spacing(8).align_y(Center);
    bar.padding([0, 8]).height(64).into()
}

type LibRow<'a> = (&'a str, &'a str, &'static str, &'a str, &'a str);

fn lib_rows<'a>(
    app: &'a App,
    q: &str,
    k: usize,
) -> (Vec<LibRow<'a>>, usize, std::ops::Range<usize>) {
    let Some((_, data)) = app.cache.get("lib") else {
        return (vec![], 0, 0..0);
    };
    let Some(lib) = data.downcast_ref::<Lib>() else {
        return (vec![], 0, 0..0);
    };
    if app.pending.contains("home#0") && !app.cache.contains_key("home") {
        return (vec![], 0, 0..0);
    }
    let (filter, sort, pins) = (
        app.lib_filter,
        app.cfg.settings.lib_sort,
        &app.cfg.settings.pins,
    );
    let (p, b) = (lib.playlists.len(), lib.playlists.len() + lib.albums.len());
    let row = |i: usize| -> LibRow<'a> {
        if i < p {
            let t = &lib.playlists[i];
            (&t.cover, &t.name, "playlist", &t.id, &t.owner)
        } else if i < b {
            let t = &lib.albums[i - p];
            (&t.cover, &t.name, "album", &t.id, &t.artist)
        } else {
            let t = &lib.artists[i - b];
            (&t.cover, &t.name, "artist", &t.id, &t.name)
        }
    };
    let same = |(f, s, query, saved): &(u8, u8, String, Vec<String>)| {
        (*f, *s, query.as_str(), saved) == (filter, sort, q, pins)
    };
    let rows = App::page_index(data, &app.sidebar, same, || {
        let end = b + lib.artists.len();
        let range = match filter {
            1 => 0..p,
            2 => p..b,
            3 => b..end,
            _ => 0..end,
        };
        let mut order: Vec<_> = range.filter(|&i| contains(row(i).1, q)).collect();
        match sort {
            1 => order.sort_by_cached_key(|&i| row(i).1.to_lowercase()),
            2 => order.sort_by_cached_key(|&i| {
                let r = row(i);
                (r.4.to_lowercase(), r.1.to_lowercase())
            }),
            _ => {}
        }
        if !pins.is_empty() {
            order.sort_by_cached_key(|&i| {
                let r = row(i);
                pins.iter()
                    .position(|p| p.split_once(':') == Some((r.2, r.3)))
                    .unwrap_or(usize::MAX)
            });
        }
        ((filter, sort, q.into(), pins.clone()), order)
    });
    let ((off, view), (_, cols, _, h)) = (app.lib_scroll, app.lib_layout());
    let n = rows.len();
    let vis = (view.max(600.0) / h) as usize;
    let r0 = ((off / h) as usize).min((n + k).div_ceil(cols).saturating_sub(vis));
    let lo = r0.saturating_sub(4) * cols;
    let hi = (r0 + vis + 8) * cols;
    let span = lo.saturating_sub(k).min(n)..hi.saturating_sub(k).min(n);
    (
        rows[span.clone()].iter().copied().map(row).collect(),
        n,
        span,
    )
}

const PINS: [(u8, char, bool, &str, &str); 6] = [
    (3, i::MUSIC, false, "Liked Songs", "liked"),
    (1, i::MUSIC, true, "Songs", "songs"),
    (4, i::ALBUM, false, "All albums", "albums"),
    (8, i::USER, false, "All artists", "artists"),
    (1, i::FOLDER, false, "Folders", "folders"),
    (1, i::RADIO, false, "Radio stations", "radio"),
];

fn lib_panel<'a>(app: &'a App) -> El<'a> {
    let (w, f, mini) = (app.lib_w(), app.lib_filter, app.lib_mini());
    let q = app.lib_find.as_deref().unwrap_or("").to_lowercase();
    let hit = |name: &str| contains(name, &q);
    let (sort, (view, cols, lw, rh)) = (app.cfg.settings.lib_sort, app.lib_layout());
    let px = [48.0, 48.0, lw - 8.0, lw - 24.0][view as usize];
    let item = |art: El<'a>, title: &'a str, sub: Cow<'a, str>, route: String| -> El<'a> {
        let same =
            |r: &str| r == route || r.strip_prefix(&route).is_some_and(|s| s.starts_with(':'));
        let on = app.current_song().is_some() && !app.ctx.is_empty() && same(&app.ctx);
        let fg = if on { ACCENT } else { TEXT };
        let tag = format!("lib:{route}");
        let top: Option<El> = match route.as_str() {
            "folders" | "radio" => None,
            _ if app.hover.as_deref() != Some(tag.as_str()) => None,
            _ => Some({
                let live = on && app.playing;
                let g = [i::PLAY, i::PAUSE][usize::from(live)];
                let m = match live {
                    true => Message::Toggle,
                    false => Message::PlayCtx(route.clone(), 0),
                };
                match view > 1 {
                    true => {
                        let b = theme::sq(i(g, 16.0).color(BG).center(), 40.0);
                        let b = b.style(theme::accent).on_press(m);
                        let b = container(grow(b, 1.0)).align_right(px).align_bottom(px);
                        b.padding(8).into()
                    }
                    false => shade(g, [4.0, 24.0][usize::from(route.starts_with("artist:"))], m),
                }
            }),
        };
        let art: El = match top {
            Some(top) => stack![art, top].into(),
            None => art,
        };
        let live = (on && app.playing).then(|| i(i::VOL2, 16.0).color(ACCENT));
        let pinned = route == "liked" || app.cfg.settings.pins.contains(&route);
        let line = |w: f32, sub: Cow<'a, str>| {
            let pin = pinned.then(|| theme::filled(theme::fill::PIN, 12.0).color(ACCENT));
            let sub = theme::ell(sub, w - 16.0 * f32::from(u8::from(pinned)), 14.0, Normal);
            row![pin, sub.color(SUB)].spacing(4).align_y(Center)
        };
        let body = match (mini, view) {
            (true, _) | (_, 2) => art,
            (_, 0) => {
                let kind = sub.split(pages::DOT).next().unwrap_or_default().to_string();
                let name = theme::ell(title, w - 160.0, 14.0, Medium).color(fg);
                let kind = theme::sub(format!("{}{kind}", pages::DOT), 14.0).width(Fill);
                row![name, kind, live].align_y(Center).into()
            }
            (_, 3) => {
                let name = theme::ell(title, px, 16.0, Medium).color(fg);
                column![art, column![name, line(px, sub)].spacing(2)]
                    .spacing(8)
                    .into()
            }
            _ => {
                let name = theme::ell(title, w - 112.0, 16.0, Medium).color(fg);
                let lines = column![name, line(w - 112.0, sub)].spacing(2).width(Fill);
                row![art, lines, live].spacing(12).align_y(Center).into()
            }
        };
        let b = button(body).padding([8, 8, 4, 12][view as usize]);
        let b = if mini { b.padding([8, 4]) } else { b }.width(Fill);
        let [a, h] = match (same(&app.route), app.menu_on(&route)) {
            (true, _) => [0.1, 0.22],
            (_, true) => [0.1, 0.1],
            _ => [0.0, 0.05],
        };
        let t = theme::tint;
        let b = b.style(theme::btn([t(a), t(h), t(0.3)], [TEXT; 3], 4.0));
        let menu = Message::LibMenu(route.clone());
        let m = mouse_area(b.on_press(Message::Nav(route))).on_right_press(menu);
        hov(m, tag, Some("lib")).into()
    };
    let open = app.menu_is(&MenuKind::Create);
    let create = Message::Menu(Box::new(MenuKind::Create));
    let round = theme::btn([ELEVATED, CHIP, CHIP], [TEXT; 3], 500.0);
    let head: El = if mini {
        let b = theme::sq(i(i::LIBRARY, 24.0).center(), 40.0).style(theme::link(SUB));
        let b = b.on_press(act(App::lib_collapse));
        let plus = theme::sq(i([i::PLUS, i::X][usize::from(open)], 16.0).center(), 36.0);
        let plus = plus.style(round).on_press(create);
        let c = column![
            tip(b, "Expand Your Library", Right),
            tip(plus, "Create a playlist", Right)
        ];
        container(c.spacing(8).align_x(Center))
            .center_x(Fill)
            .into()
    } else {
        let side = app.hover.as_ref().filter(|h| h.starts_with("lib"));
        let side = side.map(|_| i(i::SIDE, 16.0));
        let title = row![side, bold("Your Library", 16.0)].spacing(12);
        let title = theme::link_btn(title.align_y(Center), TEXT, act(App::lib_collapse));
        let plus = row![
            i([i::PLUS, i::X][usize::from(open)], 16.0),
            bold("Create", 14.0)
        ];
        let plus = container(plus.spacing(8).align_y(Center)).center_y(36);
        let plus = button(plus).padding([0, 16]);
        let plus = plus.style(round).on_press(create);
        let plus = tip(plus, "Create a playlist", Bottom);
        let title = tip(title, "Collapse Your Library", Bottom);
        let r = row![title, Space::new().width(Fill), plus];
        r.align_y(Center).into()
    };
    let chips = [(1u8, "Playlists"), (2, "Albums"), (3, "Artists")].map(|(n, name)| {
        let m = task(move |a| {
            a.lib_filter = if a.lib_filter == n { 0 } else { n };
            a.lib_top()
        });
        theme::chip_btn(name, f == n, m)
    });
    let chips = Row::with_children(chips).spacing(8);
    let count = app.data::<Lib>("lib").map_or(0, |l| l.songs.len() as u32);
    let pins = PINS.iter().filter(|p| p.0 >> f & 1 == 1 && hit(p.3));
    let k = pins.clone().count();
    let (rows, n, span) = lib_rows(app, &q, k);
    let pins = pins
        .filter(|_| span.start == 0)
        .map(|&(_, c, green, t, r)| {
            let (bg, fg) = [(ELEVATED, SUB), (SONGS_BG, ACCENT)][usize::from(green)];
            let (liked, route) = (r == "liked", r.into());
            let pic = liked.then(|| liked_art(px));
            let pic = pic.unwrap_or_else(|| art(px, i(c, 0.0).color(fg), bg));
            let kind = match liked {
                true => format!("Playlist{}{}", pages::DOT, pages::plural(count, "song")).into(),
                false => "Library".into(),
            };
            item(pic, t, kind, route)
        });
    let lo = [span.start + k, 0][usize::from(span.start == 0)];
    let hi = span.end + k;
    let gap = |r: usize| Space::new().height(r as f32 * rh);
    let top = gap(lo / cols);
    let bottom = gap((n + k).div_ceil(cols) - hi.div_ceil(cols));
    let rows = rows.into_iter();
    let rows = rows.map(|(c, name, k, id, by)| {
        let s: Cow<str> = match k {
            "artist" => "Artist".into(),
            "album" => format!("Album{}{by}", pages::DOT).into(),
            _ => format!("Playlist{}{by}", pages::DOT).into(),
        };
        let pic = if view == 0 {
            Space::new().into()
        } else {
            cover(app, c, px, k == "artist")
        };
        item(pic, name, s, format!("{k}:{id}"))
    });
    let mut tiles = pins.chain(rows).peekable();
    let mut list = column![top];
    while tiles.peek().is_some() {
        let r = tiles.by_ref().take(cols);
        let r: Vec<El> = r.map(|t| container(t).width(Fill).into()).collect();
        let pad = (r.len()..cols).map(|_| Space::new().width(Fill).into());
        list = list.push(Row::with_children(r).extend(pad));
    }
    let list = vgap(list.push(bottom), lo / cols);
    let chips = (!mini).then(|| container(chips).padding([0, 8]));
    let open = app.lib_find.is_none();
    let find = task(move |a| {
        a.lib_find = open.then(String::new);
        iced::Task::batch(open.then(|| iced::widget::operation::focus("libfind")))
    });
    let x = tool_btn(i(i::SEARCH, 20.0), find.clone());
    let field: El = match &app.lib_find {
        None => tip(x, "Search in Your Library", Bottom),
        Some(v) => {
            let style = theme::input([CHIP, CHIP], [CHIP, CHIP], [0.0, 0.0], 4.0);
            let t = text_input("Search in Your Library", v).id("libfind");
            let t = t.size(14);
            let t = t.on_input(|v| {
                task(move |a| {
                    a.lib_find = Some(v.clone());
                    a.lib_top()
                })
            });
            let t = t.on_submit(Message::Noop).style(style);
            let t = t.line_height(text::LineHeight::Absolute(18.0.into()));
            let t = t.padding(iced::Padding::new(7.0).left(32).right(28));
            let t = t.width(Fill);
            let close = container(icon_btn(i::X, 14.0, find)).align_right(Fill);
            let close = close.center_y(Fill);
            container(stack![t, x, close]).max_width(188).into()
        }
    };
    let icon = pages::LIB_VIEWS[view as usize];
    let label = pages::LIB_SORTS[sort as usize];
    let order = picker(app, MenuKind::LibSort, label, icon).padding([4, 8]);
    let order = tip(order, "Change the sort order", Bottom);
    let gap = app.lib_find.is_none().then(|| Space::new().width(Fill));
    let tools = row![field].push(gap).push(order);
    let tools = tools.spacing(8).align_y(Center).width(Fill);
    let tools = (!mini).then(|| container(tools).padding([0, 8]));
    let (old_y, old_h) = app.lib_scroll;
    let list = scroll(list).id("library").height(Fill);
    let list = list.on_scroll(move |v| {
        let (y, h) = (v.absolute_offset().y, v.bounds().height);
        match (y / rh) as usize != (old_y / rh) as usize || (h - old_h).abs() > 0.5 {
            true => act(move |a| a.lib_scroll = (y, h)),
            false => Message::Noop,
        }
    });
    let head = container(head).padding(iced::Padding::new(8.0).bottom(if mini { 3 } else { 4 }));
    let body = column![head, chips, column![tools, list].spacing(8)];
    let body = container(body.spacing(12).padding(8)).width(w);
    let on = act(|a| {
        let h = a.hover.take().filter(|h| h.starts_with("lib"));
        a.hover = h.or(Some("lib".into()));
    });
    let off = act(|a| a.hover = a.hover.take().filter(|h| !h.starts_with("lib")));
    let m = mouse_area(body.height(Fill)).on_enter(on);
    m.on_exit(off).into()
}

fn player_bar(app: &App) -> El<'_> {
    let song = app.current_song();
    fn side(t: impl Into<El<'static>>, on: bool, label: &'static str, m: Message) -> El<'static> {
        let dot = theme::block(4, 4, ACCENT, 2.0);
        let dot = on.then(|| container(dot).center_x(Fill).align_bottom(Fill));
        let b = theme::sq(stack![container(t).center(Fill)].push(dot), 32.0);
        let b = b.style(theme::link(if on { ACCENT } else { SUB }));
        tip(b.on_press(m), label, Top)
    }
    let room = (app.view_size().0 - 16.0) * 0.3 - 8.0;
    let tw = (room - 112.0).min(200.0);
    let left = song.filter(|_| !app.full).map(|s| {
        let on = app.is_starred(&s.id, s.starred);
        let radio = !s.url.is_empty();
        let title = theme::ulink(&*s.title, tw, 14.0, Medium, TEXT, album_of(s));
        let label = ["Add to Liked Songs", "Remove from Liked Songs"][usize::from(on)];
        let like = Message::Star(2, vec![s.id.clone()], !on);
        let art = btn(cover(app, &s.cover, 56.0, false), Message::Panel(1));
        let lines = column![title, artists_line(&s.artists, 12.0, tw, SUB)].spacing(2);
        let heart = (!radio).then(|| side(theme::saved(on, 16.0), false, label, like));
        let text = row![lines, heart].spacing(12).align_y(Center);
        row![art, text].spacing(16).align_y(Center)
    });
    let len = song.map_or(0.0, |s| s.duration);
    let dur = len.max(1.0);
    let rest = app.cfg.settings.remaining;
    let bar = move |pos: f32| -> El<'_> {
        let (now, pos) = match len > 0.0 {
            true => (pos.min(dur), pos.min(dur)),
            false => (pos, 0.0),
        };
        let total = match rest && len > 0.0 {
            true => format!("-{}", fmt_dur(dur - pos)),
            false => fmt_dur(len),
        };
        let total = button(txt(total, 12.0)).width(50).padding(0);
        let total = total.style(theme::link(SUB));
        let total = total.on_press(set(|s, b| s.remaining = b, !rest));
        let seek = slider(0.0..=dur, pos, |v| {
            task(move |a| {
                match a.seek_preview.is_some()
                    || crate::app::DOWN.load(std::sync::atomic::Ordering::Relaxed)
                {
                    true => {
                        a.seek_preview = Some(v);
                        iced::Task::none()
                    }
                    false => a.update(Message::Seek(v)),
                }
            })
        });
        let seek = seek
            .step(0.01f32)
            .on_release(task(|a| {
                iced::Task::batch(a.seek_preview.take().map(|v| a.update(Message::Seek(v))))
            }))
            .style(theme::seek);
        let seek = wrap(seek, Mode::Scrub(pos, dur));
        let at = txt(fmt_dur(now), 12.0)
            .color(SUB)
            .width(50)
            .align_x(iced::Right);
        row![at, seek, total].spacing(8).align_y(Center).into()
    };
    let run = app.playing && !app.hidden && app.seek_preview.is_none();
    let progress: El = match song.filter(|s| s.url.is_empty()) {
        None => {
            let rail = theme::block(Fill, 4, theme::TRACK, 2.0);
            let none = || sub("-:--", 12.0).width(50);
            let row = row![none().align_x(iced::Right), rail, none()].spacing(8);
            container(row.align_y(Center)).center_y(16).into()
        }
        Some(_) => live(app.clock(app.seek_preview), run, bar),
    };
    let playing = usize::from(app.playing);
    let glyph = i([i::PLAY, i::PAUSE][playing], 16.0);
    let bg = song.map_or(TEXT.scale_alpha(0.3), |_| TEXT);
    let play = theme::sq(glyph.color(BG).center(), 32.0).style(theme::solid([bg; 3], BG));
    let play = grow(play.on_press(Message::Toggle), 0.0);
    let play = mouse_area(play).on_enter(act(|a| a.ready(true)));
    let play = tip(play, ["Play", "Pause"][playing], Top);
    let ic = |c| i(c, 16.0);
    let dim = song.is_none().then_some(SUB.scale_alpha(0.3));
    let dic = |c| ic(c).color_maybe(dim);
    let (on, rep) = (app.shuffle.is_some(), usize::from(app.repeat));
    let shuffle = ["Enable shuffle", "Disable shuffle"][usize::from(on)];
    let repeat = ["Enable repeat", "Enable repeat one", "Disable repeat"][rep];
    let repeat_icon = dic([i::REPEAT, i::REPEAT, i::REPEAT1][rep]);
    let controls = row![
        side(dic(i::SHUFFLE), on, shuffle, Message::Shuffle),
        side(dic(i::PREV), false, "Previous", Message::Prev),
        container(play).padding([0, 8]),
        side(dic(i::NEXT), false, "Next", Message::Next(true)),
        side(repeat_icon, rep > 0, repeat, act(App::repeat)),
    ];
    let center = column![controls.spacing(8).align_y(Center), progress];
    let center = center.spacing(8).align_x(Center).max_width(722);
    let vol = if app.muted { 0.0 } else { app.volume };
    let level = usize::from(vol > 0.0) + usize::from(vol >= 0.5);
    let vol_icon = ic([i::MUTE, i::VOL1, i::VOL2][level]);
    let lyrics = app.route == "lyrics";
    let fixed = [184.0, 108.0][usize::from(app.full)];
    let device = room - fixed >= 56.0;
    let vw = (room - fixed + [36.0, 0.0][usize::from(device)]).min(93.0);
    let volume = slider(0.0..=1.0, vol, Message::Vol).step(0.01f32).width(vw);
    let volume = mouse_area(volume.style(theme::seek)).on_scroll(|d| match d {
        ScrollDelta::Lines { y, .. } => Message::Step(true, y.clamp(-1.0, 1.0)),
        ScrollDelta::Pixels { y, .. } => Message::Step(true, y.clamp(-60.0, 60.0) / 60.0),
    });
    let words = match (lyrics, app.hi > 0) {
        (false, _) => Message::Nav("lyrics".into()),
        (true, true) => Message::Back,
        (true, false) => Message::Nav("home".into()),
    };
    let mute = if app.muted { "Unmute" } else { "Mute" };
    let hot = app.hover.as_deref() == Some("queue");
    let (p2, p3) = (app.panel == 2, app.panel == 3);
    let q = [[SUB, TEXT][usize::from(hot)], ACCENT][usize::from(p2)];
    let queue = side(ic(i::LINES).color(q), p2, "Queue", Message::Panel(2));
    let panels = row![
        song.map(|_| side(ic(i::LYRICS), lyrics, "Lyrics", words)),
        hov(mouse_area(queue), "queue".into(), None),
    ];
    let connect = Message::Panel(3);
    let device = device.then(|| side(ic(i::DEVICE), p3, "Connect to a device", connect));
    let right = row![
        (!app.full).then_some(panels),
        device,
        side(vol_icon, false, mute, act(|a| a.muted = !a.muted)),
        volume,
        Space::new().width(8),
        match (app.full, song) {
            (false, None) => container(dic(i::FULL)).center(32).into(),
            (full, _) => side(
                ic([i::FULL, i::WINDOW][usize::from(full)]),
                false,
                ["Full screen", "Exit full screen"][usize::from(full)],
                task(move |a| a.set_full(!full)),
            ),
        },
    ];
    let right = container(right.align_y(Center)).align_right(FillPortion(3));
    let left = container(left).padding(padding::left(8));
    let left = left.width(FillPortion(3));
    let bar = row![left, container(center).center_x(FillPortion(4)), right];
    bar.align_y(Center).padding([0, 8]).height(72).into()
}

fn modal<'a>(app: &'a App, id: &str, kind: u8) -> El<'a> {
    let pl = app.playlist(id);
    let action = |label: &'static str, bg: [Color; 3], fg: Color, x: u16, m: Option<Message>| {
        let b = button(bold(label, 16.0)).style(theme::solid(bg, fg));
        let b = b.padding([14, x]).on_press_maybe(m.clone());
        focusable(b, m, 500.0, Some("layer"))
    };
    let shut = |b: Btn<'a, Message>| {
        let m = Some(Message::MenuClose);
        focusable(b.on_press(Message::MenuClose), m, 16.0, Some("layer"))
    };
    let close = shut(tool_btn(i(i::X, 20.0), Message::MenuClose));
    let style = fill(theme::MENU, 8.0);
    if kind == 8 {
        let rows = pages::quick(app);
        let shut = |m: Message| {
            task(move |a| {
                let close = a.update(Message::MenuClose);
                close.chain(a.update(m.clone()))
            })
        };
        let pick = rows
            .get(app.quick_at)
            .map(|(_, f)| [f.6.clone(), f.7.clone()]);
        let open = task(move |a| {
            let mods = crate::app::MODS.load(std::sync::atomic::Ordering::Relaxed);
            let shift = iced::keyboard::Modifiers::from_bits_truncate(mods).shift();
            let m = pick.clone().map(|p| p[usize::from(shift)].clone());
            let close = a.update(Message::MenuClose);
            close.chain(iced::Task::batch(m.map(|m| a.update(m))))
        });
        let dark = move |t: &iced::Theme, s| iced::widget::text_input::Style {
            value: BG,
            icon: BG,
            placeholder: color!(0x6a6a6a),
            selection: BG.scale_alpha(0.2),
            ..theme::input([TEXT; 2], [theme::CLEAR; 2], [0.0; 2], 24.0)(t, s)
        };
        let q = app.quick.as_deref().unwrap_or("");
        let field = text_input("What do you want to play?", q).id("layer");
        let field = field.icon(theme::glass(24.0, 12.0)).style(dark).size(16);
        let field = field.padding(iced::Padding::new(13.0).left(13.0));
        let field = field.line_height(text::LineHeight::Absolute(22.0.into()));
        let field = field.on_input(|v| task(move |a| a.type_search(v.clone(), 2, false)));
        let field = field.on_submit(open).font(theme::fw(Medium));
        let hint = |keys: &[&str], label| -> El<'a> {
            let keys = keys.iter().map(|k| caps(k, 12.0, SUB).into());
            row![
                Row::with_children(keys).spacing(4),
                txt(label, 12.0).color(SUB)
            ]
            .spacing(4)
            .align_y(Center)
            .into()
        };
        let hints = row![
            hint(&["\u{2191}", "\u{2193}"], "Navigate"),
            container(hint(&["Enter"], "Open")).center_x(Fill),
            hint(&["Shift", "Enter"], "Play"),
        ];
        let list = rows.into_iter().enumerate().map(|(n, ((k, _), f))| {
            let (cid, name, line, _, _, live, nav, ..) = f;
            let fg = [TEXT, ACCENT][usize::from(live)];
            let by = line.split_once(pages::DOT).map_or("", |x| x.1);
            let tag = ["Artist", "Album", "Track", "Playlist"][k];
            let tw = 675.0 - 17.0 - 40.0 - 16.0 - 100.0;
            let by = (!by.is_empty()).then(|| {
                theme::ell(by.to_owned(), tw, 14.0, iced::font::Weight::Normal).color(SUB)
            });
            let text = column![theme::ell(name, tw, 16.0, Medium).color(fg)].push(by);
            let tag = container(txt(tag, 14.0).color(SUB)).padding([4, 8]);
            let tag = tag.style(fill(theme::tint(0.1), 4.0));
            let line = row![cover(app, cid, 40.0, k == 0), text.width(Fill), tag];
            let line = line.spacing(16).align_y(Center).height(Fill);
            let on = theme::tint([0.0, 0.1][usize::from(n == app.quick_at)]);
            let b = button(line).padding([0, 17]).width(675).height(64);
            let b = b.style(theme::btn(
                [on, theme::tint(0.1), theme::tint(0.1)],
                [TEXT; 3],
                4.0,
            ));
            b.on_press(shut(nav)).into()
        });
        let list = scroll(Column::with_children(list).width(706)).id("quick list");
        let top = column![field, container(hints).padding([0, 16])].spacing(16);
        let top = container(top).padding(padding::right(16));
        let body = column![top, list.height(Fill)].spacing(16);
        let body = container(body.padding(iced::Padding::new(16.0).right(0).bottom(0)));
        let body = body
            .width(722)
            .height((app.view_size().1 - 64.0).min(800.0));
        return body.style(fill(color!(0x181818), 8.0)).into();
    }
    if kind == 3 {
        let caps = |id: &str| {
            let c = crate::app::key_label(app.binding(id));
            caps(if c.is_empty() { "Not set" } else { &c }, 16.0, TEXT)
        };
        let line = |k: &crate::app::KeyAction| -> El<'a> {
            let what = txt(k.1, 16.0).width(Fill);
            row![what, caps(k.0)].align_y(Center).height(32).into()
        };
        let mut keys = crate::app::KEYS.iter();
        let groups = crate::app::KEY_GROUPS.iter().map(|&(name, n)| {
            let rows = Column::with_children(keys.by_ref().take(n).map(line));
            column![bold(name, 24.0), rows.spacing(16)]
                .spacing(16)
                .into()
        });
        let list = Column::with_children(groups).spacing(24);
        let list = scroll(list.padding(padding::right(16))).height(Fill);
        let head = row![bold("Keyboard Shortcuts", 32.0)];
        let hint = row![
            txt("Press", 16.0),
            caps("shortcuts"),
            txt("to open or close this dialog.", 16.0)
        ];
        let top = column![
            head.align_y(Center).height(42),
            hint.spacing(6).align_y(Center)
        ]
        .spacing(12);
        let top = container(top).padding(iced::Padding::new(24.0).top(23).bottom(18));
        let list = container(list).padding(iced::Padding::new(24.0).top(22));
        let x = shut(tool_btn(i(i::X, 32.0), Message::MenuClose));
        let x = container(x).align_right(Fill);
        let x = x.padding(iced::Padding::ZERO.top(16).right(17));
        let body = stack![column![top, pages::rule(), list], x];
        let h = (app.view_size().1 - 218.0).max(300.0);
        let body = container(body).width(500).height(h);
        return body.style(fill(ELEVATED, 4.0)).into();
    }
    if kind == 6 {
        let Some((a, _)) = app.data::<(Artist, Vec<crate::api::Album>)>(&format!("artist:{id}"))
        else {
            return Space::new().into();
        };
        let bio = app.data::<crate::api::Info>(&format!("info:{id}"));
        let bio = bio.map_or(String::new(), |i| pages::plain(&i.biography));
        let pic = app
            .covers
            .get(&format!("b18:{}", app.artist_cover(id)), 640);
        let pic = pic.map(|h| {
            let img = image(h).width(Fill).height(432);
            let img = img.border_radius(iced::border::Radius::new(8.0).bottom(0.0));
            img.content_fit(iced::ContentFit::Fill)
        });
        let dark = BG.scale_alpha(0.7);
        let x = theme::sq(i(i::X, 16.0).center(), 32.0);
        let x = shut(x.style(theme::solid([dark, BG.scale_alpha(0.8), dark], TEXT)));
        let top = stack![
            container(pic).width(Fill).height(432),
            container(x).align_right(Fill).padding(16)
        ];
        let stats = [
            (a.album_count, "Albums"),
            (a.song_count, "Songs"),
            (a.play_count, "Plays"),
        ];
        let stats = stats
            .into_iter()
            .filter(|s| s.0 > 0)
            .map(|(n, l)| column![bold(fmt_n(n as usize), 32.0), sub(l, 14.0)].into());
        let stats = Column::with_children(stats).spacing(40);
        let body = row![stats.width(180), sub(bio, 16.0).width(Fill)].padding(40);
        let body = scroll(column![top, body]);
        let h = app.view_size().1 * 0.7;
        let body = container(body).width(768).height(h);
        return body.style(fill(theme::PANEL, 8.0)).into();
    }
    if kind == 5 {
        let key = format!("song:{id}");
        let v = app.data::<serde_json::Value>(&key);
        let val = |k: &str| -> Option<String> {
            let x = v?.get(k)?;
            let s = match k {
                "size" => format!("{:.1} MB", x.as_f64()? / 1e6),
                "duration" => fmt_dur(x.as_f64()? as f32),
                "created" | "played" => pages::date(x.as_str()?, false),
                "playCount" => {
                    let local = app.plays.get(id).copied().unwrap_or(0) as u64;
                    fmt_n(local.max(x.as_u64()?) as usize)
                }
                "displayAlbumArtist" if v?.get("displayArtist") == Some(x) => return None,
                _ => x.as_str().map_or_else(|| x.to_string(), String::from),
            };
            let unit = match k {
                "bitRate" => " kbps",
                "samplingRate" => " Hz",
                "bitDepth" => " bits",
                "trackGain" | "albumGain" => " dB",
                _ => "",
            };
            (!s.is_empty() && s != "0").then(|| s + unit)
        };
        let groups = "Artist:Artist displayArtist,Album artist displayAlbumArtist;\
            Composition & Lyrics:Composer displayComposer;\
            Your listening:Plays playCount,Last played played,Added created;\
            Song:Album album,Genre genre,Year year,Disc discNumber,Track track,\
            Duration duration,BPM bpm,Comment comment;\
            File:Format suffix,Bit rate bitRate,Sample rate samplingRate,\
            Bit depth bitDepth,Channels channelCount,Size size,\
            Track gain trackGain,Album gain albumGain,Path path";
        let groups = groups.split(';').filter_map(|g| {
            let (name, fields) = g.split_once(':').expect("name and fields");
            let rows: Vec<El> = fields
                .split(',')
                .filter_map(|f| {
                    let (label, k) = f.rsplit_once(' ').expect("label and key");
                    let t = txt(val(k)?, 16.0).wrapping(text::Wrapping::WordOrGlyph);
                    Some(column![t, sub(label, 14.0)].spacing(2).into())
                })
                .collect();
            let rows = (!rows.is_empty()).then(|| Column::with_children(rows));
            rows.map(|r| column![bold(name, 20.0), r.spacing(16)].spacing(16).into())
        });
        let note = match app.data::<String>(&key) {
            Some(e) => Some(sub(e.clone(), 14.0)),
            None => v.is_none().then(|| sub("Loading the song details.", 14.0)),
        };
        let list = Column::with_children(groups).push(note).spacing(32);
        let list = scroll(list.padding([24, 24]).width(Fill)).height(Fill);
        let title = v.and_then(|v| v["title"].as_str()).unwrap_or_default();
        let head = row![bold("Song details", 24.0).width(Fill), close].align_y(Center);
        let head = column![head, theme::ell(title, 392.0, 16.0, Bold)];
        let body = column![container(head).padding(24), pages::rule(), list];
        let body = container(body).width(440).height(542);
        return body.style(fill(theme::PANEL, 8.0)).into();
    }
    if [2, 4, 7].contains(&kind) {
        let name = pl.map_or("", |p| p.name.as_str());
        let b = theme::fw(Bold);
        let red = [color!(0xe91429), color!(0xd81326), color!(0xa60e1d)];
        let green = [ACCENT, color!(0x3be477), color!(0x1abc54)];
        let n = app.queue.len();
        let no = ("Cancel", Message::MenuClose);
        let (title, no, label, ok, bg, fg, spans) = match (kind, &app.held) {
            (7, Some(Message::PlAdd(pid, ids))) => {
                let have = app.data::<(Playlist, Vec<Song>)>(&format!("playlist:{pid}"));
                let have = have.map_or(&[][..], |p| &p.1[..]);
                let new = ids.iter().filter(|id| !have.iter().any(|s| &s.id == *id));
                let new: Vec<_> = new.cloned().collect();
                let (some, yes, ok, text) = match new.is_empty() {
                    true => ("Add anyway", "Don't add", Message::MenuClose, "This is"),
                    false => (
                        "Add all",
                        "Add new ones",
                        Message::PlAdd(pid.clone(), new),
                        "Some of these are",
                    ),
                };
                (
                    "Already added",
                    (some, Message::Confirm),
                    yes,
                    ok,
                    green,
                    BG,
                    vec![
                        text::Span::new(format!("{text} already in the playlist ")),
                        text::Span::new(name).font(b),
                        text::Span::new("."),
                    ],
                )
            }
            (2, _) => (
                "Delete from Your Library?",
                no,
                "Delete",
                Message::PlDel(id.into()),
                red,
                TEXT,
                vec![
                    text::Span::new("This will delete "),
                    text::Span::new(name).font(b),
                    text::Span::new(" from "),
                    text::Span::new("Your Library.").font(b),
                ],
            ),
            _ => (
                "Replace the queue?",
                no,
                "Replace",
                Message::Confirm,
                green,
                BG,
                vec![text::Span::new(format!(
                    "This removes the {n} songs that are in the queue now."
                ))],
            ),
        };
        let msg = text::Rich::<(), Message>::with_spans(spans)
            .size(14)
            .color(BG);
        let cancel = action(no.0, [theme::CLEAR; 3], BG, 0, Some(no.1));
        let ok = action(label, bg, fg, 32, Some(ok));
        let buttons = row![Space::new().width(Fill), cancel, ok].spacing(16);
        let buttons = buttons.align_y(Center).padding(padding::top(24));
        let title = bold(title, 24.0).color(BG);
        let body = column![title, msg, buttons].spacing(8);
        let body = body.width(420).padding(32);
        return container(body).style(fill(TEXT, 8.0)).into();
    }
    let name = app.new_pl.trim().to_string();
    let editor = app.new_pl_desc.as_ref().expect("an open editor");
    let (named, desc) = (!name.is_empty(), editor.text().trim().to_string());
    let public = app.new_pl_public;
    let ok = named.then(|| Message::Edit(id.into(), name, desc, public));
    let edge = color!(0x535353);
    let field = theme::input([theme::MENU_HOVER; 2], [edge; 2], [0.0, 1.0], 4.0);
    let name = text_input("Add a name", &app.new_pl).id("layer");
    let name = name.on_input(|v| act(move |a| a.new_pl.clone_from(&v)));
    let name = name.on_submit_maybe(ok.clone()).style(field);
    let error = (!named).then(|| txt("Enter a name.", 12.0).color(theme::ERR));
    let name = column![name.padding(11).size(14), error].spacing(6);
    let desc = text_editor(editor).id("layer");
    let desc = desc.placeholder("Add an optional description");
    let desc = desc
        .on_action(|e| {
            act(move |a| {
                let editor = a.new_pl_desc.as_mut().expect("an open editor");
                editor.perform(e.clone());
            })
        })
        .height(124)
        .padding(8)
        .size(14);
    let desc = desc.style(move |t, s| {
        let w = f32::from(u8::from(matches!(s, text_editor::Status::Focused { .. })));
        let mut st = text_editor::default(t, s);
        (st.background, st.placeholder, st.value) = (theme::MENU_HOVER.into(), SUB, TEXT);
        (st.border, st.selection) = (
            Border::default().color(edge).width(w).rounded(4.0),
            theme::tint(0.3),
        );
        st
    });
    let art = cover(app, pl.map_or("", |p| &*p.cover), 180.0, false);
    let white = [TEXT, color!(0xf0f0f0), color!(0xf0f0f0)];
    let (c, label) = [(i::GLOBE, "Make public"), (i::LOCK, "Make private")][usize::from(public)];
    let flip = act(|a| a.new_pl_public ^= true);
    let flip = theme::pill_btn(row![i(c, 16.0), bold(label, 14.0)].spacing(8), flip);
    let flip = grow(
        flip.padding(iced::Padding::new(6.0).left(11).right(15)),
        0.0,
    );
    let save = row![
        flip,
        Space::new().width(Fill),
        action("Save", white, BG, 32, ok)
    ];
    let save = save.align_y(Center);
    let head = row![bold("Edit details", 24.0).width(Fill), close].align_y(Center);
    let fields = row![art, column![name, desc].spacing(16)].spacing(16);
    let fields = fields.padding(padding::right(9));
    let body = column![
        column![head, fields].spacing(24),
        save.padding(padding::right(9))
    ];
    let body = body.spacing(8).width(524);
    let body = body.padding(iced::Padding::new(24.0).top(22).right(15));
    container(body).style(style).into()
}

pub fn view(app: &App) -> El<'_> {
    if app.session.is_none() {
        return pages::login(app);
    }
    let scrim = |c: Color| {
        let s = mouse_area(theme::block(Fill, Fill, c, 0.0)).on_press(Message::MenuClose);
        let s = s.on_right_press(Message::MenuClose);
        s.interaction(Interaction::Idle)
    };
    let shield = |e| {
        mouse_area(e)
            .on_press(Message::Noop)
            .on_right_press(Message::Noop)
            .interaction(Interaction::Idle)
    };
    let modal = app.modal.as_ref().map(|(id, kind)| {
        let card = container(shield(modal(app, id, *kind))).center(Fill);
        let dim = if matches!(kind, 2 | 4) { 0.5 } else { 0.7 };
        stack![scrim(BG.scale_alpha(dim)), card]
    });
    let menu = app.menu.as_ref().map(|m| {
        let (ww, wh) = app.view_size();
        let (el, w, h) = pages::menu(app, m, 0);
        let x = [m.x, m.x + m.dx - w][usize::from(m.x + w + 8.0 > ww)];
        let y = [m.y, m.y - 2.0 * m.dy - h][usize::from(m.y + h + 8.0 > wh)];
        let (x, y) = (x.min(ww - w - 8.0).max(8.0), y.min(wh - h - 8.0).max(8.0));
        let child = (m.sub > 0).then(|| {
            let (el, sw, sh) = pages::menu(app, m, m.sub);
            let sx = [x + w - 4.0, x - sw + 4.0][usize::from(x + w + sw + 4.0 > ww)];
            let sy = y + ((m.sub_y - y - 4.0) / 40.0).floor() * 40.0;
            let sy = sy.min(wh - sh - 8.0).max(8.0);
            container(shield(el)).padding(padding::top(sy).left(sx.max(8.0)))
        });
        let at = padding::top(y).left(x);
        stack![scrim(theme::CLEAR), container(shield(el)).padding(at)].push(child)
    });
    let toast = app.toast.as_ref().map(|(_, t)| {
        let t = txt(t, 14.0).font(theme::fw(Medium)).color(BG);
        let t = container(t).padding([12, 16]).style(fill(TEXT, 8.0));
        let t = container(t).center_x(Fill).align_bottom(Fill);
        t.padding(padding::bottom(104))
    });
    let over = [modal, menu].into_iter().flatten().map(El::from);
    let over = over.chain(toast.map(El::from));
    if app.full {
        let s = app.current_song();
        let top = s.and_then(|s| app.covers.color(&s.cover));
        let w = app.view_size().0 - 428.0;
        let info = s.map(|s| {
            let lines = column![theme::ell(&*s.title, w, 64.0, Black)];
            let lines = lines
                .push(artists_line(&s.artists, 24.0, w, TEXT))
                .spacing(8);
            row![cover(app, &s.cover, 300.0, false), lines]
                .spacing(32)
                .align_y(iced::Bottom)
        });
        let from = s.map(|_| column![txt("Playing from", 12.0), bold(&app.source, 14.0)]);
        let body = column![from.map(|f| f.spacing(4)), Space::new().height(Fill)].push(info);
        let body = column![body.padding(48).height(Fill), player_bar(app)];
        let bg = [(0.0, top.unwrap_or(ELEVATED)), (1.0, BG)];
        let body = back(&bg, 0.0, body);
        return stack![body].extend(over).into();
    }
    let (page, sticky) = pages::route(app);
    let mut scroll = scroll(page).id(SCROLL).height(Fill);
    if !matches!(app.route.as_str(), "lyrics" | "settings") {
        let ((old_y, old_h), step) = (app.scroll(), app.row_h());
        let (t0, t1) = (pages::grid_y(app) - 120.0, pages::hero_h(app) - 24.0);
        let t2 = pages::banner_h(app) - 24.0;
        let t3 = pages::list_y(app) - pages::HEAD - 64.0;
        let key = move |y: f32| ((y / step) as usize, y > t0, y > t1, y > t2, y > t3);
        scroll = scroll.on_scroll(move |v| {
            let (y, b) = (v.absolute_offset().y, v.bounds().height);
            let c = v.content_bounds().height;
            app.at.set(y);
            match key(y) != key(old_y) || (b - old_h).abs() > 0.5 {
                true => Message::Scrolled(y, b, c),
                false => Message::Noop,
            }
        });
    }
    let main = stack![scroll].extend(sticky);
    let main = container(main).width(Fill).height(Fill).clip(true);
    let gap = || theme::block(8, Fill, BG, 0.0);
    let grip = |n| {
        let g = mouse_area(gap());
        let g = g.interaction(Interaction::ResizingHorizontally);
        g.on_press(Message::Drag(Some(n)))
    };
    let right: El = if app.panel > 0 {
        let p = [
            pages::now_playing,
            pages::queue_panel,
            pages::device_panel,
            pages::add_panel,
        ][app.panel as usize - 1](app);
        row![grip(1), container(p).width(app.right_w()).height(Fill)].into()
    } else {
        let show = icon_btn(i::LEFT, 16.0, Message::Panel(1));
        let show = tip(show, "Show Now Playing view", Left);
        row![gap(), container(show).center_x(40).center_y(Fill)].into()
    };
    let panels = row![gap(), lib_panel(app), grip(0), main].push(right);
    let black = |e| container(e).style(fill(BG, 0.0));
    let bottom = container(player_bar(app))
        .padding(padding::top(2))
        .center_y(88);
    let (top, bottom) = (black(top_bar(app)), black(bottom.into()));
    let panels = panels.push((app.panel > 0).then(gap));
    let base = column![top, panels.height(Fill), bottom];
    let caps = |w: f32| {
        let cap = |k: usize| image(CAPS[k].clone()).width(8).height(8);
        let r = |a, b| row![cap(a), Space::new().width(Fill), cap(b)];
        column![r(0, 1), Space::new().height(Fill), r(2, 3)].width(w)
    };
    let gap = || Space::new().width(8);
    let right = match app.panel > 0 {
        true => container(caps(app.right_w())),
        false => container(caps(48.0)).width(40).clip(true),
    };
    let caps = row![gap(), caps(app.lib_w()), gap(), caps(app.pane_w()), gap()].push(right);
    let pad = |h| Space::new().height(h);
    let caps = column![pad(64), caps.height(Fill), pad(88)];
    let tag = app.hover.as_deref().unwrap_or_default();
    let page = iced::widget::sensor(stack![base, caps].extend(over)).key_ref(tag);
    match tag.split_once(':') {
        Some(("tile" | "lib", route))
            if route.contains(':') && route != app.route && !app.hidden =>
        {
            page.delay(std::time::Duration::from_millis(150))
                .on_show(move |_| Message::Warm(route.into()))
                .into()
        }
        _ => page.into(),
    }
}

#[cfg(test)]
#[test]
fn sidebar_caches_sorted_filtered_rows() {
    let mut a = App::default();
    let lib = Lib {
        albums: ["z", "a"]
            .map(|name| crate::api::Album {
                id: name.into(),
                name: name.into(),
                ..Default::default()
            })
            .into(),
        ..Default::default()
    };
    a.cache.insert(
        "lib".into(),
        (std::time::Instant::now(), std::sync::Arc::new(lib)),
    );
    let first = |a: &App, q: &str| lib_rows(a, q, 0).0[0].1.to_string();
    assert_eq!(first(&a, ""), "z");
    a.cfg.settings.lib_sort = 1;
    assert_eq!(first(&a, ""), "a");
    a.cfg.settings.pins.push("album:z".into());
    assert_eq!(first(&a, ""), "z");
    assert_eq!(first(&a, "a"), "a");
    a.lib_filter = 3;
    assert!(lib_rows(&a, "", 0).0.is_empty());
    a.lib_filter = 0;
    a.cache.insert(
        "lib".into(),
        (
            std::time::Instant::now(),
            std::sync::Arc::new(Lib::default()),
        ),
    );
    assert!(lib_rows(&a, "", 0).0.is_empty());
}
