use iced::advanced::widget::Operation;
use iced::advanced::widget::operation::{Focusable, Outcome, Scrollable};

use super::*;

impl App {
    pub(crate) fn open_menu(&mut self, kind: MenuKind) -> Effect {
        let (cursor_x, cursor_y) = cursor();
        let (x, y) = match kind {
            MenuKind::Create if self.library_is_narrow() => (64.0, 128.0),
            MenuKind::Create => (self.library_width() - 108.0, 123.0),
            MenuKind::User => (self.view_size().0 - 10.0, 65.0),
            MenuKind::View => {
                let right = self.library_width() + (self.pane_w() + self.main_w()) / 2.0;
                (right - 148.0, cursor_y + 24.0)
            }
            MenuKind::Disc => (crate::pages::disc_x(self), cursor_y + 24.0),
            MenuKind::LibSort => (self.library_width() - 220.0, cursor_y + 24.0),
            _ => (cursor_x, cursor_y + 8.0),
        };
        self.menu = Some(Menu {
            x,
            y,
            dy: y - cursor_y,
            kind,
            ..Default::default()
        });
        None
    }

    pub(super) fn open_menu_below(&mut self, open: Message, dx: f32, dy: f32) -> Effect {
        let task = self.handle(open);
        let anchor = *ANCHOR.lock().expect("the anchor lock");
        if let Some(menu) = &mut self.menu {
            (menu.x, menu.y) = (anchor.x + dx, anchor.y + anchor.height + dy);
            (menu.dx, menu.dy) = (anchor.width - 2.0 * dx, anchor.height / 2.0 + dy);
        }
        task
    }

    pub(crate) fn open_account(&mut self) -> Task<Message> {
        self.menu = None;
        let url = self.session.as_ref().map_or("", |s| &s.server.url);
        let (command, args): (&str, &[&str]) = match std::env::consts::OS {
            "windows" => ("cmd", &["/c", "start", ""]),
            "macos" => ("open", &[]),
            _ => ("xdg-open", &[]),
        };
        let mut command = std::process::Command::new(command);
        match command.args(args).arg(url).spawn() {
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
            self.deselect();
            (self.playlist_search, self.library_search, self.song_finder) = (None, None, None);
        }
        (self.menu, self.modal, self.recording) = (None, None, None);
        (self.held_message, self.quick_text) = (None, None);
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
                    let comment = text_editor::Content::with_text(&p.comment);
                    (self.playlist_name, self.playlist_public) = (p.name.clone(), p.public);
                    self.playlist_description = Some(comment);
                }
                Some(focus_modal().chain(op::select_all("layer")))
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
        match back {
            true => focus_by(layer, |at, count| (at.unwrap_or(0) + count - 1) % count),
            false => focus_by(layer, |at, count| at.map_or(0, |i| (i + 1) % count)),
        }
    }
}

type Pick = fn(Option<usize>, usize) -> usize;

#[derive(Default)]
struct Focus {
    layer: bool,
    pick: Option<Pick>,
    count: usize,
    target: Option<usize>,
    row: Option<iced::Rectangle>,
}

impl Operation<Message> for Focus {
    fn traverse(&mut self, f: &mut dyn FnMut(&mut dyn Operation<Message>)) {
        f(self);
    }

    fn focusable(
        &mut self,
        id: Option<&iced::widget::Id>,
        bounds: iced::Rectangle,
        state: &mut dyn Focusable,
    ) {
        let included = !self.layer || id == Some(&"layer".into());
        let target = included && self.target == Some(self.count);
        match self.pick {
            Some(_) if included && state.is_focused() => self.target = Some(self.count),
            Some(_) => {}
            None if target => {
                state.focus();
                self.row = Some(bounds);
            }
            None => state.unfocus(),
        }
        self.count += usize::from(included);
    }

    fn finish(&self) -> Outcome<Message> {
        match (self.pick, self.row) {
            (Some(pick), _) if self.count > 0 => Outcome::Chain(Box::new(Focus {
                layer: self.layer,
                target: Some(pick(self.target, self.count)),
                ..Focus::default()
            })),
            (None, Some(row)) => {
                let list = either(self.layer, crate::view::LAYER_SCROLL, crate::view::SCROLL);
                Outcome::Chain(Box::new(Reveal::new(list, row, false)))
            }
            _ => Outcome::None,
        }
    }
}

pub(super) struct Reveal {
    list: &'static str,
    row: iced::Rectangle,
    in_list: bool,
    moved: Option<(f32, f32)>,
}

impl Reveal {
    pub(super) fn new(list: &'static str, row: iced::Rectangle, in_list: bool) -> Self {
        Self {
            list,
            row,
            in_list,
            moved: None,
        }
    }
}

impl Operation<Message> for Reveal {
    fn traverse(&mut self, f: &mut dyn FnMut(&mut dyn Operation<Message>)) {
        f(self);
    }

    fn scrollable(
        &mut self,
        id: Option<&iced::widget::Id>,
        view: iced::Rectangle,
        content: iced::Rectangle,
        at: iced::Vector,
        state: &mut dyn Scrollable,
    ) {
        let (list, row, in_list) = (self.list, self.row, self.in_list);
        if id == Some(&list.into()) && (in_list || content.contains(row.center())) {
            let top = row.y - either(in_list, 0.0, content.y);
            let y = at.y.min(top).max(top + row.height - view.height);
            state.scroll_to(AbsoluteOffset {
                x: None,
                y: Some(y),
            });
            self.moved = (y != at.y).then_some((y, view.height));
        }
    }

    fn finish(&self) -> Outcome<Message> {
        match self.moved {
            Some((y, height)) if self.list == crate::view::SCROLL => {
                Outcome::Some(task(move |a| {
                    a.at.set(y);
                    a.scrolled(y, height)
                }))
            }
            _ => Outcome::None,
        }
    }
}

pub(super) fn focus_modal() -> Task<Message> {
    focus_by(true, |_, count| count.min(2) - 1)
}

fn focus_by(layer: bool, pick: Pick) -> Task<Message> {
    iced::advanced::widget::operate(Focus {
        layer,
        pick: Some(pick),
        ..Focus::default()
    })
}
