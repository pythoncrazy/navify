use super::glide::{Child, FRAME, Glide, Shell};
use super::{El, GLOW, Message, fmt_dur};
use crate::api::PARAGRAPHS;
use crate::app::{ANCHOR, App, DOWN, PICKED, SHIFT, bits, cursor, point, task};
use crate::theme::{self, CHIP, CLEAR, TEXT, either};
use iced::advanced::clipboard::Kind;
use iced::advanced::image::{Handle, Image, Renderer as _};
use iced::advanced::layout::{Limits, Node};
use iced::advanced::renderer::{Quad, Style};
use iced::advanced::text::{self, Renderer as _};
use iced::advanced::widget::{Id, Operation, Tree, Widget, operation::Focusable, tree};
use iced::advanced::{Clipboard, Layout, Renderer as _, overlay};
use iced::font::Weight::Medium;
use iced::keyboard::{Event::KeyPressed, Key, key::Named};
use iced::mouse::Event::{ButtonPressed, ButtonReleased, CursorMoved};
use iced::mouse::{Button, Cursor, Interaction};
use iced::window::Event::RedrawRequested;
use iced::{Border, Color, Event, Length, Point, Radians, Rectangle, Renderer, Size, Theme};
use iced::{Transformation, Vector, border, color};
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

type Build<'a> = Box<dyn Fn(f32) -> El<'a> + 'a>;

const RISE_PX: f32 = 8.0;
const RISE_SECS: f32 = 0.3;

pub enum Mode<'a> {
    Focus(Option<Message>, f32, Option<Id>),
    Live(Box<dyn Fn() -> f32>, Build<'a>, bool, f32),
    Root(bool, usize, bool),
    Pane,
    Rows(usize),
    Bands([(f32, Color); 3], u8, Option<f32>),
    Turned(Handle, f32),
    Glow,
    Grow(f32),
    Rise(Build<'a>, bool),
    Scrub(f32, f32),
    Pick,
}

pub(super) struct Wrap<'a> {
    pub(super) content: El<'a>,
    pub(super) mode: Mode<'a>,
}

#[derive(Default)]
struct State {
    focused: bool,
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
                if (scroll_y - old).abs() > 1e-3 {
                    let due = *now + Duration::from_millis(80);
                    self.due = Some(due);
                    shell.request_redraw_at(due);
                    return std::mem::replace(&mut self.scrolls, true);
                }
                if let Some(due) = self.due.filter(|due| due > now) {
                    shell.request_redraw_at(due);
                    return true;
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
        let leave = click || key(Named::Escape);
        let submit = enter && !shell.is_event_captured();
        if !self.focused || !leave && !submit {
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
    fn read(&self, kind: Kind) -> Option<String> {
        Some(self.0.read(kind)?.replace(PARAGRAPHS, " "))
    }
    fn write(&mut self, kind: Kind, contents: String) {
        self.0.write(kind, contents);
    }
}

fn eased(risen: f32) -> f32 {
    risen * risen * (3.0 - 2.0 * risen)
}

fn fill(renderer: &mut Renderer, bounds: Rectangle, border: Border, color: Color) {
    let mut quad = Quad::default();
    (quad.bounds, quad.border) = (bounds, border);
    renderer.fill_quad(quad, color);
}

fn draw_bands(renderer: &mut Renderer, stops: &[(f32, Color)], area: Rectangle, view: &Rectangle) {
    let color_at = |at: f32| {
        let end = stops.iter().position(|s| s.0 >= at);
        let end = end.unwrap_or(stops.len() - 1);
        let ((from, a), (to, b)) = (stops[end.saturating_sub(1)], stops[end]);
        let part = (at - from) / (to - from);
        let part = either(part.is_nan(), 1.0, part.clamp(0.0, 1.0));
        let mix = |a: f32, b: f32| a + (b - a) * part;
        Color::from_rgba(mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b), mix(a.a, b.a))
    };
    let count = (area.height / 4.0).ceil().max(1.0);
    let edge = |n: f32| (area.y + area.height * n / count).round();
    for n in (0..count as usize).map(|n| n as f32) {
        let color = color_at((n + 0.5) / count);
        let size = Size::new(area.width, edge(n + 1.0) - edge(n));
        let bounds = Rectangle::new(Point::new(area.x, edge(n)), size);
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

impl Wrap<'_> {
    fn animate(
        &mut self,
        tree: &mut Tree,
        frame: Option<Instant>,
        bounds: Rectangle,
        cursor: Cursor,
        renderer: &Renderer,
        shell: &mut Shell,
    ) {
        let limits = Limits::new(bounds.size(), bounds.size());
        let state = tree.state.downcast_mut::<State>();
        match (&mut self.mode, frame) {
            (Mode::Live(clock, build, true, shown), Some(now)) => {
                let position = clock();
                let wait = position.floor() + 1.15 - position;
                shell.request_redraw_at(now + Duration::from_secs_f32(wait));
                if position.floor() != shown.floor() {
                    *shown = position;
                    self.content = build(*shown);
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
            (Mode::Rise(_, shown), _) => {
                let goal = f32::from(*shown || cursor.is_over(bounds));
                match frame {
                    _ if state.risen == goal => state.last_frame = None,
                    None => shell.request_redraw(),
                    Some(now) => {
                        let was_hidden = state.risen == 0.0;
                        let step = state.last_frame.map_or(FRAME, |last| now - last);
                        let step = step.as_secs_f32() / RISE_SECS;
                        state.risen += (goal - state.risen).clamp(-step, step);
                        if state.risen != goal {
                            state.last_frame = Some(now);
                            shell.request_redraw_at(now + FRAME);
                        } else {
                            state.last_frame = None;
                        }
                        if was_hidden {
                            shell.invalidate_layout();
                            shell.request_redraw();
                        } else if state.risen == 0.0 {
                            self.content = iced::widget::Space::new()
                                .width(Length::Fill)
                                .height(Length::Fill)
                                .into();
                            tree.diff_children(std::slice::from_ref(&self.content));
                        } else {
                            self.layout(tree, renderer, &limits);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn typed_text_only(event: &Event) -> Event {
    let mut event = event.clone();
    if let Event::Keyboard(KeyPressed {
        key,
        modifiers,
        text,
        ..
    }) = &mut event
    {
        let held = modifiers.command() != modifiers.alt();
        let shortcut = held && !(cfg!(target_os = "macos") && modifiers.alt());
        if matches!(key, Key::Character(_)) && shortcut {
            *text = None;
        }
        if let Some(typed) = text.as_mut().filter(|typed| typed.contains(PARAGRAPHS)) {
            *typed = typed.replace(PARAGRAPHS, " ").into();
        }
    }
    event
}

impl Widget<Message, Theme, Renderer> for Wrap<'_> {
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }
    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &Limits) -> Node {
        if let Mode::Rise(build, _) = &self.mode {
            let risen = tree.state.downcast_ref::<State>().risen;
            self.content = if risen > 0.0 {
                build(eased(risen))
            } else {
                iced::widget::Space::new()
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into()
            };
            tree.diff_children(std::slice::from_ref(&self.content));
        }
        let content = self.content.as_widget_mut();
        content.layout(&mut tree.children[0], renderer, limits)
    }
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &Style,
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
        tree::State::new(State {
            first_row: match self.mode {
                Mode::Rows(first) => first,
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
        if let Mode::Rows(first) = self.mode {
            let old = std::mem::replace(&mut tree.state.downcast_mut::<State>().first_row, first);
            let rows = &mut tree.children[0].children;
            let (count, moved) = (rows.len().saturating_sub(2), first.abs_diff(old));
            if moved < count {
                rows[1..=count].rotate_left(either(first > old, moved, count - moved));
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
        cursor: Cursor,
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
        let hidden_rise =
            matches!(self.mode, Mode::Rise(..)) && tree.state.downcast_ref::<State>().risen == 0.0;
        self.animate(tree, frame, bounds, cursor, renderer, shell);
        let state = tree.state.downcast_mut::<State>();
        if let Mode::Root(smooth, lyric_line, load_covers) = &mut self.mode {
            if frame.is_some() && std::mem::take(load_covers) {
                shell.publish(task(App::show_covers));
            }
            let mut flat = Flat(clipboard);
            let child = Child {
                widget: self.content.as_widget_mut(),
                tree: &mut tree.children[0],
                layout,
                renderer,
                clipboard: &mut flat,
                view,
            };
            let glide = state.glide.get_or_insert_with(Default::default);
            (glide.smooth, glide.wanted) = (*smooth, *lyric_line);
            glide.update(child, &typed_text_only(event), cursor, shell);
            return;
        }
        let mut child = Child {
            widget: self.content.as_widget_mut(),
            tree: &mut tree.children[0],
            layout,
            renderer,
            clipboard,
            view,
        };
        match &mut self.mode {
            Mode::Root(..) => unreachable!(),
            Mode::Rise(..) if hidden_rise || state.risen == 0.0 => {}
            Mode::Pane => {
                if state.hold(event, view.y, shell) {
                    return;
                }
                let cursor = either(state.scrolls, Cursor::Unavailable, cursor);
                let outer = SHIFT.swap(bits(bounds.x - view.x, bounds.y - view.y), Relaxed);
                child.update(event, cursor, shell);
                SHIFT.store(outer, Relaxed);
            }
            Mode::Focus(message, ..) => {
                child.update(event, cursor, shell);
                if state.press(event, bounds, cursor, shell) {
                    message.iter().for_each(|m| shell.publish(m.clone()));
                }
            }
            Mode::Pick => {
                let modifier = [Named::Shift, Named::Control, Named::Alt, Named::Super];
                let click = Event::Mouse(ButtonPressed(Button::Left));
                if let Event::Keyboard(KeyPressed { key, .. }) = event
                    && !modifier.iter().any(|m| *key == Key::Named(*m))
                    && child.send(&click, Cursor::Unavailable, shell, false)
                {
                    return PICKED.store(true, Relaxed);
                }
                child.update(event, cursor, shell);
            }
            _ => child.update(event, cursor, shell),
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
