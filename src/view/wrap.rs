use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use iced::advanced::image::{Handle, Image, Renderer as _};
use iced::advanced::text::{self, Renderer as _};
use iced::advanced::widget::{Id, Operation, Tree, Widget, operation::Focusable, tree};
use iced::advanced::{
    self, Clipboard, Layout, Renderer as _, clipboard, layout, overlay, renderer,
};
use iced::font::Weight::Medium;
use iced::keyboard::{Event::KeyPressed, Event::ModifiersChanged, Key, Modifiers, key::Named};
use iced::mouse::{Button, Cursor, Event::*, Interaction, ScrollDelta};
use iced::window::Event::{RedrawRequested, Resized, Unfocused};
use iced::{Border, Color, Event, Fill, Length, Point, Radians, Rectangle, Renderer, Size, Theme};
use iced::{Transformation, Vector, border, color, widget::Space};

use super::{El, GLOW, GLOW_ROUND, Message, PANEL_CORNER, PLAYER_BAR, fmt_dur};
use crate::api::PARAGRAPHS;
use crate::app::with;
use crate::app::{ANCHOR, App, CURSOR, DOWN, MODS, PICKED, SHIFT, STILL, act, bits, point, task};
use crate::pages::LYRIC_FREE;
use crate::theme::{self, CHIP, CLEAR, TEXT, either};

type Build<'a> = Box<dyn Fn(f32) -> El<'a> + 'a>;
type Shell<'a> = advanced::Shell<'a, Message>;
type Page = (Rectangle, Rectangle, f32);

const FRAME: Duration = Duration::from_millis(16);
const NOTCH: f32 = 120.0;
const RISE_PX: f32 = 8.0;
const RISE_SECS: f32 = 0.3;
const WARM_DELAY: Duration = Duration::from_millis(100);

pub enum Mode<'a> {
    Focus(Option<Message>, f32, Option<Id>),
    Live(Box<dyn Fn() -> f32>, Build<'a>, bool, f32),
    Root(bool, usize, bool),
    Pane,
    Rows(usize, bool),
    Bands([(f32, Color); 3], u8, Option<f32>),
    Turned(Handle, f32),
    Glow(bool),
    Shadow(f32),
    Grow(f32),
    Rise(Build<'a>, bool),
    Scrub(f32, f32),
    Warm(String),
    Pick,
}

pub(super) struct Wrap<'a>(pub(super) El<'a>, pub(super) Mode<'a>);

enum State {
    Focus(bool),
    Rows(usize),
    Scrub(Option<Point>),
    Root(Box<Glide>),
    Rise(f32, Option<Instant>),
    Pane(bool, f32, Option<Instant>),
    Warm(String, bool, Option<Instant>),
}

impl Focusable for State {
    fn is_focused(&self) -> bool {
        matches!(self, Self::Focus(true))
    }
    fn focus(&mut self) {
        *self = Self::Focus(true);
    }
    fn unfocus(&mut self) {
        *self = Self::Focus(false);
    }
}

struct Flat<'a>(&'a mut dyn Clipboard);

impl Clipboard for Flat<'_> {
    fn read(&self, kind: clipboard::Kind) -> Option<String> {
        self.0.read(kind).map(|t| t.replace(PARAGRAPHS, " "))
    }
    fn write(&mut self, kind: clipboard::Kind, contents: String) {
        self.0.write(kind, contents);
    }
}

struct Child<'a>(
    &'a mut dyn Widget<Message, Theme, Renderer>,
    &'a mut Tree,
    Layout<'a>,
    &'a Renderer,
    &'a mut dyn Clipboard,
    &'a Rectangle,
);

impl Child<'_> {
    fn send(&mut self, event: &Event, at: Cursor, shell: &mut Shell, glide: bool) -> bool {
        let mut messages = Vec::new();
        let mut inner = Shell::new(&mut messages);
        self.0.update(
            self.1, event, self.2, at, self.3, self.4, &mut inner, self.5,
        );
        let captured = inner.is_event_captured();
        if !glide {
            if captured {
                shell.capture_event();
            }
            shell.request_redraw_at(inner.redraw_request());
        }
        if inner.is_layout_invalid() {
            shell.invalidate_layout();
        }
        if inner.are_widgets_invalid() {
            shell.invalidate_widgets();
        }
        shell.request_input_method(inner.input_method());
        for m in messages.into_iter().filter(|m| !matches!(m, Message::Noop)) {
            shell.publish(m);
        }
        captured
    }
    fn wheel(&mut self, y: f32, at: Cursor, shell: &mut Shell, glide: bool) -> bool {
        let delta = ScrollDelta::Pixels { x: 0.0, y };
        self.send(&Event::Mouse(WheelScrolled { delta }), at, shell, glide)
    }
    fn find(&mut self, lyric: bool, y: Option<f32>) -> (Option<Page>, Option<Rectangle>) {
        App::find_scroll(lyric, y, |op| self.0.operate(self.1, self.2, self.3, op))
    }
    fn page(&mut self) -> Option<Page> {
        self.find(false, None).0
    }
}

#[derive(Default)]
struct Glide {
    smooth: bool,
    wanted: usize,
    rest: f32,
    stepped: Option<Instant>,
    pointer: Point,
    mods: Modifiers,
    line: Option<usize>,
    goal: Option<f32>,
    followed: Option<Instant>,
    offset: f32,
    aimed: f32,
}

impl Glide {
    fn update(&mut self, mut child: Child, mut event: Event, at: Cursor, shell: &mut Shell) {
        if STILL.swap(false, Relaxed) {
            self.stop();
        }
        let follows = self.wanted < LYRIC_FREE;
        if !follows {
            (self.line, self.goal) = ((self.wanted == LYRIC_FREE).then_some(LYRIC_FREE), None);
        }
        if let Event::Mouse(CursorMoved { position: p }) = &event {
            CURSOR.store(bits(p.x, p.y), Relaxed);
        }
        let is_mouse = matches!(event, Event::Mouse(_))
            && at.position().is_some()
            && CURSOR.load(Relaxed) != u64::MAX;
        let cursor = either(is_mouse, Cursor::Available(crate::app::cursor().into()), at);
        match &mut event {
            Event::Mouse(ButtonPressed(button)) => {
                self.stop();
                DOWN.fetch_or(*button == Button::Left, Relaxed);
                MODS.store(self.mods.bits(), Relaxed);
            }
            Event::Mouse(ButtonReleased(Button::Left)) => DOWN.store(false, Relaxed),
            Event::Keyboard(ModifiersChanged(mods)) => self.mods = *mods,
            Event::Keyboard(KeyPressed {
                key,
                modifiers: m,
                text,
                ..
            }) => {
                self.stop();
                MODS.store(m.bits(), Relaxed);
                let cut = m.command() != m.alt() && !(cfg!(target_os = "macos") && m.alt());
                if matches!(key, Key::Character(_)) && cut {
                    *text = None;
                } else if let Some(t) = text.as_mut().filter(|t| t.contains(PARAGRAPHS)) {
                    *t = t.replace(PARAGRAPHS, " ").into();
                }
            }
            Event::Window(Unfocused) => self.mods = Modifiers::empty(),
            Event::Window(Resized(_)) if follows => self.line = None,
            Event::Window(RedrawRequested(now)) => {
                if follows {
                    self.follow(&mut child, *now, shell);
                }
                if self.rest != 0.0
                    && let Some(k) = decay(&mut self.stepped, *now, 0.04, shell)
                {
                    let part = either(self.rest.abs() < 3.0, self.rest, self.rest * k);
                    self.rest -= part;
                    match child.wheel(part, Cursor::Available(self.pointer), shell, true) {
                        false => self.stop(),
                        true if self.rest != 0.0 => shell.request_redraw_at(*now + FRAME),
                        true => self.stepped = None,
                    }
                }
            }
            Event::Mouse(WheelScrolled { delta }) => {
                if follows && child.page().is_some_and(|(view, ..)| cursor.is_over(view)) {
                    self.release(shell);
                }
                let limit = child.2.bounds().height - PLAYER_BAR;
                if let ScrollDelta::Lines { x: 0.0, y } = *delta
                    && self.mods.is_empty()
                    && let Some(at) = cursor.position().filter(|p| p.y < limit)
                {
                    let dy = y * NOTCH;
                    if !self.smooth {
                        child.wheel(dy, cursor, shell, false);
                        return;
                    }
                    if self.rest * y < 0.0 {
                        self.stop();
                    }
                    (self.pointer, self.rest) = (at, self.rest + dy);
                    if self.stepped.is_some() {
                        return shell.capture_event();
                    }
                    let step = self.rest * 0.35;
                    (self.rest, self.stepped) = (self.rest - step, Some(Instant::now()));
                    if !child.wheel(step, Cursor::Available(at), shell, false) {
                        self.stop();
                    }
                    return;
                }
            }
            _ => {}
        }
        let drags = follows && matches!(event, Event::Mouse(CursorMoved { .. } | ButtonPressed(_)));
        let old = drags.then(|| child.page()).flatten();
        child.send(&event, cursor, shell, false);
        if let Some((_, _, y)) = old
            && child.page().is_some_and(|new| (new.2 - y).abs() > 0.5)
        {
            self.release(shell);
        }
    }
    fn stop(&mut self) {
        (self.rest, self.stepped) = (0.0, None);
    }
    fn follow(&mut self, child: &mut Child, now: Instant, shell: &mut Shell) {
        let (page, lyric) = child.find(true, None);
        let max = page.map_or(0.0, |(v, c, _)| (c.height - v.height).max(0.0));
        if let Some(((view, content, offset), lyric)) = page.zip(lyric) {
            let target =
                (lyric.y - content.y + lyric.height * 0.5 - view.height * 0.45).clamp(0.0, max);
            if self.line != Some(self.wanted) || self.aimed != target {
                let (old, dist) = (self.line.replace(self.wanted), (target - offset).abs());
                self.aimed = target;
                let near = old == Some(LYRIC_FREE) || dist < view.height;
                if self.smooth && old.is_some() && near && dist >= 1.0 {
                    let prev = self.goal.and(self.followed);
                    (self.followed, self.goal, self.offset) = (prev, Some(target), f32::NAN);
                } else {
                    self.goal = None;
                    child.find(false, Some(target));
                }
            }
        }
        if let Some(goal) = self.goal
            && let Some(k) = decay(&mut self.followed, now, 0.08, shell)
        {
            let (goal, offset) = page.map_or((goal, goal), |(_, _, y)| (goal.min(max), y));
            let rest = goal - offset;
            let done = rest.abs() < 1.0 || (offset - self.offset).abs() < 0.25;
            (self.goal, self.followed) = either(done, (None, None), (Some(goal), self.followed));
            if !done {
                self.offset = offset;
                shell.request_redraw_at(now + FRAME);
            }
            child.find(false, Some(either(done, goal, offset + rest * k)));
        }
    }
    fn release(&mut self, shell: &mut Shell) {
        (self.line, self.goal) = (Some(LYRIC_FREE), None);
        shell.publish(act(|a| a.lyric = false));
    }
}

fn decay(at: &mut Option<Instant>, now: Instant, tau: f32, shell: &mut Shell) -> Option<f32> {
    if let Some(due) = at.map(|t| t + FRAME).filter(|due| *due > now) {
        shell.request_redraw_at(due);
        return None;
    }
    let old = at.replace(now);
    let dt = old.map_or(1.0 / 60.0, |t| (now - t).as_secs_f32());
    Some(1.0 - (-dt / tau).exp())
}

fn eased(risen: f32) -> f32 {
    risen * risen * (3.0 - 2.0 * risen)
}

fn fill(renderer: &mut Renderer, bounds: Rectangle, border: Border, color: Color) {
    let mut quad = renderer::Quad::default();
    (quad.bounds, quad.border) = (bounds, border);
    renderer.fill_quad(quad, color);
}

fn state_for(mode: &Mode<'_>) -> Option<State> {
    use Mode::*;
    Some(match mode {
        Focus(..) => State::Focus(false),
        Rows(first, _) => State::Rows(*first),
        Rise(_, shown) => State::Rise(f32::from(*shown), None),
        Scrub(..) => State::Scrub(None),
        Pane => State::Pane(false, f32::NAN, None),
        Root(..) => State::Root(Box::default()),
        Warm(r) => State::Warm(r.clone(), false, None),
        _ => return None,
    })
}

impl Widget<Message, Theme, Renderer> for Wrap<'_> {
    fn size(&self) -> Size<Length> {
        self.0.as_widget().size()
    }
    fn layout(&mut self, tree: &mut Tree, r: &Renderer, limits: &layout::Limits) -> layout::Node {
        if let Mode::Rise(build, _) = &self.1
            && let State::Rise(risen, _) = tree.state.downcast_ref::<State>()
        {
            self.0 = match *risen > 0.0 {
                true => build(eased(*risen)),
                false => Space::new().width(Fill).height(Fill).into(),
            };
            tree.diff_children(std::slice::from_ref(&self.0));
        }
        let child = self.0.as_widget_mut();
        child.layout(&mut tree.children[0], r, limits)
    }
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout,
        cursor: Cursor,
        view: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let content = |r: &mut Renderer, c: Cursor, v: &Rectangle| {
            self.0
                .as_widget()
                .draw(&tree.children[0], r, theme, style, layout, c, v);
        };
        let moved = |renderer: &mut Renderer, by: Transformation, on: bool| match on {
            true => renderer.with_transformation(by, |r| content(r, cursor, view)),
            false => content(renderer, cursor, view),
        };
        match &self.1 {
            Mode::Rise(..) => {
                if let State::Rise(risen, _) = tree.state.downcast_ref()
                    && *risen > 0.0
                {
                    let down = RISE_PX * (1.0 - eased(*risen));
                    moved(renderer, Transformation::translate(0.0, down), down > 0.0);
                }
                return;
            }
            Mode::Grow(shadow) => {
                for i in (0..4).filter(|_| *shadow > 0.0) {
                    let spread = bounds.expand(3.0 - 2.0 * i as f32) + Vector::new(0.0, 8.0);
                    let color = Color::BLACK.scale_alpha(0.085 * shadow);
                    fill(renderer, spread, border::rounded(500), color);
                }
                let hot = either(DOWN.load(Relaxed), 0.98, 1.04);
                let scale = either(cursor.is_over(bounds), hot, 1.0);
                let Point { x, y } = bounds.center();
                let back = Transformation::scale(scale) * Transformation::translate(-x, -y);
                let grown = Transformation::translate(x, y) * back;
                return moved(renderer, grown, scale != 1.0);
            }
            Mode::Pane => {
                let scrolls = matches!(tree.state.downcast_ref::<State>(), State::Pane(true, ..));
                let cursor = either(scrolls, Cursor::Unavailable, cursor);
                return match bounds.intersection(view) {
                    Some(mut clip) => {
                        clip.height -= (view.y * 0.618).fract() * 0.01;
                        renderer.with_layer(clip, |r| content(r, cursor, &clip.expand(1.0)));
                    }
                    None => content(renderer, cursor, view),
                };
            }
            Mode::Bands(stops, count, height) => {
                let height = height.map_or(bounds.height, |h| h.min(bounds.height));
                let area = Rectangle { height, ..bounds };
                if area.intersects(view) {
                    let stops = &stops[..usize::from(*count)];
                    let opaque = stops.iter().all(|s| s.1.a >= 1.0);
                    let count = (area.height / 4.0).ceil().max(1.0);
                    let edge = |n: f32| (area.y + area.height * n / count).round();
                    let bottom = edge(count);
                    for n in (0..count as usize).map(|n| n as f32) {
                        let at = (n + 0.5) / count;
                        let end = stops.partition_point(|s| s.0 < at).min(stops.len() - 1);
                        let ((from, a), (to, b)) = (stops[end.saturating_sub(1)], stops[end]);
                        let p = either(to > from, ((at - from) / (to - from)).clamp(0.0, 1.0), 1.0);
                        let [r, g, b, a] = [(a.r, b.r), (a.g, b.g), (a.b, b.b), (a.a, b.a)]
                            .map(|(x, y)| x + (y - x) * p);
                        let y = edge(n);
                        let pad = either(opaque && n + 1.0 < count, 1.0, 0.0);
                        let h = (edge(n + 1.0) - y + pad).min(bottom - y);
                        let rect = Rectangle::new(Point::new(area.x, y), Size::new(area.width, h));
                        let c = Color::from_rgba(r, g, b, a);
                        if a > 0.0 && rect.intersects(view) {
                            fill(renderer, rect, Border::default(), c);
                        }
                    }
                }
            }
            Mode::Glow(round) => {
                let glow = either(*round, &*GLOW_ROUND, &*GLOW);
                let area = bounds.expand(bounds.width * 60.0 / 232.0);
                renderer.draw_image(Image::new(glow.clone()), area, area);
            }
            Mode::Shadow(radius) => {
                for (spread, dy, alpha) in [(8.0, 4.0, 0.08), (5.0, 3.0, 0.11), (2.0, 2.0, 0.14)] {
                    let area = bounds.expand(spread) + Vector::new(0.0, dy);
                    let edge = border::rounded(radius + spread);
                    fill(renderer, area, edge, Color::BLACK.scale_alpha(alpha));
                }
            }
            _ => {}
        }
        content(renderer, cursor, view);
        match &self.1 {
            Mode::Turned(image, size) => {
                if let Some(clip) = bounds.intersection(view) {
                    let x = bounds.x + bounds.width * 0.85 - size / 2.0;
                    let y = bounds.y + bounds.height * 0.64 - size / 2.0;
                    let area = Rectangle::new(Point::new(x, y), Size::new(*size, *size));
                    let mut image = Image::new(image.clone());
                    image.rotation = Radians(25f32.to_radians());
                    (image.snap, image.border_radius) = (true, 4.0.into());
                    let at =
                        bounds.position() + Vector::new(bounds.width - 8.0, bounds.height - 8.0);
                    let corner = Rectangle::new(at, Size::new(8.0, 8.0));
                    renderer.with_layer(clip, |r| {
                        r.draw_image(image, area, bounds);
                        r.draw_image(Image::new(PANEL_CORNER.clone()), corner, bounds);
                    });
                }
            }
            Mode::Scrub(position, length) => {
                if let Some(at) = cursor.position_over(bounds)
                    && *length > 0.0
                    && bounds.width > 0.0
                {
                    let (x, y) = (at.x - bounds.x, bounds.center_y().round());
                    let from = 12.0 + (bounds.width - 12.0) * position / length;
                    if x > from {
                        let p = Point::new(bounds.x + from, y - 2.0);
                        let bar = Rectangle::new(p, Size::new(x - from, 4.0));
                        fill(renderer, bar, Border::default(), color!(0xcacaca));
                    }
                    let content = fmt_dur(x / bounds.width * length);
                    let width = (theme::width(&content, 12.0, Medium) + 12.0).ceil();
                    let top = (y + 5.0).min(view.y + view.height - 18.0);
                    let (min, max) = (bounds.x.ceil(), (bounds.x + bounds.width - width).floor());
                    let left = (bounds.x + x - width / 2.0)
                        .round()
                        .clamp(min, max.max(min));
                    let area = Rectangle::new(Point::new(left, top), Size::new(width, 18.0));
                    let label = text::Text {
                        content,
                        bounds: area.size(),
                        size: 12.0.into(),
                        line_height: Default::default(),
                        font: theme::figtree(Medium),
                        align_x: text::Alignment::Center,
                        align_y: iced::alignment::Vertical::Center,
                        shaping: Default::default(),
                        wrapping: text::Wrapping::None,
                    };
                    renderer.with_layer(area, |renderer| {
                        fill(renderer, area, border::rounded(4), CHIP);
                        renderer.fill_text(label, area.center(), TEXT, area);
                    });
                }
            }
            Mode::Focus(_, radius, _) => {
                if matches!(tree.state.downcast_ref::<State>(), State::Focus(true)) {
                    let gap = radius.min(4.0);
                    let edge = border::rounded(radius + gap).color(TEXT).width(2);
                    fill(renderer, bounds.expand(gap), edge, CLEAR);
                }
            }
            _ => {}
        }
    }
    fn tag(&self) -> tree::Tag {
        use Mode::*;
        let has = matches!(
            self.1,
            Focus(..) | Rows(..) | Rise(..) | Scrub(..) | Pane | Root(..) | Warm(_)
        );
        either(has, tree::Tag::of::<State>(), tree::Tag::stateless())
    }
    fn state(&self) -> tree::State {
        state_for(&self.1).map_or(tree::State::None, tree::State::new)
    }
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.0)]
    }
    fn diff(&self, tree: &mut Tree) {
        if let tree::State::Some(s) = &mut tree.state {
            let state = s.downcast_mut::<State>().expect("wrap state");
            match (&self.1, &mut *state) {
                (Mode::Rows(first, _), State::Rows(old)) => {
                    let old = std::mem::replace(old, *first);
                    let rows = &mut tree.children[0].children;
                    let (count, moved) = (rows.len().saturating_sub(2), first.abs_diff(old));
                    if moved < count {
                        rows[1..=count].rotate_left(either(*first > old, moved, count - moved));
                    }
                }
                (Mode::Warm(r), State::Warm(old, ..)) if old == r => {}
                (Mode::Focus(..), State::Focus(_))
                | (Mode::Scrub(..), State::Scrub(_))
                | (Mode::Pane, State::Pane(..))
                | (Mode::Root(..), State::Root(_))
                | (Mode::Rise(..), State::Rise(..)) => {}
                _ => *state = state_for(&self.1).expect("wrap state"),
            }
            if matches!(self.1, Mode::Rise(..)) {
                return;
            }
        }
        tree.diff_children(std::slice::from_ref(&self.0));
    }
    fn operate(&mut self, tree: &mut Tree, at: Layout, r: &Renderer, op: &mut dyn Operation) {
        if let Mode::Focus(_, _, id) = &self.1 {
            op.focusable(id.as_ref(), at.bounds(), tree.state.downcast_mut::<State>());
        }
        let content = self.0.as_widget_mut();
        op.traverse(&mut |op| content.operate(&mut tree.children[0], at, r, op));
    }
    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout,
        mut cursor: Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell,
        view: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let frame = match event {
            Event::Window(RedrawRequested(now)) => Some(*now),
            _ => None,
        };
        let limits = layout::Limits::new(bounds.size(), bounds.size());
        let state = match &mut tree.state {
            tree::State::Some(s) => s.downcast_mut::<State>(),
            tree::State::None => None,
        };
        let mut outer = None;
        match (&mut self.1, state, frame) {
            (Mode::Live(clock, build, true, shown), _, Some(now)) => {
                let pos = clock();
                let rem = pos.floor() + 1.15 - pos;
                let wait = either(rem.is_finite(), rem.clamp(0.05, 1.15), 1.0);
                shell.request_redraw_at(now + Duration::from_secs_f32(wait));
                if pos.is_finite() && pos.floor() != shown.floor() {
                    (*shown, self.0) = (pos, build(pos));
                    tree.diff_children(std::slice::from_ref(&self.0));
                    self.layout(tree, renderer, &limits);
                }
            }
            (Mode::Scrub(..), Some(State::Scrub(was)), _) => {
                let hovered = cursor.position_over(bounds);
                if std::mem::replace(was, hovered) != hovered {
                    shell.request_redraw();
                }
            }
            (Mode::Warm(route), Some(State::Warm(_, warmed, due)), _) if !route.is_empty() => {
                if !cursor.is_over(bounds) {
                    (*due, *warmed) = (None, false);
                } else if !*warmed {
                    let at = || frame.unwrap_or_else(Instant::now) + WARM_DELAY;
                    let at = *due.get_or_insert_with(at);
                    if frame.is_some_and(|now| now >= at) {
                        (*due, *warmed) = (None, true);
                        shell.publish(with(App::warm_page, route.clone()));
                    } else {
                        shell.request_redraw_at(at);
                    }
                }
            }
            (Mode::Rise(_, shown), Some(State::Rise(risen, last)), frame) => {
                let (was_hidden, mut next) = (*risen == 0.0, *risen);
                let goal = f32::from(*shown || cursor.is_over(bounds));
                match frame {
                    _ if next == goal => *last = None,
                    None => shell.request_redraw(),
                    Some(now) => {
                        let dt = last.map_or(FRAME, |t| now.saturating_duration_since(t));
                        let dt = dt.as_secs_f32() / RISE_SECS;
                        next += (goal - next).clamp(-dt, dt);
                        *risen = next;
                        *last = (next != goal).then(|| {
                            shell.request_redraw_at(now + FRAME);
                            now
                        });
                        if was_hidden {
                            shell.invalidate_layout();
                            shell.request_redraw();
                        } else {
                            self.layout(tree, renderer, &limits);
                        }
                    }
                }
                if was_hidden || next == 0.0 {
                    return;
                }
            }
            (Mode::Root(smooth, lyric_line, load_covers), Some(State::Root(glide)), _) => {
                if frame.is_some() && std::mem::take(load_covers) {
                    shell.publish(task(App::show_covers));
                }
                let (mut flat, w) = (Flat(clipboard), self.0.as_widget_mut());
                let child = Child(w, &mut tree.children[0], layout, renderer, &mut flat, view);
                (glide.smooth, glide.wanted) = (*smooth, *lyric_line);
                return glide.update(child, event.clone(), cursor, shell);
            }
            (Mode::Pane, Some(State::Pane(scrolls, scroll_y, due)), _) => {
                match event {
                    Event::Mouse(CursorMoved { .. } | ButtonPressed(_) | ButtonReleased(_)) => {
                        (*due, *scrolls) = (None, false);
                    }
                    Event::Window(RedrawRequested(now)) => {
                        let moved = (view.y - std::mem::replace(scroll_y, view.y)).abs() > 1e-3;
                        *due = moved.then(|| *now + Duration::from_millis(80)).or(*due);
                        if let Some(at) = due.filter(|at| at > now) {
                            shell.request_redraw_at(at);
                            if !moved || std::mem::replace(scrolls, true) {
                                return;
                            }
                        } else {
                            (*due, *scrolls) = (None, false);
                        }
                    }
                    _ => {}
                }
                cursor = either(*scrolls, Cursor::Unavailable, cursor);
                outer = Some(SHIFT.swap(bits(bounds.x - view.x, bounds.y - view.y), Relaxed));
            }
            (Mode::Pick, _, _) => {
                let mods = [Named::Shift, Named::Control, Named::Alt, Named::Super];
                let click = Event::Mouse(ButtonPressed(Button::Left));
                let w = self.0.as_widget_mut();
                let mut c = Child(w, &mut tree.children[0], layout, renderer, clipboard, view);
                if let Event::Keyboard(KeyPressed { key, .. }) = event
                    && !mods.iter().any(|m| *key == Key::Named(*m))
                    && c.send(&click, Cursor::Unavailable, shell, false)
                {
                    return PICKED.store(true, Relaxed);
                }
            }
            _ => {}
        }
        let (c, sub) = (self.0.as_widget_mut(), &mut tree.children[0]);
        c.update(sub, event, layout, cursor, renderer, clipboard, shell, view);
        outer.into_iter().for_each(|o| SHIFT.store(o, Relaxed));
        if let Mode::Focus(message, ..) = &self.1
            && let State::Focus(focused) = tree.state.downcast_mut()
        {
            let key = |name| matches!(event, Event::Keyboard(KeyPressed { key: Key::Named(k), .. }) if *k == name);
            let enter = key(Named::Enter) || key(Named::Space);
            let click = matches!(event, Event::Mouse(ButtonPressed(_)));
            if click && cursor.is_over(bounds) || enter && *focused {
                let shift = match cursor.position() {
                    Some(p) => Point::from(crate::app::cursor()) - p,
                    None => Point::from(point(SHIFT.load(Relaxed))) - Point::ORIGIN,
                };
                *ANCHOR.lock().expect("the anchor lock") = bounds + shift;
            }
            let submit = enter && !shell.is_event_captured();
            if *focused && (click || key(Named::Escape) || submit) {
                *focused = submit;
                if !click {
                    shell.capture_event();
                }
                shell.request_redraw();
                if submit {
                    message.iter().for_each(|m| shell.publish(m.clone()));
                }
            }
        }
    }
    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        view: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        if matches!(self.1, Mode::Rows(_, false)) {
            return None;
        }
        let c = self.0.as_widget_mut();
        c.overlay(&mut tree.children[0], layout, renderer, view, translation)
    }
    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout,
        cursor: Cursor,
        view: &Rectangle,
        renderer: &Renderer,
    ) -> Interaction {
        let scrolls = matches!(self.1, Mode::Pane)
            && matches!(tree.state.downcast_ref::<State>(), State::Pane(true, ..));
        if scrolls || matches!(self.1, Mode::Rise(..)) {
            return Interaction::None;
        }
        let c = self.0.as_widget();
        c.mouse_interaction(&tree.children[0], layout, cursor, view, renderer)
    }
}
