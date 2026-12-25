use iced::Rectangle;
use iced::advanced::widget::operation::{Focusable, Outcome, Scrollable};
use iced::advanced::widget::{Operation, operate};
use iced::widget::Id as WidgetId;

use super::*;
use crate::view::dialog::QUICK_LIST;

impl App {
    pub(crate) fn open_menu(&mut self, kind: MenuKind) -> Effect {
        let (cx, cy) = cursor();
        let (x, y) = match kind {
            MenuKind::Create if self.library_is_narrow() => (64.0, 128.0),
            MenuKind::Create => (self.library_width() - 108.0, 123.0),
            MenuKind::User => (self.view_size().0 - 10.0, 65.0),
            MenuKind::View => {
                let right = self.library_width() + (self.pane_w() + self.main_w()) / 2.0;
                (right - 148.0, cy + 24.0)
            }
            MenuKind::Disc => (crate::pages::disc_x(self), cy + 24.0),
            MenuKind::LibSort => (self.library_width() - 220.0, cy + 24.0),
            _ => (cx, cy + 8.0),
        };
        let dy = y - cy;
        self.menu = Some(Menu {
            x,
            y,
            dy,
            kind,
            ..Default::default()
        });
        None
    }

    pub(crate) fn open_account(&mut self) -> Task<Message> {
        self.menu = None;
        let url = self.session.as_ref().map_or("", |s| &s.server.url);
        let (command, args): (&str, &[&str]) = match std::env::consts::OS {
            "windows" => ("cmd", &["/c", "start", ""]),
            "macos" => ("open", &[]),
            _ => ("xdg-open", &[]),
        };
        let mut cmd = std::process::Command::new(command);
        match cmd.args(args).arg(url).spawn() {
            Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
            Err(error) => return self.toast(&format!("Could not open the browser. {error}")),
        }
        Task::none()
    }

    pub(super) fn close_layer(&mut self) -> Effect {
        if self.menu.is_none() && self.modal.is_none() && self.recording.is_none() {
            if self.full {
                return self.set_full(false);
            }
            self.selection.clear();
            (self.search.page, self.search.library, self.search.songs) = (None, None, None);
        }
        (self.menu, self.modal, self.recording) = (None, None, None);
        (self.held_message, self.search.quick) = (None, None);
        None
    }

    pub(super) fn open_modal(&mut self, id: Id, kind: u8) -> Effect {
        self.menu = None;
        let task = match kind {
            modal::SONG => self.request(&format!("song:{id}"), 0),
            modal::ARTIST => self.request(&format!("artist:{id}"), 0),
            _ => {
                let Some(p) = self.playlist(&id) else {
                    return Some(self.toast("The playlist is not available."));
                };
                if kind == modal::EDIT {
                    let desc = text_editor::Content::with_text(&p.comment);
                    (self.form.name, self.form.public, self.form.description) =
                        (p.name.clone(), p.public, Some(desc));
                }
                Some(Focus::modal().chain(op::select_all("layer")))
            }
        };
        self.modal = Some((id, kind));
        task
    }

    pub fn menu_is(&self, kind: &MenuKind) -> bool {
        let open = self.menu.as_ref().map(|m| std::mem::discriminant(&m.kind));
        open == Some(std::mem::discriminant(kind))
    }

    pub fn menu_on(&self, route: &str) -> bool {
        let (kind, id) = match self.menu.as_ref().map(|m| &m.kind) {
            Some(MenuKind::Album(a)) => ("album", &a.id),
            Some(MenuKind::Artist(a)) => ("artist", &a.id),
            Some(MenuKind::Playlist(p)) => ("playlist", &p.id),
            _ => return false,
        };
        route.split_once(':') == Some((kind, &**id))
    }

    pub(super) fn focus_move(&self, back: bool) -> Task<Message> {
        let layer = self.modal.is_some() || self.menu.is_some();
        operate(Focus::Pick(layer, back.into(), 0, None))
    }
}

pub(super) const EDGE: f32 = 120.0;

pub(super) enum Focus {
    Pick(bool, u8, usize, Option<usize>),
    Set(bool, usize, Option<Rectangle>),
    Lyric(usize, Option<Rectangle>),
    Reveal(&'static str, Rectangle, Option<(f32, f32)>),
}

impl Focus {
    pub(super) fn reveal(list: &'static str, row: Rectangle) -> Self {
        Self::Reveal(list, row, None)
    }

    pub(super) fn lyric(n: usize) -> Task<Message> {
        operate(Self::Lyric(n, None))
    }

    pub(super) fn modal() -> Task<Message> {
        operate(Self::Pick(true, 2, 0, None))
    }
}

impl Operation<Message> for Focus {
    fn traverse(&mut self, f: &mut dyn FnMut(&mut dyn Operation<Message>)) {
        f(self);
    }

    fn container(&mut self, id: Option<&WidgetId>, mut b: Rectangle) {
        let Self::Lyric(left, row) = self else { return };
        if id == Some(&crate::pages::LYRIC_ROW.into()) {
            if *left == 0 && row.is_none() {
                (b.y, b.height) = (b.y - EDGE, b.height + EDGE);
                *row = Some(b);
            }
            *left = left.saturating_sub(1);
        }
    }

    fn scrollable(
        &mut self,
        id: Option<&WidgetId>,
        view: Rectangle,
        content: Rectangle,
        at: iced::Vector,
        state: &mut dyn Scrollable,
    ) {
        let Self::Reveal(list, row, moved) = self else {
            return;
        };
        let quick = *list == QUICK_LIST;
        if id == Some(&WidgetId::from(*list)) && (quick || content.contains(row.center())) {
            let top = row.y - either(quick, 0.0, content.y);
            let y = at.y.min(top).max(top + row.height - view.height);
            state.scroll_to(AbsoluteOffset {
                x: None,
                y: Some(y),
            });
            *moved = (y != at.y).then_some((y, view.height));
        }
    }

    fn focusable(&mut self, id: Option<&WidgetId>, b: Rectangle, state: &mut dyn Focusable) {
        let on = |layer: bool| !layer || id == Some(&"layer".into());
        match self {
            Self::Pick(layer, _, count, at) if on(*layer) => {
                *at = state.is_focused().then_some(*count).or(*at);
                *count += 1;
            }
            Self::Set(layer, left, row) => {
                let hit = on(*layer);
                if hit && *left == 0 && row.is_none() {
                    state.focus();
                    *row = Some(b);
                } else {
                    state.unfocus();
                }
                *left = left.saturating_sub(usize::from(hit));
            }
            _ => {}
        }
    }

    fn finish(&self) -> Outcome<Message> {
        match self {
            &Self::Reveal(crate::view::SCROLL, _, Some((y, h))) => Outcome::Some(task(move |a| {
                a.at.set(y);
                a.scrolled(y, h)
            })),
            &Self::Pick(layer, mode, n, at) if n > 0 => {
                let next = match mode {
                    0 => at.map_or(0, |i| (i + 1) % n),
                    1 => (at.unwrap_or(0) + n - 1) % n,
                    _ => n.min(2) - 1,
                };
                Outcome::Chain(Box::new(Self::Set(layer, next, None)))
            }
            &Self::Set(true, _, Some(row)) => {
                Outcome::Chain(Box::new(Self::reveal(crate::view::LAYER_SCROLL, row)))
            }
            &Self::Set(false, _, Some(row)) | &Self::Lyric(_, Some(row)) => {
                Outcome::Chain(Box::new(Self::reveal(crate::view::SCROLL, row)))
            }
            _ => Outcome::None,
        }
    }
}
