use super::glide::{Child, FRAME, Glide, Shell};
use super::{El, GLOW, Message, fmt_dur};
use crate::api::PARAGRAPHS;
use crate::app::{ANCHOR, App, DOWN, PICKED, SHIFT, bits, cursor, point, task};
use crate::theme::{self, CHIP, CLEAR, TEXT, either};
use iced::advanced::image::{Handle, Image, Renderer as _};
use iced::advanced::text::{self, Renderer as _};
use iced::advanced::widget::{Id, Operation, Tree, Widget, operation::Focusable, tree};
use iced::advanced::{Clipboard, Layout, Renderer as _, clipboard, layout, overlay, renderer};
use iced::font::Weight::Medium;
use iced::keyboard::{Event::KeyPressed, Key, key::Named};
use iced::mouse::{Button, Cursor, Event::*, Interaction};
use iced::widget::Space;
use iced::window::Event::RedrawRequested;
use iced::{Border, Color, Event, Length, Point, Radians, Rectangle, Renderer, Size, Theme};
use iced::{Transformation, Vector, border, color};
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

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

pub(super) struct Wrap<'a> {
    pub(super) content: El<'a>,
    pub(super) mode: Mode<'a>,
}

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

impl State {
    fn hold(&mut self, event: &Event, scroll_y: f32, shell: &mut Shell) -> bool {
        match event {
            Event::Mouse(CursorMoved { .. } | ButtonPressed(_) | ButtonReleased(_)) => {}
            Event::Window(RedrawRequested(now)) => {
                let old = std::mem::replace(&mut self.scroll_y, scroll_y);
                let moved = (scroll_y - old).abs() > 1e-3;
                self.due = moved.then(|| *now + Duration::from_millis(80)).or(self.due);
                if let Some(due) = self.due.filter(|due| due > now) {
                    shell.request_redraw_at(due);
                    return !moved || std::mem::replace(&mut self.scrolls, true);
                }
            }
            _ => return false,
        }
        (self.due, self.scrolls) = (None, false);
        false
    }
    fn press(&mut self, event: &Event, area: Rectangle, at: Cursor, shell: &mut Shell) -> bool {
        let key = |name| matches!(event, Event::Keyboard(KeyPressed { key: Key::Named(k), .. }) if *k == name);
        let enter = key(Named::Enter) || key(Named::Space);
        let click = matches!(event, Event::Mouse(ButtonPressed(_)));
        if click && at.is_over(area) || enter && self.focused {
            let shift = match at.position() {
                Some(p) => Point::from(cursor()) - p,
                None => Point::from(point(SHIFT.load(Relaxed))) - Point::ORIGIN,
            };
            *ANCHOR.lock().expect("the anchor lock") = area + shift;
        }
        let submit = enter && !shell.is_event_captured();
        if !self.focused || !(click || key(Named::Escape) || submit) {
            return false;
        }
        self.focused = submit;
        if !click {
            shell.capture_event();
        }
        shell.request_redraw();
        submit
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

fn draw_bands(renderer: &mut Renderer, stops: &[(f32, Color)], area: Rectangle, view: &Rectangle) {
    let count = (area.height / 4.0).ceil().max(1.0);
    let edge = |n: f32| (area.y + area.height * n / count).round();
    for n in (0..count as usize).map(|n| n as f32) {
        let at = (n + 0.5) / count;
        let end = stops.iter().position(|s| s.0 >= at);
        let end = end.unwrap_or(stops.len() - 1);
        let ((from, a), (to, b)) = (stops[end.saturating_sub(1)], stops[end]);
        let part = ((at - from) / (to - from)).clamp(0.0, 1.0);
        let part = either(part.is_nan(), 1.0, part);
        let mix = |a: f32, b: f32| a + (b - a) * part;
        let color = Color::from_rgba(mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b), mix(a.a, b.a));
        let (y, h) = (edge(n), edge(n + 1.0) - edge(n));
        let bounds = Rectangle::new(Point::new(area.x, y), Size::new(area.width, h));
        if bounds.intersects(view) && color.a > 0.0 {
            fill(renderer, bounds, Border::default(), color);
        }
    }
}

fn draw_scrub(renderer: &mut Renderer, bounds: Rectangle, x: f32, position: f32, length: f32) {
    let from = 12.0 + (bounds.width - 12.0) * position / length;
    let y = bounds.center_y().round();
    if x > from {
        let at = Point::new(bounds.x + from, y - 2.0);
        let rail = Rectangle::new(at, Size::new(x - from, 4.0));
        fill(renderer, rail, Border::default(), color!(0xcacaca));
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

impl Widget<Message, Theme, Renderer> for Wrap<'_> {
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }
    fn layout(&mut self, tree: &mut Tree, r: &Renderer, limits: &layout::Limits) -> layout::Node {
        if let Mode::Rise(build, _) = &self.mode {
            let risen = tree.state.downcast_ref::<State>().risen;
            self.content = if risen > 0.0 {
                build(eased(risen))
            } else {
                blank()
            };
            tree.diff_children(std::slice::from_ref(&self.content));
        }
        let content = self.content.as_widget_mut();
        content.layout(&mut tree.children[0], r, limits)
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
        let state = tree.state.downcast_ref::<State>();
        let bounds = layout.bounds();
        let cursor = either(state.scrolls, Cursor::Unavailable, cursor);
        let content = |renderer: &mut Renderer, view: &Rectangle| {
            let (widget, tree) = (self.content.as_widget(), &tree.children[0]);
            widget.draw(tree, renderer, theme, style, layout, cursor, view);
        };
        let moved = |renderer: &mut Renderer, by: Transformation, on: bool| match on {
            true => renderer.with_transformation(by, |r| content(r, view)),
            false => content(renderer, view),
        };
        match &self.mode {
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
                    draw_bands(renderer, &stops[..usize::from(*count)], area, view);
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
                    draw_scrub(renderer, bounds, at.x - bounds.x, *position, *length);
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
        let warm_hash = match &self.mode {
            Mode::Warm(route) => {
                use std::hash::{DefaultHasher, Hash, Hasher};
                let mut h = DefaultHasher::new();
                route.hash(&mut h);
                h.finish()
            }
            _ => 0,
        };
        tree::State::new(State {
            warm_hash,
            first_row: match self.mode {
                Mode::Rows(first, _) => first,
                _ => usize::MAX,
            },
            risen: f32::from(matches!(self.mode, Mode::Rise(_, true))),
            scroll_y: f32::NAN,
            ..State::default()
        })
    }
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }
    fn diff(&self, tree: &mut Tree) {
        if matches!(self.mode, Mode::Rise(..)) {
            return;
        }
        if let Mode::Rows(first, _) = self.mode {
            let old = std::mem::replace(&mut tree.state.downcast_mut::<State>().first_row, first);
            let rows = &mut tree.children[0].children;
            let (count, moved) = (rows.len().saturating_sub(2), first.abs_diff(old));
            if moved < count {
                rows[1..=count].rotate_left(either(first > old, moved, count - moved));
            }
        }
        if let Mode::Warm(route) = &self.mode {
            use std::hash::{DefaultHasher, Hash, Hasher};
            let mut h = DefaultHasher::new();
            route.hash(&mut h);
            let hash = h.finish();
            let state = tree.state.downcast_mut::<State>();
            if std::mem::replace(&mut state.warm_hash, hash) != hash {
                (state.due, state.warmed) = (None, false);
            }
        }
        tree.diff_children(std::slice::from_ref(&self.content));
    }
    fn operate(&mut self, tree: &mut Tree, at: Layout, r: &Renderer, op: &mut dyn Operation) {
        if let Mode::Focus(_, _, id) = &self.mode {
            op.focusable(id.as_ref(), at.bounds(), tree.state.downcast_mut::<State>());
        }
        let content = self.content.as_widget_mut();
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
        match (&mut self.mode, frame) {
            (Mode::Live(clock, build, true, shown), Some(now)) => {
                let pos = clock();
                shell.request_redraw_at(now + Duration::from_secs_f32(pos.floor() + 1.15 - pos));
                if pos.floor() != shown.floor() {
                    (*shown, self.content) = (pos, build(pos));
                    tree.diff_children(std::slice::from_ref(&self.content));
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
                if cursor.is_over(bounds) {
                    if !state.warmed {
                        let due = *state
                            .due
                            .get_or_insert_with(|| frame.unwrap_or_else(Instant::now) + WARM_DELAY);
                        if frame.is_some_and(|now| now >= due) {
                            (state.due, state.warmed) = (None, true);
                            shell.publish(Message::Warm(route.clone()));
                        } else {
                            shell.request_redraw_at(due);
                        }
                    }
                } else {
                    (state.due, state.warmed) = (None, false);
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
                            self.content = blank();
                            tree.diff_children(std::slice::from_ref(&self.content));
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
                let (mut flat, w) = (Flat(clipboard), self.content.as_widget_mut());
                let child = Child(w, &mut tree.children[0], layout, renderer, &mut flat, view);
                let glide = state.glide.get_or_insert_with(Default::default);
                (glide.smooth, glide.wanted) = (*smooth, *lyric_line);
                return glide.update(child, &event, cursor, shell);
            }
            (Mode::Pane, _) => {
                if state.hold(event, view.y, shell) {
                    return;
                }
                cursor = either(state.scrolls, Cursor::Unavailable, cursor);
                outer = Some(SHIFT.swap(bits(bounds.x - view.x, bounds.y - view.y), Relaxed));
            }
            (Mode::Focus(message, ..), _) => {
                let (c, sub) = (self.content.as_widget_mut(), &mut tree.children[0]);
                c.update(sub, event, layout, cursor, renderer, clipboard, shell, view);
                if state.press(event, bounds, cursor, shell) {
                    message.iter().for_each(|m| shell.publish(m.clone()));
                }
                return;
            }
            (Mode::Pick, _) => {
                let mods = [Named::Shift, Named::Control, Named::Alt, Named::Super];
                let click = Event::Mouse(ButtonPressed(Button::Left));
                let w = self.content.as_widget_mut();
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
        let (c, sub) = (self.content.as_widget_mut(), &mut tree.children[0]);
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
        if matches!(self.mode, Mode::Rows(_, false)) {
            return None;
        }
        let content = self.content.as_widget_mut();
        content.overlay(&mut tree.children[0], layout, renderer, view, translation)
    }
    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout,
        cursor: Cursor,
        view: &Rectangle,
        renderer: &Renderer,
    ) -> Interaction {
        if tree.state.downcast_ref::<State>().scrolls || matches!(self.mode, Mode::Rise(..)) {
            return Interaction::None;
        }
        let content = self.content.as_widget();
        content.mouse_interaction(&tree.children[0], layout, cursor, view, renderer)
    }
}
