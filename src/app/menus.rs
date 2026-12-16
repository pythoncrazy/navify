use super::*;

impl App {
    pub(super) fn open_menu(&mut self, kind: MenuKind) {
        let (cursor_x, cursor_y) = cursor();
        let (x, y) = match kind {
            MenuKind::Create if self.lib_mini() => (64.0, 128.0),
            MenuKind::Create => (self.lib_w() - 108.0, 123.0),
            MenuKind::User => (self.view_size().0 - 338.0, 65.0),
            MenuKind::View => {
                let right = self.lib_w() + (self.pane_w() + self.main_w()) / 2.0;
                (right - 148.0, cursor_y + 24.0)
            }
            MenuKind::Disc => (crate::pages::disc_x(self), cursor_y + 24.0),
            MenuKind::LibSort => (self.lib_w() - 220.0, cursor_y + 24.0),
            _ => (cursor_x, cursor_y + 8.0),
        };
        self.menu = Some(Menu {
            x,
            y,
            dx: 0.0,
            dy: y - cursor_y,
            kind,
            sub: 0,
            sub_y: 0.0,
            find: String::new(),
            row: String::new(),
        });
    }

    pub(super) fn open_menu_below(&mut self, open: Message, dx: f32, dy: f32) -> Task<Message> {
        let task = self.update(open);
        let anchor = *ANCHOR.lock().expect("the anchor lock");
        if let Some(menu) = &mut self.menu {
            (menu.x, menu.y) = (anchor.x + dx, anchor.y + anchor.height + dy);
            (menu.dx, menu.dy) = (anchor.width - 2.0 * dx, anchor.height / 2.0 + dy);
        }
        task
    }

    pub(super) fn open_item_menu(&mut self, route: &str) -> Task<Message> {
        let kind = match route.split_once(':') {
            Some(("playlist", id)) => self.playlist(id).cloned().map(MenuKind::Playlist),
            Some(("album", id)) => self.find_album(id).map(|a| MenuKind::Album(Box::new(a))),
            Some(("artist", id)) => self.find_artist(id).cloned().map(MenuKind::Artist),
            _ => None,
        };
        let menu = kind.map(|kind| self.update(Message::Menu(Box::new(kind))));
        menu.unwrap_or_else(Task::none)
    }

    pub(super) fn close_layer(&mut self) -> Task<Message> {
        if self.menu.is_none() && self.modal.is_none() && self.recording.is_none() {
            if self.full {
                return self.set_full(false);
            }
            self.deselect();
            (self.pl_find, self.lib_find, self.pl_more) = (None, None, None);
        }
        (self.menu, self.modal, self.recording, self.held) = (None, None, None, None);
        self.quick = None;
        Task::none()
    }

    pub(super) fn open_modal(&mut self, id: Id, kind: u8) -> Task<Message> {
        self.menu = None;
        let page = match kind {
            modal::SONG => "song",
            modal::ARTIST => "artist",
            _ => return self.open_playlist_modal(id, kind),
        };
        let load = self.request(&format!("{page}:{id}"), 0);
        self.modal = Some((id, kind));
        load
    }

    fn open_playlist_modal(&mut self, id: Id, kind: u8) -> Task<Message> {
        let Some(p) = self.playlist(&id) else {
            return self.toast("The playlist is not available.");
        };
        if kind == modal::EDIT {
            let comment = text_editor::Content::with_text(&p.comment);
            (self.new_pl, self.new_pl_desc, self.new_pl_public) =
                (p.name.clone(), Some(comment), p.public);
        }
        self.modal = Some((id, kind));
        focus_modal().chain(op::select_all(iced::widget::Id::new("layer")))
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
        layer_focus(layer, move |current, count| match current {
            Some(i) => (i + if back { count - 1 } else { 1 }) % count,
            None if back => count - 1,
            None => 0,
        })
    }
}

pub(super) fn focus_modal() -> Task<Message> {
    layer_focus(true, |_, count| count.min(2) - 1)
}

fn layer_focus(
    layer: bool,
    pick: impl Fn(Option<usize>, usize) -> usize + Send + 'static,
) -> Task<Message> {
    use iced::advanced::widget::operation::{Focusable, Outcome};
    use iced::advanced::widget::{Id, Operation};
    type Pick = Box<dyn Fn(Option<usize>, usize) -> usize + Send>;
    struct Focus {
        layer: bool,
        pick: Option<Pick>,
        count: usize,
        target: Option<usize>,
    }
    impl Operation<Message> for Focus {
        fn traverse(&mut self, f: &mut dyn FnMut(&mut dyn Operation<Message>)) {
            f(self);
        }
        fn focusable(&mut self, id: Option<&Id>, _: iced::Rectangle, s: &mut dyn Focusable) {
            let included = !self.layer || id == Some(&Id::from("layer"));
            let i = included.then_some(self.count);
            self.count += usize::from(included);
            if self.pick.is_none() {
                match i.is_some() && i == self.target {
                    true => s.focus(),
                    false => s.unfocus(),
                }
            } else if included && s.is_focused() {
                self.target = i;
            }
        }
        fn finish(&self) -> Outcome<Message> {
            match &self.pick {
                Some(pick) if self.count > 0 => Outcome::Chain(Box::new(Focus {
                    layer: self.layer,
                    pick: None,
                    count: 0,
                    target: Some(pick(self.target, self.count)),
                })),
                _ => Outcome::None,
            }
        }
    }
    iced::advanced::widget::operate(Focus {
        layer,
        pick: Some(Box::new(pick)),
        count: 0,
        target: None,
    })
}
