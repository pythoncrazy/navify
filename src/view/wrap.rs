use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use iced::advanced::image::{Handle, Image, Renderer as _};
use iced::advanced::renderer::{Quad, Style};
use iced::advanced::text::{self, Renderer as _};
use iced::advanced::widget::{Id, Operation, Tree, Widget, operation::Focusable, tree};
use iced::advanced::{Clipboard, Layout, Renderer as _, Shell, layout, overlay};
use iced::font::Weight::Medium;
use iced::keyboard::{Event::KeyPressed, Key, key::Named};
use iced::mouse::Event::{ButtonPressed, ButtonReleased, CursorMoved};
use iced::mouse::{Cursor, Interaction};
use iced::window::Event::RedrawRequested;
use iced::{Color, Event, Length, Point, Radians, Rectangle, Renderer, Size, Theme};
use iced::{Transformation, Vector, border, color};

use super::glide::{Child, FRAME, Glide, without_shortcut_text};
use super::{El, GLOW, Message, fmt_dur};
use crate::app::{ANCHOR, DOWN, SHIFT, bits, cursor, point};
use crate::theme::{self, CHIP, CLEAR, TEXT};

type Build<'a> = Box<dyn Fn(f32) -> El<'a> + 'a>;

pub(super) enum Mode<'a> {
    Focus {
        message: Option<Message>,
        radius: f32,
        id: Option<Id>,
    },
    Live {
        clock: Box<dyn Fn() -> f32>,
        build: Build<'a>,
        running: bool,
        shown: f32,
    },
    Root {
        smooth: bool,
        lyric_line: usize,
        load_covers: bool,
    },
    Pane,
    Rows {
        first: usize,
    },
    Bands {
        stops: Vec<(f32, Color)>,
        height: Option<f32>,
    },
    Turned {
        image: Handle,
        size: f32,
    },
    Glow,
    Grow {
        shadow: f32,
    },
    Rise {
        build: Build<'a>,
        shown: bool,
    },
    Scrub {
        position: f32,
        length: f32,
    },
}

pub(super) struct Wrap<'a> {
    pub(super) content: El<'a>,
    pub(super) mode: Mode<'a>,
}

struct State {
    focused: bool,
    first_row: usize,
    risen: f32,
    due: Option<Instant>,
    scrolls: bool,
    scroll_y: f32,
    hovered: Option<Point>,
    glide: Glide,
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
    fn hold(&mut self, event: &Event, scroll_y: f32, shell: &mut Shell<Message>) -> bool {
        match event {
            Event::Mouse(CursorMoved { .. } | ButtonPressed(_) | ButtonReleased(_)) => {
                (self.due, self.scrolls) = (None, false);
            }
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
                (self.due, self.scrolls) = (None, false);
            }
            _ => {}
        }
        false
    }

    fn press(
        &mut self,
        message: Option<&Message>,
        event: &Event,
        bounds: Rectangle,
        at: Cursor,
        shell: &mut Shell<Message>,
    ) {
        let key = |name| matches!(event, Event::Keyboard(KeyPressed { key: Key::Named(k), .. }) if *k == name);
        let enter = key(Named::Enter) || key(Named::Space);
        let click = matches!(event, Event::Mouse(ButtonPressed(_)));
        if click && at.is_over(bounds) || enter && self.focused {
            let shift = match at.position() {
                Some(p) => Point::from(cursor()) - p,
                None => Point::from(point(SHIFT.load(Relaxed))) - Point::ORIGIN,
            };
            *ANCHOR.lock().expect("the anchor lock") = bounds + shift;
        }
        if !self.focused {
            return;
        }
        if click || key(Named::Escape) {
            self.focused = false;
        } else if enter && !shell.is_event_captured() {
            message.into_iter().for_each(|m| shell.publish(m.clone()));
        } else {
            return;
        }
        if !click {
            shell.capture_event();
        }
        shell.request_redraw();
    }
}

fn eased(risen: f32) -> f32 {
    risen * risen * (3.0 - 2.0 * risen)
}

fn button_scale(bounds: Rectangle, cursor: Cursor) -> f32 {
    match cursor.is_over(bounds) {
        true if DOWN.load(Relaxed) => 0.98,
        true => 1.04,
        false => 1.0,
    }
}

fn draw_bands(renderer: &mut Renderer, stops: &[(f32, Color)], area: Rectangle, view: &Rectangle) {
    let color_at = |at: f32| {
        let end = stops.iter().position(|s| s.0 >= at);
        let end = end.unwrap_or(stops.len() - 1);
        let ((from, a), (to, b)) = (stops[end.saturating_sub(1)], stops[end]);
        let part = (at - from) / (to - from);
        let part = if part.is_nan() {
            1.0
        } else {
            part.clamp(0.0, 1.0)
        };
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
            let quad = Quad {
                bounds,
                ..Quad::default()
            };
            renderer.fill_quad(quad, color);
        }
    }
}

fn draw_scrub(renderer: &mut Renderer, bounds: Rectangle, x: f32, position: f32, length: f32) {
    let from = 12.0 + (bounds.width - 12.0) * position / length;
    let y = bounds.center_y().round();
    if x > from {
        let at = Point::new(bounds.x + from, y - 2.0);
        let quad = Quad {
            bounds: Rectangle::new(at, Size::new(x - from, 4.0)),
            ..Quad::default()
        };
        renderer.fill_quad(quad, color!(0xcacaca));
    }
    let content = fmt_dur(x / bounds.width * length);
    let width = theme::width(&content, 14.0, Medium) + 16.0;
    let at = Point::new((bounds.x + x - width / 2.0).round(), y - 30.0);
    let area = Rectangle::new(at, Size::new(width.ceil(), 24.0));
    let quad = Quad {
        bounds: area,
        border: border::rounded(4),
        ..Quad::default()
    };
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
        renderer.fill_quad(quad, CHIP);
        renderer.fill_text(label, area.center(), TEXT, area);
    });
}

impl Wrap<'_> {
    fn rebuild(&mut self, tree: &mut Tree, layout: Layout, renderer: &Renderer, value: f32) {
        let (Mode::Live { build, .. } | Mode::Rise { build, .. }) = &self.mode else {
            return;
        };
        self.content = build(value);
        tree.diff_children(std::slice::from_ref(&self.content));
        let size = layout.bounds().size();
        let limits = layout::Limits::new(size, size);
        let content = self.content.as_widget_mut();
        content.layout(&mut tree.children[0], renderer, &limits);
    }
}

impl Widget<Message, Theme, Renderer> for Wrap<'_> {
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        if let Mode::Rise { build, .. } = &self.mode {
            self.content = build(eased(tree.state.downcast_ref::<State>().risen));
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
        let content = |renderer: &mut Renderer, cursor, view: &Rectangle| {
            let (widget, tree) = (self.content.as_widget(), &tree.children[0]);
            widget.draw(tree, renderer, theme, style, layout, cursor, view);
        };
        match &self.mode {
            Mode::Live { .. } | Mode::Root { .. } | Mode::Rows { .. } => {
                content(renderer, cursor, view);
            }
            Mode::Bands { stops, height } => {
                let height = height.map_or(bounds.height, |h| h.min(bounds.height));
                let area = Rectangle { height, ..bounds };
                if area.intersects(view) {
                    draw_bands(renderer, stops, area, view);
                }
                content(renderer, cursor, view);
            }
            Mode::Glow => {
                let area = bounds.expand(bounds.width * 60.0 / 232.0);
                renderer.draw_image(Image::new(GLOW.clone()), area, area);
                content(renderer, cursor, view);
            }
            Mode::Grow { shadow } => {
                for i in (0..4).filter(|_| *shadow > 0.0) {
                    let spread = bounds.expand(3.0 - 2.0 * i as f32);
                    let quad = Quad {
                        bounds: spread + Vector::new(0.0, 8.0),
                        border: border::rounded(500),
                        ..Quad::default()
                    };
                    renderer.fill_quad(quad, Color::BLACK.scale_alpha(0.085 * shadow));
                }
                let scale = button_scale(bounds, cursor);
                if scale == 1.0 {
                    return content(renderer, cursor, view);
                }
                let center = bounds.center();
                let grown = Transformation::translate(center.x, center.y)
                    * Transformation::scale(scale)
                    * Transformation::translate(-center.x, -center.y);
                renderer.with_transformation(grown, |r| content(r, cursor, view));
            }
            Mode::Rise { .. } if state.risen == 0.0 => {}
            Mode::Rise { .. } => {
                let down = 8.0 * (1.0 - eased(state.risen));
                if down <= 0.0 {
                    return content(renderer, cursor, view);
                }
                let moved = Transformation::translate(0.0, down);
                renderer.with_transformation(moved, |r| content(r, cursor, view));
            }
            Mode::Pane => {
                let cursor = if state.scrolls {
                    Cursor::Unavailable
                } else {
                    cursor
                };
                let Some(mut clip) = bounds.intersection(view) else {
                    return content(renderer, cursor, view);
                };
                clip.height -= (view.y * 0.618).fract() * 0.01;
                renderer.with_layer(clip, |r| content(r, cursor, &clip.expand(1.0)));
            }
            Mode::Turned { image, size } => {
                content(renderer, cursor, view);
                if let Some(clip) = bounds.intersection(view) {
                    let x = bounds.x + bounds.width * 0.85 - size / 2.0;
                    let y = bounds.y + bounds.height * 0.64 - size / 2.0;
                    let area = Rectangle::new(Point::new(x, y), Size::new(*size, *size));
                    let image = Image::new(image.clone()).rotation(Radians(25f32.to_radians()));
                    renderer.with_layer(clip, |r| r.draw_image(image.snap(true), area, bounds));
                }
            }
            Mode::Scrub { position, length } => {
                content(renderer, cursor, view);
                if let Some(at) = cursor.position_over(bounds) {
                    draw_scrub(renderer, bounds, at.x - bounds.x, *position, *length);
                }
            }
            Mode::Focus { radius, .. } => {
                content(renderer, cursor, view);
                if state.focused {
                    let gap = radius.min(4.0);
                    let quad = Quad {
                        bounds: bounds.expand(gap),
                        border: border::rounded(radius + gap).color(TEXT).width(2),
                        ..Quad::default()
                    };
                    renderer.fill_quad(quad, CLEAR);
                }
            }
        }
    }

    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        let first_row = match self.mode {
            Mode::Rows { first } => first,
            _ => usize::MAX,
        };
        let shown = matches!(self.mode, Mode::Rise { shown: true, .. });
        tree::State::new(State {
            focused: false,
            first_row,
            risen: if shown { 1.0 } else { 0.0 },
            due: None,
            scrolls: false,
            scroll_y: f32::NAN,
            hovered: None,
            glide: Glide::default(),
        })
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        if let Mode::Rows { first } = self.mode {
            let state = tree.state.downcast_mut::<State>();
            let old = std::mem::replace(&mut state.first_row, first);
            let rows = &mut tree.children[0].children;
            let (count, moved) = (rows.len().saturating_sub(2), first.abs_diff(old));
            if moved < count {
                match first > old {
                    true => rows[1..=count].rotate_left(moved),
                    false => rows[1..=count].rotate_right(moved),
                }
            }
        }
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        if let Mode::Focus { id, .. } = &self.mode {
            let state = tree.state.downcast_mut::<State>();
            operation.focusable(id.as_ref(), layout.bounds(), state);
        }
        operation.traverse(&mut |operation| {
            let content = self.content.as_widget_mut();
            content.operate(&mut tree.children[0], layout, renderer, operation);
        });
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout,
        cursor: Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<Message>,
        view: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let frame = match event {
            Event::Window(RedrawRequested(now)) => Some(*now),
            _ => None,
        };
        let state = tree.state.downcast_mut::<State>();
        match &mut self.mode {
            Mode::Live {
                clock,
                running: true,
                shown,
                ..
            } => {
                if let Some(now) = frame {
                    let position = clock();
                    let wait = position.floor() + 1.15 - position;
                    shell.request_redraw_at(now + Duration::from_secs_f32(wait));
                    if position.floor() != shown.floor() {
                        *shown = position;
                        self.rebuild(tree, layout, renderer, position);
                    }
                }
            }
            Mode::Scrub { .. } => {
                let hovered = cursor.position_over(bounds);
                if hovered != state.hovered {
                    shell.request_redraw();
                }
                state.hovered = hovered;
            }
            Mode::Rise { shown, .. } => {
                let goal = if *shown || cursor.is_over(bounds) {
                    1.0
                } else {
                    0.0
                };
                if state.risen == goal {
                    state.due = None;
                } else if let Some(now) = frame {
                    let elapsed = state.due.map_or(FRAME, |last| now - last);
                    let step = elapsed.as_secs_f32() / 0.3;
                    state.risen += (goal - state.risen).clamp(-step, step);
                    state.due = Some(now);
                    if state.risen != goal {
                        shell.request_redraw_at(now + FRAME);
                    }
                    let shade = eased(state.risen);
                    self.rebuild(tree, layout, renderer, shade);
                } else {
                    shell.request_redraw();
                }
            }
            _ => {}
        }
        let state = tree.state.downcast_mut::<State>();
        let mut child = Child {
            widget: self.content.as_widget_mut(),
            tree: &mut tree.children[0],
            layout,
            renderer,
            clipboard,
            view,
        };
        match &mut self.mode {
            Mode::Root {
                smooth,
                lyric_line,
                load_covers,
            } => {
                if frame.is_some() && std::mem::take(load_covers) {
                    shell.publish(Message::Covers);
                }
                let event = without_shortcut_text(event);
                let glide = &mut state.glide;
                glide.update(child, &event, cursor, shell, *smooth, *lyric_line);
            }
            Mode::Pane => {
                if state.hold(event, view.y, shell) {
                    return;
                }
                let cursor = if state.scrolls {
                    Cursor::Unavailable
                } else {
                    cursor
                };
                let shift = bits(bounds.x - view.x, bounds.y - view.y);
                let outer = SHIFT.swap(shift, Relaxed);
                child.update(event, cursor, shell);
                SHIFT.store(outer, Relaxed);
            }
            Mode::Focus { message, .. } => {
                child.update(event, cursor, shell);
                state.press(message.as_ref(), event, bounds, cursor, shell);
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
        let state = tree.state.downcast_ref::<State>();
        if state.scrolls || matches!(self.mode, Mode::Rise { .. }) {
            return Interaction::None;
        }
        let content = self.content.as_widget();
        content.mouse_interaction(&tree.children[0], layout, cursor, view, renderer)
    }
}
