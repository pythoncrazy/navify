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
                (k != 1.0)
                    .then(|| Transformation::translate(o.x, o.y) * Transformation::scale(k) * back)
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
                pass(w, c0, &wheel(y * 120.0), c, sh, false);
                return;
            }
            ring.at = c.position().expect("the cursor is on the window");
            if ring.y * y < 0.0 {
                (ring.y, ring.due) = (0.0, None);
            }
            ring.y += y * 120.0;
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
    fn mouse_interaction(&self, t: &Tree, l: Layout, c: Cursor, v: &Rect, r: &R) -> Interaction {
        let held = matches!(self.mode, Mode::Pane) && t.state.downcast_ref::<Ring>().hold;
        if held || matches!(self.mode, Mode::Rise(..)) {
            return Interaction::None;
        }
        let w = self.el.as_widget();
        w.mouse_interaction(&t.children[0], l, c, v, r)
    }
}
