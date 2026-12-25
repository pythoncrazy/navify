use iced::Rectangle;
use iced::advanced::widget::operation::{Focusable, Outcome, Scrollable};
use iced::advanced::widget::{Id as WidgetId, Operation, operate};

use super::*;
use crate::view::{LAYER_SCROLL, SCROLL, dialog::QUICK_LIST};

pub(crate) fn account_url(raw: &str) -> Option<String> {
    (!raw.bytes().any(|b| b.is_ascii_control()))
        .then(|| reqwest::Url::parse(raw).ok())
        .flatten()
        .filter(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
        .map(|u| u.as_str().replace('"', "%22"))
}

impl App {
    pub(crate) fn open_menu(&mut self, kind: MenuKind) -> Effect {
        let ((cx, cy), lib) = (cursor(), self.library_width());
        let (x, y) = match kind {
            MenuKind::Create if self.library_is_narrow() => (64.0, 128.0),
            MenuKind::Create => (lib - 108.0, 123.0),
            MenuKind::User => (self.view_size().0 - 10.0, 65.0),
            MenuKind::View => (
                lib + (self.pane_w() + self.main_w()) / 2.0 - 148.0,
                cy + 24.0,
            ),
            MenuKind::Disc => (crate::pages::disc_x(self), cy + 24.0),
            MenuKind::LibSort => (lib - 220.0, cy + 24.0),
            _ => (cx, cy + 8.0),
        };
        let mut menu = Menu::default();
        (menu.x, menu.y, menu.dy, menu.kind) = (x, y, y - cy, kind);
        self.menu = Some(menu);
        None
    }
    pub(crate) fn open_account(&mut self) -> Task<Message> {
        self.menu = None;
        let url = self.session.as_ref().map_or("", |s| &s.server.url);
        let Some(url) = account_url(url) else {
            return self.toast("Could not open the browser. The server address is not valid.");
        };
        let (bin, args): (&str, &[&str]) = match std::env::consts::OS {
            "windows" => ("rundll32.exe", &["url.dll,FileProtocolHandler"]),
            "macos" => ("open", &[]),
            _ => ("xdg-open", &[]),
        };
        let mut cmd = std::process::Command::new(bin);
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
    pub(crate) fn library_menu(&mut self, route: String) -> Effect {
        let kind = match route.split_once(':')? {
            ("playlist", id) => MenuKind::Playlist(self.playlist(id)?.clone()),
            ("album", id) => MenuKind::Album(self.find_album(id)?.clone().into()),
            ("artist", id) => MenuKind::Artist(self.find_artist(id)?.clone()),
            _ => return None,
        };
        self.open_menu(kind)
    }
    pub(crate) fn open_modal(&mut self, (id, kind): (Id, u8)) -> Effect {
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
        operate(Focus::new(Op::Pick(layer, back.into(), 0, None)))
    }
    pub(crate) fn find_scroll(
        lyric: bool,
        target: Option<f32>,
        run: impl FnOnce(&mut dyn Operation),
    ) -> (Option<(Rectangle, Rectangle, f32)>, Option<Rectangle>) {
        let mut op = TreeOp(Op::Find(lyric, target, None, None), |_| Outcome::None);
        run(&mut op);
        match op.0 {
            Op::Find(_, _, page, hit) => (page, hit),
            _ => unreachable!(),
        }
    }
}

pub(super) const EDGE: f32 = 120.0;
pub(super) type Focus = TreeOp<Message>;
type Page = (Rectangle, Rectangle, f32);

pub(super) struct TreeOp<T>(Op, fn(&Op) -> Outcome<T>);

enum Op {
    Find(bool, Option<f32>, Option<Page>, Option<Rectangle>),
    Pick(bool, u8, usize, Option<usize>),
    Set(bool, usize, Option<Rectangle>),
    Lyric(WidgetId, Option<Rectangle>),
    Reveal(&'static str, Rectangle, Option<(f32, f32)>),
}

impl Focus {
    fn new(op: Op) -> Self {
        Self(op, |op| match op {
            Op::Reveal(SCROLL, _, Some((y, h))) => {
                let (y, h) = (*y, *h);
                Outcome::Some(task(move |a| (a.at.set(y), a.scrolled(y, h)).1))
            }
            Op::Pick(layer, mode, n, at) if *n > 0 => {
                let next = match mode {
                    0 => at.map_or(0, |i| (i + 1) % n),
                    1 => (at.unwrap_or(0) + n - 1) % n,
                    _ => (*n).min(2) - 1,
                };
                Outcome::Chain(Box::new(Self::new(Op::Set(*layer, next, None))))
            }
            Op::Set(layer, _, Some(row)) => {
                let list = either(*layer, LAYER_SCROLL, SCROLL);
                Outcome::Chain(Box::new(Self::reveal(list, *row)))
            }
            Op::Lyric(_, Some(row)) => Outcome::Chain(Box::new(Self::reveal(SCROLL, *row))),
            _ => Outcome::None,
        })
    }
    pub(super) fn reveal(list: &'static str, row: Rectangle) -> Self {
        Self::new(Op::Reveal(list, row, None))
    }
    pub(super) fn lyric(n: usize) -> Task<Message> {
        let id = format!("{}#{n}", crate::pages::LYRIC_ROW).into();
        operate(Self::new(Op::Lyric(id, None)))
    }
    pub(super) fn modal() -> Task<Message> {
        operate(Self::new(Op::Pick(true, 2, 0, None)))
    }
}

impl<T> Operation<T> for TreeOp<T> {
    fn traverse(&mut self, f: &mut dyn FnMut(&mut dyn Operation<T>)) {
        if !matches!(&self.0, &Op::Find(want, _, Some(_), lyric) if !want || lyric.is_some()) {
            f(self);
        }
    }
    fn container(&mut self, id: Option<&WidgetId>, mut b: Rectangle) {
        match &mut self.0 {
            Op::Find(_, _, _, hit) if id == Some(&"lyric".into()) => *hit = Some(b),
            Op::Lyric(want, hit) if id == Some(want) && hit.is_none() => {
                (b.y, b.height) = (b.y - EDGE, b.height + EDGE);
                *hit = Some(b);
            }
            _ => {}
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
        let (x, y) = match &mut self.0 {
            Op::Find(_, target, page, _) if id == Some(&SCROLL.into()) => {
                *page = Some((view, content, at.y));
                (Some(0.0), *target)
            }
            Op::Reveal(list, row, moved)
                if id == Some(&(*list).into())
                    && (*list == QUICK_LIST || content.contains(row.center())) =>
            {
                let top = row.y - either(*list == QUICK_LIST, 0.0, content.y);
                let max = (content.height - view.height).max(0.0);
                let y = at.y.min(top).max(top + row.height - view.height);
                let y = y.clamp(0.0, max);
                *moved = (y != at.y).then_some((y, view.height));
                (None, Some(y))
            }
            _ => return,
        };
        y.into_iter()
            .for_each(|y| state.scroll_to(AbsoluteOffset { x, y: Some(y) }));
    }
    fn focusable(&mut self, id: Option<&WidgetId>, b: Rectangle, state: &mut dyn Focusable) {
        let on = |layer: bool| !layer || id == Some(&"layer".into());
        match &mut self.0 {
            Op::Pick(layer, _, count, at) if on(*layer) => {
                *at = state.is_focused().then_some(*count).or(*at);
                *count += 1;
            }
            Op::Set(layer, left, row) => {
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
    fn finish(&self) -> Outcome<T> {
        (self.1)(&self.0)
    }
}
