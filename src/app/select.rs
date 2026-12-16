use super::*;

const EDGE: f32 = 100.0;
const LOAD_AHEAD: usize = 20;

impl App {
    pub(super) fn selected(&self, key: &str) -> bool {
        self.sel
            .as_ref()
            .is_some_and(|(selected, _)| selected == key)
    }

    pub(super) fn deselect(&mut self) {
        self.sel = None;
        self.picked.clear();
    }

    pub(crate) fn pick(&mut self, key: String, n: usize) {
        let mods = Modifiers::from_bits_truncate(MODS.load(Relaxed));
        let same = self.selected(&key);
        if same && mods.shift() {
            self.picked = (self.anchor.min(n)..=self.anchor.max(n)).collect();
        } else {
            self.anchor = n;
            if !(same && mods.command()) {
                self.picked = [n].into();
            } else if !self.picked.remove(&n) {
                self.picked.insert(n);
            }
        }
        self.sel = Some((key, n));
    }

    pub(super) fn select_all(&mut self) {
        let Some((songs, _)) = self.songs_of(&self.route) else {
            return;
        };
        let rows = songs.iter().enumerate().filter(|(_, s)| !s.is_dir);
        self.picked = rows.map(|(i, _)| i).collect();
        let first = self.picked.first().copied();
        self.anchor = first.unwrap_or(0);
        self.sel = first.map(|i| (self.route.clone(), i));
    }

    fn picked_songs(&self, key: &str) -> Vec<(usize, &Song)> {
        let songs = self.songs_of(key).map(|(songs, _)| songs);
        let song = |&i: &usize| Some((i, songs.as_ref()?.get(i)?));
        self.picked.iter().filter_map(song).collect()
    }

    pub(super) fn delete_selected(&mut self) -> Task<Message> {
        if !self.selected(&self.route) || !self.mine_pl(&self.route) {
            return Task::none();
        }
        let rows = self.picked_songs(&self.route).into_iter();
        let rows = rows.map(|(i, s)| (self.server_row(&self.route, i), s.id.clone()));
        let rows = rows.collect();
        self.update(Message::PlRemove(rows))
    }

    pub(super) fn open_row_menu(&mut self, key: String, n: usize) -> Task<Message> {
        if !self.selected(&key) || !self.picked.contains(&n) {
            (self.sel, self.picked, self.anchor) = (Some((key.clone(), n)), [n].into(), n);
        }
        let mut rows = self.picked_songs(&key);
        rows.retain(|(_, s)| !s.is_dir);
        if rows.is_empty() {
            return Task::none();
        }
        let remove = self.mine_pl(&key).then(|| {
            let rows = rows
                .iter()
                .map(|(i, s)| (self.server_row(&key, *i), s.id.clone()));
            (
                "Remove from this playlist",
                Message::PlRemove(rows.collect()),
            )
        });
        let songs = rows.into_iter().map(|(_, s)| s.clone()).collect();
        let task = self.update(Message::Menu(Box::new(MenuKind::Song(songs, remove))));
        if let Some(menu) = &mut self.menu {
            menu.row = format!("{key}#{n}");
        }
        task
    }

    pub(super) fn move_selection(&mut self, up: bool) -> Task<Message> {
        if self.menu.is_some() {
            return self.focus_move(up);
        }
        let Some((key, row)) = self.sel.clone().filter(|_| self.modal.is_none()) else {
            return Task::none();
        };
        let Some((songs, _)) = self.songs_of(&key).filter(|(songs, _)| !songs.is_empty()) else {
            return Task::none();
        };
        let kind = key.split(':').next().unwrap_or_default();
        let len = match (kind, self.popular_all) {
            ("artist", true) => songs.len().min(10),
            ("artist", false) => songs.len().min(5),
            _ => songs.len(),
        };
        let (playable, row) = (|&i: &usize| !songs.at(i).is_dir, row.min(len - 1));
        let next = match up {
            true => (0..row).rev().find(playable),
            false => (row + 1..len).find(playable),
        };
        let row = next.unwrap_or(row);
        self.pick(key.clone(), row);
        if key != self.route {
            return Task::none();
        }
        let next_page = self.next_offset(&key);
        let next_page = next_page.filter(|&loaded| row + LOAD_AHEAD >= loaded);
        let more = next_page.map(|offset| self.request(&key, offset));
        let headers = self.disc_headers(&key);
        let headers = headers.map_or(0, |h| h.1.partition_point(|&(_, first)| first <= row));
        let list = match kind {
            "folder" => crate::pages::DIR_Y,
            _ => crate::pages::list_y(self),
        };
        let top = list + (row + headers) as f32 * self.row_h();
        let bottom = top + self.row_h();
        let (offset, height) = (self.at.get(), self.scroll().1);
        let target = match () {
            _ if top < offset + EDGE => top - EDGE,
            _ if bottom > offset + height => bottom - height,
            _ => return Task::batch(more),
        };
        let target = target.max(0.0);
        self.scrolls.insert(key, (target, height));
        Task::batch(more.into_iter().chain([self.scroll_to(target)]))
    }
}
