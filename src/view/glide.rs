use super::{Message, PLAYER_BAR};
use crate::api::PARAGRAPHS;
use crate::app::{App, CURSOR, DOWN, MODS, STILL, act, bits};
use crate::pages::LYRIC_FREE;
use crate::theme::either;
use iced::advanced::widget::{Tree, Widget};
use iced::advanced::{self, Clipboard, Layout};
use iced::keyboard::{Event::KeyPressed, Event::ModifiersChanged, Key, Modifiers};
use iced::mouse::{Button, Cursor, Event::*, ScrollDelta};
use iced::window::Event::{RedrawRequested, Resized, Unfocused};
use iced::{Event, Point, Rectangle, Renderer, Theme};
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

pub(super) const FRAME: Duration = Duration::from_millis(16);
const NOTCH: f32 = 120.0;

pub(super) type Shell<'a> = advanced::Shell<'a, Message>;
type Page = (Rectangle, Rectangle, f32);

pub(super) struct Child<'a>(
    pub(super) &'a mut dyn Widget<Message, Theme, Renderer>,
    pub(super) &'a mut Tree,
    pub(super) Layout<'a>,
    pub(super) &'a Renderer,
    pub(super) &'a mut dyn Clipboard,
    pub(super) &'a Rectangle,
);

impl Child<'_> {
    pub fn send(&mut self, event: &Event, at: Cursor, shell: &mut Shell, glide: bool) -> bool {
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
    aimed: f32,
}

impl Glide {
    pub fn update(&mut self, mut child: Child, mut event: Event, at: Cursor, shell: &mut Shell) {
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
                    } else {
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
