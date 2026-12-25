use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use iced::advanced::image::{Handle, Image, Renderer as _};
use iced::advanced::text::{self, Renderer as _};
use iced::advanced::widget::{Id, Operation, Tree, Widget, operation::Focusable, tree};
use iced::advanced::{Clipboard, Layout, Renderer as _, clipboard, layout, overlay, renderer};
use iced::font::Weight::Medium;
use iced::keyboard::{Event::KeyPressed, Key, key::Named};
use iced::mouse::{Button, Cursor, Event::*, Interaction};
use iced::{Border, Color, Event, Length, Point, Radians, Rectangle, Renderer, Size, Theme};
use iced::{Transformation, Vector, border, color, widget::Space, window::Event::RedrawRequested};

use super::glide::{Child, FRAME, Glide, Shell};
use super::{El, GLOW, Message, fmt_dur};
use crate::api::PARAGRAPHS;
use crate::app::{ANCHOR, App, DOWN, PICKED, SHIFT, bits, point, task, with};
use crate::theme::{self, CHIP, CLEAR, TEXT, either};

type Build<'a> = Box<dyn Fn(f32) -> El<'a> + 'a>;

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
    Glow,
    Grow(f32),
    Rise(Build<'a>, bool),
    Scrub(f32, f32),
    Warm(String),
    Pick,
}

pub(super) struct Wrap<'a>(pub(super) El<'a>, pub(super) Mode<'a>);

#[derive(Default)]
struct State {
    focused: bool,
    warmed: bool,
    warm_hash: u64,
    first_row: usize,
    risen: f32,
    last_frame: Option<Instant>,
    due: Option<Instant>,
    scrolls: bool,
    scroll_y: f32,
    hovered: Option<Point>,
    glide: Option<Box<Glide>>,
}

impl Focusable for State {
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

struct Flat<'a>(&'a mut dyn Clipboard);

impl Clipboard for Flat<'_> {
    fn read(&self, kind: clipboard::Kind) -> Option<String> {
        self.0.read(kind).map(|t| t.replace(PARAGRAPHS, " "))
    }
    fn write(&mut self, kind: clipboard::Kind, contents: String) {
        self.0.write(kind, contents);
    }
}

fn eased(risen: f32) -> f32 {
    risen * risen * (3.0 - 2.0 * risen)
}

fn blank<'a>() -> El<'a> {
    Space::new().width(Length::Fill).height(Length::Fill).into()
}

fn fill(renderer: &mut Renderer, bounds: Rectangle, border: Border, color: Color) {
    let mut quad = renderer::Quad::default();
    (quad.bounds, quad.border) = (bounds, border);
    renderer.fill_quad(quad, color);
}

fn warm_hash(mode: &Mode<'_>) -> u64 {
    match mode {
        Mode::Warm(route) => BuildHasherDefault::<DefaultHasher>::default().hash_one(route),
        _ => 0,
    }
}

impl Widget<Message, Theme, Renderer> for Wrap<'_> {
    fn size(&self) -> Size<Length> {
        self.0.as_widget().size()
    }
    fn layout(&mut self, tree: &mut Tree, r: &Renderer, limits: &layout::Limits) -> layout::Node {
        if let Mode::Rise(build, _) = &self.1 {
            let risen = tree.state.downcast_ref::<State>().risen;
            self.0 = match risen > 0.0 {
                true => build(eased(risen)),
                false => blank(),
            };
            tree.diff_children(std::slice::from_ref(&self.0));
        }
        self.0
            .as_widget_mut()
            .layout(&mut tree.children[0], r, limits)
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
        let (state, bounds) = (tree.state.downcast_ref::<State>(), layout.bounds());
        let cursor = either(state.scrolls, Cursor::Unavailable, cursor);
        let content = |renderer: &mut Renderer, view: &Rectangle| {
            let (widget, tree) = (self.0.as_widget(), &tree.children[0]);
            widget.draw(tree, renderer, theme, style, layout, cursor, view);
        };
        let moved = |renderer: &mut Renderer, by: Transformation, on: bool| match on {
            true => renderer.with_transformation(by, |r| content(r, view)),
            false => content(renderer, view),
        };
        match &self.1 {
            Mode::Rise(..) if state.risen == 0.0 => {}
            Mode::Rise(..) => {
                let down = RISE_PX * (1.0 - eased(state.risen));
                moved(renderer, Transformation::translate(0.0, down), down > 0.0);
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
                moved(renderer, grown, scale != 1.0);
            }
            Mode::Bands(stops, count, height) => {
                let height = height.map_or(bounds.height, |h| h.min(bounds.height));
                let area = Rectangle { height, ..bounds };
                if area.intersects(view) {
                    let stops = &stops[..usize::from(*count)];
                    let count = (area.height / 4.0).ceil().max(1.0);
                    let edge = |n: f32| (area.y + area.height * n / count).round();
                    for n in (0..count as usize).map(|n| n as f32) {
                        let at = (n + 0.5) / count;
                        let end = stops
                            .iter()
                            .position(|s| s.0 >= at)
                            .unwrap_or(stops.len() - 1);
                        let ((from, a), (to, b)) = (stops[end.saturating_sub(1)], stops[end]);
                        let p = either(to > from, ((at - from) / (to - from)).clamp(0.0, 1.0), 1.0);
                        let [r, g, b, a] = [(a.r, b.r), (a.g, b.g), (a.b, b.b), (a.a, b.a)]
                            .map(|(x, y)| x + (y - x) * p);
                        let c = Color::from_rgba(r, g, b, a);
                        let (y, h) = (edge(n), edge(n + 1.0) - edge(n));
                        let b = Rectangle::new(Point::new(area.x, y), Size::new(area.width, h));
                        if b.intersects(view) && c.a > 0.0 {
                            fill(renderer, b, Border::default(), c);
                        }
                    }
                }
                content(renderer, view);
            }
            Mode::Glow => {
                let area = bounds.expand(bounds.width * 60.0 / 232.0);
                renderer.draw_image(Image::new(GLOW.clone()), area, area);
                content(renderer, view);
            }
            Mode::Pane => match bounds.intersection(view) {
                Some(mut clip) => {
                    clip.height -= (view.y * 0.618).fract() * 0.01;
                    renderer.with_layer(clip, |r| content(r, &clip.expand(1.0)));
                }
                None => content(renderer, view),
            },
            Mode::Turned(image, size) => {
                content(renderer, view);
                if let Some(clip) = bounds.intersection(view) {
                    let x = bounds.x + bounds.width * 0.85 - size / 2.0;
                    let y = bounds.y + bounds.height * 0.64 - size / 2.0;
                    let area = Rectangle::new(Point::new(x, y), Size::new(*size, *size));
                    let image = Image::new(image.clone()).rotation(Radians(25f32.to_radians()));
                    renderer.with_layer(clip, |r| r.draw_image(image.snap(true), area, bounds));
                }
            }
            Mode::Scrub(position, length) => {
                content(renderer, view);
                if let Some(at) = cursor.position_over(bounds) {
                    let (x, y) = (at.x - bounds.x, bounds.center_y().round());
                    let from = 12.0 + (bounds.width - 12.0) * position / length;
                    if x > from {
                        let (p, sz) = (
                            Point::new(bounds.x + from, y - 2.0),
                            Size::new(x - from, 4.0),
                        );
                        fill(
                            renderer,
                            Rectangle::new(p, sz),
                            Border::default(),
                            color!(0xcacaca),
                        );
                    }
                    let content = fmt_dur(x / bounds.width * length);
                    let width = theme::width(&content, 14.0, Medium) + 16.0;
                    let at = Point::new((bounds.x + x - width / 2.0).round(), y - 30.0);
                    let area = Rectangle::new(at, Size::new(width.ceil(), 24.0));
                    let label = text::Text {
                        content,
                        bounds: area.size(),
                        size: 14.0.into(),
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
            Mode::Focus(_, radius, _) if state.focused => {
                content(renderer, view);
                let gap = radius.min(4.0);
                let edge = border::rounded(radius + gap).color(TEXT).width(2);
                fill(renderer, bounds.expand(gap), edge, CLEAR);
            }
            _ => content(renderer, view),
        }
    }
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(State {
            warm_hash: warm_hash(&self.1),
            first_row: match self.1 {
                Mode::Rows(first, _) => first,
                _ => usize::MAX,
            },
            risen: f32::from(matches!(self.1, Mode::Rise(_, true))),
            scroll_y: f32::NAN,
            ..State::default()
        })
    }
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.0)]
    }
    fn diff(&self, tree: &mut Tree) {
        if matches!(self.1, Mode::Rise(..)) {
            return;
        }
        if let Mode::Rows(first, _) = self.1 {
            let old = std::mem::replace(&mut tree.state.downcast_mut::<State>().first_row, first);
            let rows = &mut tree.children[0].children;
            let (count, moved) = (rows.len().saturating_sub(2), first.abs_diff(old));
            if moved < count {
                rows[1..=count].rotate_left(either(first > old, moved, count - moved));
            }
        }
        if matches!(self.1, Mode::Warm(_)) {
            let state = tree.state.downcast_mut::<State>();
            if std::mem::replace(&mut state.warm_hash, warm_hash(&self.1)) != state.warm_hash {
                (state.due, state.warmed) = (None, false);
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
        let state = tree.state.downcast_mut::<State>();
        let mut outer = None;
        match (&mut self.1, frame) {
            (Mode::Live(clock, build, true, shown), Some(now)) => {
                let pos = clock();
                shell.request_redraw_at(now + Duration::from_secs_f32(pos.floor() + 1.15 - pos));
                if pos.floor() != shown.floor() {
                    (*shown, self.0) = (pos, build(pos));
                    tree.diff_children(std::slice::from_ref(&self.0));
                    self.layout(tree, renderer, &limits);
                }
            }
            (Mode::Scrub(..), _) => {
                let hovered = cursor.position_over(bounds);
                if std::mem::replace(&mut state.hovered, hovered) != hovered {
                    shell.request_redraw();
                }
            }
            (Mode::Warm(route), _) if !route.is_empty() => {
                if !cursor.is_over(bounds) {
                    (state.due, state.warmed) = (None, false);
                } else if !state.warmed {
                    let at = || frame.unwrap_or_else(Instant::now) + WARM_DELAY;
                    let due = *state.due.get_or_insert_with(at);
                    if frame.is_some_and(|now| now >= due) {
                        (state.due, state.warmed) = (None, true);
                        shell.publish(with(App::warm_page, route.clone()));
                    } else {
                        shell.request_redraw_at(due);
                    }
                }
            }
            (Mode::Rise(_, shown), frame) => {
                let (was_hidden, mut risen) = (state.risen == 0.0, state.risen);
                let goal = f32::from(*shown || cursor.is_over(bounds));
                match frame {
                    _ if risen == goal => state.last_frame = None,
                    None => shell.request_redraw(),
                    Some(now) => {
                        let step = state.last_frame.map_or(FRAME, |t| now - t);
                        let dt = step.as_secs_f32() / RISE_SECS;
                        risen += (goal - risen).clamp(-dt, dt);
                        state.risen = risen;
                        state.last_frame = (risen != goal).then(|| {
                            shell.request_redraw_at(now + FRAME);
                            now
                        });
                        if was_hidden {
                            shell.invalidate_layout();
                            shell.request_redraw();
                        } else if risen == 0.0 {
                            self.0 = blank();
                            tree.diff_children(std::slice::from_ref(&self.0));
                        } else {
                            self.layout(tree, renderer, &limits);
                        }
                    }
                }
                if was_hidden || risen == 0.0 {
                    return;
                }
            }
            (Mode::Root(smooth, lyric_line, load_covers), _) => {
                if frame.is_some() && std::mem::take(load_covers) {
                    shell.publish(task(App::show_covers));
                }
                let mut event = event.clone();
                if let Event::Keyboard(KeyPressed {
                    key,
                    modifiers: m,
                    text,
                    ..
                }) = &mut event
                {
                    let cut = m.command() != m.alt() && !(cfg!(target_os = "macos") && m.alt());
                    if matches!(key, Key::Character(_)) && cut {
                        *text = None;
                    } else if let Some(t) = text.as_mut().filter(|t| t.contains(PARAGRAPHS)) {
                        *t = t.replace(PARAGRAPHS, " ").into();
                    }
                }
                let (mut flat, w) = (Flat(clipboard), self.0.as_widget_mut());
                let child = Child(w, &mut tree.children[0], layout, renderer, &mut flat, view);
                let glide = state.glide.get_or_insert_with(Default::default);
                (glide.smooth, glide.wanted) = (*smooth, *lyric_line);
                return glide.update(child, &event, cursor, shell);
            }
            (Mode::Pane, _) => {
                match event {
                    Event::Mouse(CursorMoved { .. } | ButtonPressed(_) | ButtonReleased(_)) => {
                        (state.due, state.scrolls) = (None, false);
                    }
                    Event::Window(RedrawRequested(now)) => {
                        let old = std::mem::replace(&mut state.scroll_y, view.y);
                        let moved = (view.y - old).abs() > 1e-3;
                        let at = moved.then(|| *now + Duration::from_millis(80));
                        state.due = at.or(state.due);
                        if let Some(due) = state.due.filter(|due| due > now) {
                            shell.request_redraw_at(due);
                            if !moved || std::mem::replace(&mut state.scrolls, true) {
                                return;
                            }
                        } else {
                            (state.due, state.scrolls) = (None, false);
                        }
                    }
                    _ => {}
                }
                cursor = either(state.scrolls, Cursor::Unavailable, cursor);
                outer = Some(SHIFT.swap(bits(bounds.x - view.x, bounds.y - view.y), Relaxed));
            }
            (Mode::Focus(message, ..), _) => {
                let (c, sub) = (self.0.as_widget_mut(), &mut tree.children[0]);
                c.update(sub, event, layout, cursor, renderer, clipboard, shell, view);
                let key = |name| matches!(event, Event::Keyboard(KeyPressed { key: Key::Named(k), .. }) if *k == name);
                let enter = key(Named::Enter) || key(Named::Space);
                let click = matches!(event, Event::Mouse(ButtonPressed(_)));
                if click && cursor.is_over(bounds) || enter && state.focused {
                    let shift = match cursor.position() {
                        Some(p) => Point::from(crate::app::cursor()) - p,
                        None => Point::from(point(SHIFT.load(Relaxed))) - Point::ORIGIN,
                    };
                    *ANCHOR.lock().expect("the anchor lock") = bounds + shift;
                }
                let submit = enter && !shell.is_event_captured();
                if state.focused && (click || key(Named::Escape) || submit) {
                    state.focused = submit;
                    if !click {
                        shell.capture_event();
                    }
                    shell.request_redraw();
                    if submit {
                        message.iter().for_each(|m| shell.publish(m.clone()));
                    }
                }
                return;
            }
            (Mode::Pick, _) => {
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
                return c.update(event, cursor, shell);
            }
            _ => {}
        }
        let (c, sub) = (self.0.as_widget_mut(), &mut tree.children[0]);
        c.update(sub, event, layout, cursor, renderer, clipboard, shell, view);
        outer.into_iter().for_each(|o| SHIFT.store(o, Relaxed));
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
        self.0
            .as_widget_mut()
            .overlay(&mut tree.children[0], layout, renderer, view, translation)
    }
    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout,
        cursor: Cursor,
        view: &Rectangle,
        renderer: &Renderer,
    ) -> Interaction {
        if tree.state.downcast_ref::<State>().scrolls || matches!(self.1, Mode::Rise(..)) {
            return Interaction::None;
        }
        self.0
            .as_widget()
            .mouse_interaction(&tree.children[0], layout, cursor, view, renderer)
    }
}
