use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use iced::advanced::widget::operation::Scrollable;
use iced::advanced::widget::{Id, Operation, Tree, Widget};
use iced::advanced::{Clipboard, Layout, Shell};
use iced::keyboard::{Event::KeyPressed, Event::ModifiersChanged, Key};
use iced::mouse::Event::{ButtonPressed, ButtonReleased, CursorMoved, WheelScrolled};
use iced::mouse::{Button, Cursor, ScrollDelta};
use iced::widget::operation::AbsoluteOffset;
use iced::window::Event::{RedrawRequested, Resized};
use iced::{Event, Point, Rectangle, Renderer, Theme, Vector};

use super::{Message, PLAYER_BAR, SCROLL};
use crate::app::{CURSOR, DOWN, MODS, STILL, act, bits, cursor};
use crate::pages::{LYRIC_FREE, LYRIC_OFF};

pub(super) const FRAME: Duration = Duration::from_millis(16);
const NOTCH: f32 = 120.0;

pub(super) struct Child<'a> {
    pub(super) widget: &'a mut dyn Widget<Message, Theme, Renderer>,
    pub(super) tree: &'a mut Tree,
    pub(super) layout: Layout<'a>,
    pub(super) renderer: &'a Renderer,
    pub(super) clipboard: &'a mut dyn Clipboard,
    pub(super) view: &'a Rectangle,
}

impl Child<'_> {
    pub(super) fn update(&mut self, event: &Event, cursor: Cursor, shell: &mut Shell<Message>) {
        self.widget.update(
            self.tree,
            event,
            self.layout,
            cursor,
            self.renderer,
            self.clipboard,
            shell,
            self.view,
        );
    }

    fn send(&mut self, event: &Event, at: Cursor, shell: &mut Shell<Message>, glide: bool) -> bool {
        let mut messages = Vec::new();
        let mut inner = Shell::new(&mut messages);
        self.update(event, at, &mut inner);
        let captured = inner.is_event_captured();
        if inner.is_layout_invalid() {
            shell.invalidate_layout();
        }
        if inner.are_widgets_invalid() {
            shell.invalidate_widgets();
        }
        if !glide {
            if captured {
                shell.capture_event();
            }
            shell.request_redraw_at(inner.redraw_request());
        }
        shell.request_input_method(inner.input_method());
        let messages = messages.into_iter();
        messages
            .filter(|m| !matches!(m, Message::Noop))
            .for_each(|m| shell.publish(m));
        captured
    }

    fn wheel(&mut self, y: f32, at: Cursor, shell: &mut Shell<Message>, glide: bool) -> bool {
        let delta = ScrollDelta::Pixels { x: 0.0, y };
        self.send(&Event::Mouse(WheelScrolled { delta }), at, shell, glide)
    }

    fn find(&mut self, lyric: bool, target: Option<f32>) -> Find {
        let mut find = Find {
            wants_lyric: lyric,
            target,
            ..Find::default()
        };
        self.widget
            .operate(self.tree, self.layout, self.renderer, &mut find);
        find
    }

    fn page(&mut self) -> Option<Page> {
        self.find(false, None).page
    }
}

#[derive(Clone, Copy)]
struct Page {
    bounds: Rectangle,
    content: Rectangle,
    offset: f32,
}

impl Page {
    fn end(&self) -> f32 {
        (self.content.height - self.bounds.height).max(0.0)
    }
}

#[derive(Default)]
struct Find {
    wants_lyric: bool,
    target: Option<f32>,
    page: Option<Page>,
    lyric: Option<Rectangle>,
}

impl Operation for Find {
    fn traverse(&mut self, visit: &mut dyn FnMut(&mut dyn Operation)) {
        if self.page.is_none() || self.wants_lyric && self.lyric.is_none() {
            visit(self);
        }
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        content: Rectangle,
        translation: Vector,
        state: &mut dyn Scrollable,
    ) {
        if id != Some(&Id::from(SCROLL)) {
            return;
        }
        self.page = Some(Page {
            bounds,
            content,
            offset: translation.y,
        });
        if self.target.is_some() {
            state.scroll_to(AbsoluteOffset {
                x: Some(0.0),
                y: self.target,
            });
        }
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if id == Some(&Id::from("lyric")) {
            self.lyric = Some(bounds);
        }
    }
}

struct Goal {
    target: f32,
    stepped: Option<Instant>,
    offset: f32,
}

pub(super) struct Glide {
    rest: f32,
    stepped: Option<Instant>,
    pointer: Point,
    modified: bool,
    line: usize,
    goal: Option<Goal>,
}

impl Default for Glide {
    fn default() -> Self {
        Self {
            rest: 0.0,
            stepped: None,
            pointer: Point::ORIGIN,
            modified: false,
            line: LYRIC_OFF,
            goal: None,
        }
    }
}

impl Glide {
    pub(super) fn update(
        &mut self,
        mut child: Child,
        event: &Event,
        cursor: Cursor,
        shell: &mut Shell<Message>,
        smooth: bool,
        line: usize,
    ) {
        if STILL.swap(false, Relaxed) {
            self.stop();
        }
        self.track(event);
        let cursor = exact(event, cursor);
        let follows = line < LYRIC_FREE;
        match event {
            _ if !follows => (self.line, self.goal) = (line, None),
            Event::Window(RedrawRequested(now)) => {
                self.follow(&mut child, *now, shell, smooth, line);
            }
            Event::Mouse(WheelScrolled { .. })
                if child.page().is_some_and(|p| cursor.is_over(p.bounds)) =>
            {
                self.release(shell);
            }
            _ => {}
        }
        let limit = child.layout.bounds().height - PLAYER_BAR;
        if let Event::Mouse(WheelScrolled {
            delta: ScrollDelta::Lines { x: 0.0, y },
        }) = event
            && !self.modified
            && let Some(at) = cursor.position().filter(|p| p.y < limit)
        {
            if smooth {
                self.start(&mut child, at, y * NOTCH, shell);
            } else {
                child.wheel(y * NOTCH, cursor, shell, false);
            }
            return;
        }
        if let Event::Window(RedrawRequested(now)) = event
            && self.rest != 0.0
        {
            self.step(&mut child, *now, shell);
        }
        let drags = matches!(event, Event::Mouse(CursorMoved { .. } | ButtonPressed(_)));
        let old = (follows && drags).then(|| child.page()).flatten();
        child.send(event, cursor, shell, false);
        if let Some(old) = old
            && let Some(new) = child.page()
            && (new.offset - old.offset).abs() > 0.5
        {
            self.release(shell);
        }
    }

    fn track(&mut self, event: &Event) {
        match event {
            Event::Mouse(CursorMoved { position: p }) => CURSOR.store(bits(p.x, p.y), Relaxed),
            Event::Mouse(ButtonPressed(button)) => {
                self.stop();
                if *button == Button::Left {
                    DOWN.store(true, Relaxed);
                }
            }
            Event::Mouse(ButtonReleased(Button::Left)) => DOWN.store(false, Relaxed),
            Event::Keyboard(ModifiersChanged(keys)) => {
                MODS.store(keys.bits(), Relaxed);
                self.modified = !keys.is_empty();
            }
            Event::Window(Resized(_)) => self.line = LYRIC_OFF,
            _ => {}
        }
    }

    fn stop(&mut self) {
        (self.rest, self.stepped) = (0.0, None);
    }

    fn start(&mut self, child: &mut Child, at: Point, distance: f32, shell: &mut Shell<Message>) {
        self.pointer = at;
        if self.rest * distance < 0.0 {
            self.stop();
        }
        self.rest += distance;
        if self.stepped.is_some() {
            return shell.capture_event();
        }
        let step = self.rest * 0.35;
        (self.rest, self.stepped) = (self.rest - step, Some(Instant::now()));
        if !child.wheel(step, Cursor::Available(at), shell, false) {
            self.stop();
        }
    }

    fn step(&mut self, child: &mut Child, now: Instant, shell: &mut Shell<Message>) {
        let Some(elapsed) = elapsed(self.stepped, now, shell) else {
            return;
        };
        let step = match self.rest.abs() < 3.0 {
            true => self.rest,
            false => self.rest * (1.0 - (-elapsed / 0.04).exp()),
        };
        (self.rest, self.stepped) = (self.rest - step, Some(now));
        match child.wheel(step, Cursor::Available(self.pointer), shell, true) {
            false => self.stop(),
            true if self.rest != 0.0 => shell.request_redraw_at(now + FRAME),
            true => self.stepped = None,
        }
    }

    fn follow(
        &mut self,
        child: &mut Child,
        now: Instant,
        shell: &mut Shell<Message>,
        smooth: bool,
        line: usize,
    ) {
        if self.line != line
            && let Find {
                page: Some(page),
                lyric: Some(lyric),
                ..
            } = child.find(true, None)
        {
            let old = std::mem::replace(&mut self.line, line);
            let top = lyric.y - page.content.y;
            let target = top + lyric.height * 0.5 - page.bounds.height * 0.45;
            let target = target.clamp(0.0, page.end());
            let distance = (target - page.offset).abs();
            let near = old == LYRIC_FREE || distance < page.bounds.height;
            if smooth && old != LYRIC_OFF && near && distance >= 1.0 {
                self.goal = Some(Goal {
                    target,
                    stepped: self.goal.take().and_then(|g| g.stepped),
                    offset: f32::NAN,
                });
            } else {
                self.goal = None;
                child.find(false, Some(target));
            }
        }
        let Some(goal) = &mut self.goal else {
            return;
        };
        let Some(elapsed) = elapsed(goal.stepped, now, shell) else {
            return;
        };
        let page = child.page();
        goal.target = page.map_or(goal.target, |p| goal.target.min(p.end()));
        let offset = page.map_or(goal.target, |p| p.offset);
        let rest = goal.target - offset;
        let next = if rest.abs() < 1.0 || (offset - goal.offset).abs() < 0.25 {
            let target = goal.target;
            self.goal = None;
            target
        } else {
            (goal.stepped, goal.offset) = (Some(now), offset);
            shell.request_redraw_at(now + FRAME);
            offset + rest * (1.0 - (-elapsed / 0.08).exp())
        };
        child.find(false, Some(next));
    }

    fn release(&mut self, shell: &mut Shell<Message>) {
        (self.line, self.goal) = (LYRIC_FREE, None);
        shell.publish(act(|a| a.lyric = false));
    }
}

fn elapsed(stepped: Option<Instant>, now: Instant, shell: &mut Shell<Message>) -> Option<f32> {
    let due = stepped.map(|t| t + FRAME).filter(|due| *due > now);
    if let Some(due) = due {
        shell.request_redraw_at(due);
        return None;
    }
    Some(stepped.map_or(1.0 / 60.0, |t| (now - t).as_secs_f32()))
}

fn exact(event: &Event, at: Cursor) -> Cursor {
    match (event, at) {
        (Event::Mouse(_), Cursor::Available(_)) => Cursor::Available(cursor().into()),
        _ => at,
    }
}

pub(super) fn without_shortcut_text(event: &Event) -> Event {
    let mut event = event.clone();
    if let Event::Keyboard(KeyPressed {
        key: Key::Character(_),
        modifiers,
        text,
        ..
    }) = &mut event
        && modifiers.command() != modifiers.alt()
        && !(cfg!(target_os = "macos") && modifiers.alt())
    {
        *text = None;
    }
    event
}
