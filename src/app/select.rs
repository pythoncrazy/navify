use iced::advanced::widget::Operation;
use iced::advanced::widget::operation::Outcome;

use super::*;

const EDGE: f32 = 120.0;
const LOAD_AHEAD: usize = 20;

impl App {
    pub(super) fn selected(&self, key: &str) -> bool {
        matches!(&self.selection, Some((selected, _)) if selected == key)
    }

    pub(super) fn deselect(&mut self) {
        self.selection = None;
        self.picked.clear();
    }

    pub(crate) fn pick(&mut self, key: String, mut n: usize, mods: Modifiers) {
        let same = self.selected(&key);
        if same && mods.shift() {
            self.picked = (self.anchor.min(n)..=self.anchor.max(n)).collect();
        } else {
            if !(same && mods.command()) {
                self.picked = [n].into();
            } else if self.picked.remove(&n) {
                let near = self.picked.iter().min_by_key(|i| i.abs_diff(n));
                n = near.copied().unwrap_or(n);
            } else {
                self.picked.insert(n);
            }
            self.anchor = n;
        }
        self.selection = (!self.picked.is_empty()).then_some((key, n));
    }

    pub(super) fn replace_rows(&mut self, key: String, page: AnyData) {
        let artist = key.strip_prefix("top:").map(|id| format!("artist:{id}"));
        let reads = |a: &Self, sel: &String| a.key_of(sel) == key || artist.as_ref() == Some(sel);
        self.keep_picked(reads, |a| {
            a.cache.insert(key.clone(), (Instant::now(), page));
            a.update_playlist_view();
        });
    }

    pub(super) fn keep_picked(
        &mut self,
        reads: impl Fn(&Self, &String) -> bool,
        change: impl FnOnce(&mut Self),
    ) {
        let selection = self.selection.clone().filter(|(sel, _)| reads(self, sel));
        let kept = selection.and_then(|(sel, row)| {
            let (songs, _) = self.songs_of(&sel)?;
            let mut copies: HashMap<&str, usize> = HashMap::new();
            let mut picked = Vec::new();
            for (i, song) in songs.iter().enumerate() {
                let copy = copies.entry(&song.id).or_default();
                if self.picked.contains(&i) {
                    picked.push((i, song.id.clone(), *copy));
                }
                *copy += 1;
            }
            Some((sel, row, picked))
        });
        change(self);
        let Some((sel, row, kept)) = kept else {
            return;
        };
        let Some((rows, _)) = self.songs_of(&sel) else {
            return self.deselect();
        };
        let mut places: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, song) in rows.iter().enumerate() {
            places.entry(&song.id).or_default().push(i);
        }
        let new = |(old, id, copy): &(usize, Id, usize)| {
            let places = places.get(&**id)?;
            Some((*old, *places.get(*copy).or(places.last())?))
        };
        let moved: HashMap<_, _> = kept.iter().filter_map(new).collect();
        if let Some(menu) = &mut self.menu
            && let Some((key, n)) = menu.row.rsplit_once('#')
            && key == sel
        {
            let n = n.parse().ok().and_then(|n| moved.get(&n));
            menu.row = n.map_or_else(String::new, |n| format!("{sel}#{n}"));
        }
        self.picked = moved.values().copied().collect();
        let Some(row) = moved.get(&row).or(self.picked.first()).copied() else {
            return self.deselect();
        };
        self.anchor = moved.get(&self.anchor).copied().unwrap_or(row);
        self.selection = Some((sel, row));
    }

    pub(super) fn shown_rows(&self, key: &str) -> usize {
        let popular = either(self.popular_all, crate::api::POPULAR, 5);
        either(key.starts_with("artist:"), popular, usize::MAX)
    }

    pub(super) fn select_all(&mut self) -> Effect {
        let key = match self.route.strip_prefix("search:") {
            Some(find) if self.search_tab == LYRICS_TAB => format!("words:{find}"),
            _ => self.route.clone(),
        };
        let (songs, _) = self.songs_of(&key)?;
        let rows = songs.iter().take(self.shown_rows(&key)).enumerate();
        let tracks = rows.filter(|(_, s)| !s.is_dir && s.url.is_empty());
        self.picked = tracks.map(|(i, _)| i).collect();
        let first = self.picked.first().copied();
        self.anchor = first.unwrap_or(0);
        self.selection = first.map(|i| (key, i));
        self.set_full(false)
    }

    fn picked_songs(&self, key: &str) -> Vec<(usize, &Song)> {
        let songs = self.songs_of(key).map(|(songs, _)| songs);
        let song = |&i: &usize| Some((i, songs.as_ref()?.get(i)?));
        self.picked.iter().filter_map(song).collect()
    }

    fn remove_picked(&self, key: &str) -> Option<Message> {
        let owns = self.owns_playlist(key);
        let key = key.to_owned();
        let remove = task(move |a| {
            let server_row = |i: usize| a.playlist_rows(&key).map_or(i, |rows| rows[i] as usize);
            let rows = a
                .picked_songs(&key)
                .into_iter()
                .map(|(i, _)| server_row(i))
                .collect();
            a.remove_rows(rows)
        });
        owns.then_some(remove)
    }

    pub(super) fn delete_selected(&mut self) -> Effect {
        let remove = self.remove_picked(&self.route);
        self.handle(remove.filter(|_| self.selected(&self.route))?)
    }

    pub(super) fn open_row_menu(&mut self, key: String, n: usize) -> Effect {
        if !self.selected(&key) || !self.picked.contains(&n) {
            self.pick(key.clone(), n, Modifiers::empty());
        }
        let songs = self.picked_songs(&key).into_iter().map(|(_, s)| s);
        let songs: Vec<Song> = songs.filter(|s| !s.is_dir).cloned().collect();
        if songs.is_empty() {
            return None;
        }
        let remove = self.remove_picked(&key);
        let remove = remove.map(|remove| ("Remove from this playlist", remove));
        self.open_menu(MenuKind::Song(songs, remove));
        self.menu.as_mut()?.row = format!("{key}#{n}");
        None
    }

    pub(super) fn move_selection(&mut self, up: bool, mods: Modifiers) -> Effect {
        if self.menu.is_some() {
            return Some(self.focus_move(up));
        }
        let (key, row) = self.selection.clone().filter(|_| self.modal.is_none())?;
        let (songs, _) = self.songs_of(&key).filter(|(songs, _)| !songs.is_empty())?;
        let len = songs.len().min(self.shown_rows(&key));
        let (playable, row) = (|&i: &usize| !songs.at(i).is_dir, row.min(len - 1));
        let next = match up {
            true => (0..row).rev().find(playable),
            false => (row + 1..len).find(playable),
        };
        let row = next.unwrap_or(row);
        self.pick(key.clone(), row, mods);
        let list = match key.split(':').next() {
            Some("words") => return Some(iced::advanced::widget::operate(Nth(row, None))),
            _ if key != self.route => crate::pages::release_top(self, &key)?,
            Some("folder") => crate::pages::DIR_Y,
            _ => crate::pages::list_y(self),
        };
        let next_page = self.next_offset(&key);
        let next_page = next_page.filter(|&loaded| row + LOAD_AHEAD >= loaded);
        let more = next_page.and_then(|offset| self.request(&key, offset));
        let headers = self.disc_headers(&self.route);
        let headers = headers.map_or(0, |h| h.partition_point(|&(_, first)| first <= row));
        let top = list + (row + headers) as f32 * self.row_h();
        let bottom = top + self.row_h();
        let (offset, height) = (self.at.get(), self.scroll().1);
        let target = match () {
            _ if top < offset + EDGE => (top - EDGE).max(0.0),
            _ if bottom > offset + height => (bottom - height).max(0.0),
            _ => return more,
        };
        self.scrolls.insert(self.route.clone(), (target, height));
        batch![more, self.scroll_to(target)]
    }
}

struct Nth(usize, Option<iced::Rectangle>);

impl Operation<Message> for Nth {
    fn traverse(&mut self, f: &mut dyn FnMut(&mut dyn Operation<Message>)) {
        f(self);
    }

    fn container(&mut self, id: Option<&iced::widget::Id>, bounds: iced::Rectangle) {
        if id == Some(&crate::pages::LYRIC_ROW.into()) {
            self.1 = self.1.or((self.0 == 0).then_some(bounds));
            self.0 = self.0.wrapping_sub(1);
        }
    }

    fn finish(&self) -> Outcome<Message> {
        let Some(row) = self.1 else {
            return Outcome::None;
        };
        let (y, height) = (row.y - EDGE, row.height + EDGE);
        let row = iced::Rectangle { y, height, ..row };
        let (list, moved) = (crate::view::SCROLL, None);
        Outcome::Chain(Box::new(Reveal { list, row, moved }))
    }
}
