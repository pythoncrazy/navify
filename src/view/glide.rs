use super::{Message, PLAYER_BAR, SCROLL};
use crate::app::{CURSOR, DOWN, MODS, STILL, act, bits};
use crate::pages::LYRIC_FREE;
use crate::theme::either;
use iced::advanced::widget::operation::Scrollable;
use iced::advanced::widget::{Id, Operation, Tree, Widget};
use iced::advanced::{self, Clipboard, Layout};
use iced::keyboard::{Event::KeyPressed, Event::ModifiersChanged, Key, Modifiers};
use iced::mouse::Event::{ButtonPressed, ButtonReleased, CursorMoved, WheelScrolled};
use iced::mouse::{Button, Cursor, ScrollDelta};
use iced::widget::operation::AbsoluteOffset;
use iced::window::Event::{RedrawRequested, Resized, Unfocused};
use iced::{Event, Point, Rectangle, Renderer, Theme, Vector};
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

pub(super) const FRAME: Duration = Duration::from_millis(16);
const NOTCH: f32 = 120.0;

pub(super) type Shell<'a> = advanced::Shell<'a, Message>;

pub(super) struct Child<'a> {
    pub(super) widget: &'a mut dyn Widget<Message, Theme, Renderer>,
    pub(super) tree: &'a mut Tree,
    pub(super) layout: Layout<'a>,
    pub(super) renderer: &'a Renderer,
    pub(super) clipboard: &'a mut dyn Clipboard,
    pub(super) view: &'a Rectangle,
}

impl Child<'_> {
    pub(super) fn update(&mut self, event: &Event, cursor: Cursor, shell: &mut Shell) {
        let (tree, layout, r) = (&mut *self.tree, self.layout, self.renderer);
        let (clipboard, view) = (&mut *self.clipboard, self.view);
        self.widget
            .update(tree, event, layout, cursor, r, clipboard, shell, view);
    }
    fn send(&mut self, event: &Event, at: Cursor, shell: &mut Shell, glide: bool) -> bool {
        let mut messages = Vec::new();
        let mut inner = Shell::new(&mut messages);
        self.update(event, at, &mut inner);
        let captured = inner.is_event_captured();
        if captured && !glide {
            shell.capture_event();
        }
        if inner.is_layout_invalid() {
            shell.invalidate_layout();
        }
        if inner.are_widgets_invalid() {
            shell.invalidate_widgets();
        }
        if !glide {
            shell.request_redraw_at(inner.redraw_request());
        }
        shell.request_input_method(inner.input_method());
        messages.retain(|m| !matches!(m, Message::Noop));
        messages.into_iter().for_each(|m| shell.publish(m));
        captured
    }
    fn wheel(&mut self, y: f32, at: Cursor, shell: &mut Shell, glide: bool) -> bool {
        let delta = ScrollDelta::Pixels { x: 0.0, y };
        self.send(&Event::Mouse(WheelScrolled { delta }), at, shell, glide)
    }
    fn find(&mut self, wants_lyric: bool, target: Option<f32>) -> Find {
        let mut find = Find::default();
        (find.wants_lyric, find.target) = (wants_lyric, target);
        let widget = &mut self.widget;
        widget.operate(self.tree, self.layout, self.renderer, &mut find);
        find
    }
    fn page(&mut self) -> Option<Page> {
        self.find(false, None).page
    }
}

type Page = (Rectangle, Rectangle, f32);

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
        if id == Some(&Id::from(SCROLL)) {
            self.page = Some((bounds, content, translation.y));
            let (x, y) = (Some(0.0), self.target);
            if y.is_some() {
                state.scroll_to(AbsoluteOffset { x, y });
            }
        }
    }
    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if id == Some(&Id::from("lyric")) {
            self.lyric = Some(bounds);
        }
    }
}

#[derive(Default)]
pub(super) struct Glide {
    pub(super) smooth: bool,
    pub(super) wanted: usize,
    rest: f32,
    stepped: Option<Instant>,
    pointer: Point,
    mods: Modifiers,
    line: Option<usize>,
    goal: Option<f32>,
    followed: Option<Instant>,
    offset: f32,
}

impl Glide {
    pub fn update(&mut self, mut child: Child, event: &Event, at: Cursor, shell: &mut Shell) {
        if STILL.swap(false, Relaxed) {
            self.stop();
        }
        self.track(event);
        let is_mouse = matches!(event, Event::Mouse(_)) && at.position().is_some();
        let cursor = either(is_mouse, Cursor::Available(crate::app::cursor().into()), at);
        let wheels = matches!(event, Event::Mouse(WheelScrolled { .. }));
        let follows = self.wanted < LYRIC_FREE;
        let page = (follows && wheels).then(|| child.page()).flatten();
        if !follows {
            self.line = (self.wanted == LYRIC_FREE).then_some(LYRIC_FREE);
            self.goal = None;
        } else if let Event::Window(RedrawRequested(now)) = event {
            self.aim(&mut child);
            self.follow(&mut child, *now, shell);
        } else if page.is_some_and(|(view, ..)| cursor.is_over(view)) {
            self.release(shell);
        }
        let limit = child.layout.bounds().height - PLAYER_BAR;
        if let Event::Mouse(WheelScrolled { delta }) = event
            && let ScrollDelta::Lines { x: 0.0, y } = delta
            && self.mods.is_empty()
            && let Some(at) = cursor.position().filter(|p| p.y < limit)
        {
            if self.smooth {
                self.start(&mut child, at, y * NOTCH, shell);
            } else {
                child.wheel(y * NOTCH, cursor, shell, false);
            }
            return;
        }
        if let Event::Window(RedrawRequested(now)) = event {
            self.step(&mut child, *now, shell);
        }
        let drags = matches!(event, Event::Mouse(CursorMoved { .. } | ButtonPressed(_)));
        let old = (follows && drags).then(|| child.page()).flatten();
        child.send(event, cursor, shell, false);
        let new = old.and_then(|_| child.page());
        let moved = |(old, new): (Page, Page)| (new.2 - old.2).abs() > 0.5;
        if old.zip(new).is_some_and(moved) {
            self.release(shell);
        }
    }
    fn track(&mut self, event: &Event) {
        match event {
            Event::Mouse(CursorMoved { position: p }) => CURSOR.store(bits(p.x, p.y), Relaxed),
            Event::Mouse(ButtonPressed(button)) => {
                self.stop();
                DOWN.fetch_or(*button == Button::Left, Relaxed);
                MODS.store(self.mods.bits(), Relaxed);
            }
            Event::Mouse(ButtonReleased(Button::Left)) => DOWN.store(false, Relaxed),
            Event::Keyboard(ModifiersChanged(mods)) => self.mods = *mods,
            Event::Keyboard(KeyPressed { modifiers, .. }) => MODS.store(modifiers.bits(), Relaxed),
            Event::Window(Unfocused) => self.mods = Modifiers::empty(),
            Event::Window(Resized(_)) => self.line = None,
            _ => {}
        }
    }
    fn stop(&mut self) {
        (self.rest, self.stepped) = (0.0, None);
    }
    fn start(&mut self, child: &mut Child, at: Point, distance: f32, shell: &mut Shell) {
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
    fn step(&mut self, child: &mut Child, now: Instant, shell: &mut Shell) {
        let moves = self.rest != 0.0;
        let elapsed = moves.then(|| elapsed(self.stepped, now, shell));
        let Some(elapsed) = elapsed.flatten() else {
            return;
        };
        let part = self.rest * (1.0 - (-elapsed / 0.04).exp());
        let step = either(self.rest.abs() < 3.0, self.rest, part);
        (self.rest, self.stepped) = (self.rest - step, Some(now));
        match child.wheel(step, Cursor::Available(self.pointer), shell, true) {
            false => self.stop(),
            true if self.rest != 0.0 => shell.request_redraw_at(now + FRAME),
            true => self.stepped = None,
        }
    }
    fn aim(&mut self, child: &mut Child) {
        if self.line == Some(self.wanted) {
            return;
        }
        let Find { page, lyric, .. } = child.find(true, None);
        let Some(((view, content, offset), lyric)) = page.zip(lyric) else {
            return;
        };
        let old = self.line.replace(self.wanted);
        let target = lyric.y - content.y + lyric.height * 0.5 - view.height * 0.45;
        let target = target.clamp(0.0, (content.height - view.height).max(0.0));
        let distance = (target - offset).abs();
        let near = old == Some(LYRIC_FREE) || distance < view.height;
        if self.smooth && old.is_some() && near && distance >= 1.0 {
            self.followed = self.goal.and(self.followed);
            (self.goal, self.offset) = (Some(target), f32::NAN);
        } else {
            self.goal = None;
            child.find(false, Some(target));
        }
    }
    fn follow(&mut self, child: &mut Child, now: Instant, shell: &mut Shell) {
        let Some(goal) = self.goal else { return };
        let elapsed = elapsed(self.followed, now, shell);
        let Some(elapsed) = elapsed else { return };
        let (goal, offset) = child
            .page()
            .map_or((goal, goal), |(view, content, offset)| {
                (goal.min((content.height - view.height).max(0.0)), offset)
            });
        let rest = goal - offset;
        if rest.abs() < 1.0 || (offset - self.offset).abs() < 0.25 {
            self.goal = None;
            child.find(false, Some(goal));
            return;
        }
        (self.goal, self.followed, self.offset) = (Some(goal), Some(now), offset);
        shell.request_redraw_at(now + FRAME);
        child.find(false, Some(offset + rest * (1.0 - (-elapsed / 0.08).exp())));
    }
    fn release(&mut self, shell: &mut Shell) {
        (self.line, self.goal) = (Some(LYRIC_FREE), None);
        shell.publish(act(|a| a.lyric = false));
    }
}

fn elapsed(stepped: Option<Instant>, now: Instant, shell: &mut Shell) -> Option<f32> {
    let due = stepped.map(|t| t + FRAME).filter(|due| *due > now);
    due.into_iter().for_each(|due| shell.request_redraw_at(due));
    let elapsed = stepped.map_or(1.0 / 60.0, |t| (now - t).as_secs_f32());
    due.is_none().then_some(elapsed)
}

pub(super) fn without_shortcut_text(event: &Event) -> Event {
    let mut event = event.clone();
    if let Event::Keyboard(KeyPressed {
        key,
        modifiers: keys,
        text,
        ..
    }) = &mut event
        && matches!(key, Key::Character(_))
        && keys.command() != keys.alt()
        && !(cfg!(target_os = "macos") && keys.alt())
    {
        *text = None;
    }
    event
}
