use super::*;
const LOAD_AHEAD: usize = 20;

#[derive(Default)]
pub struct Selection {
    pub at: Option<(String, usize)>,
    pub rows: BTreeSet<usize>,
    anchor: usize,
}

impl Selection {
    pub(crate) fn is_in(&self, key: &str) -> bool {
        matches!(&self.at, Some((selected, _)) if selected == key)
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn pick(&mut self, key: String, mut n: usize, mods: Modifiers) {
        let same = self.is_in(&key);
        if same && mods.shift() {
            self.rows = (self.anchor.min(n)..=self.anchor.max(n)).collect();
        } else {
            if !(same && mods.command()) {
                self.rows = [n].into();
            } else if self.rows.remove(&n) {
                let r = &self.rows;
                let near = [r.range(..n).next_back(), r.range(n..).next()];
                let near = near.into_iter().flatten().min_by_key(|i| i.abs_diff(n));
                n = near.copied().unwrap_or(n);
            } else {
                self.rows.insert(n);
            }
            self.anchor = n;
        }
        self.at = (!self.rows.is_empty()).then_some((key, n));
    }
}

impl App {
    pub(super) fn replace_rows(&mut self, key: String, page: AnyData) {
        let artist = key.strip_prefix("top:").map(|id| format!("artist:{id}"));
        let reads = |a: &Self, sel: &str| a.page_key(sel) == key || artist.as_deref() == Some(sel);
        self.keep_picked(reads, |a| a.pages.put(key.clone(), page));
    }

    pub(super) fn keep_picked<T>(
        &mut self,
        reads: impl FnOnce(&Self, &str) -> bool,
        change: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let kept = self.selection.at.as_ref().and_then(|(sel, row)| {
            let (songs, ..) = reads(self, sel).then(|| self.songs_of(sel))??;
            let rows = &self.selection.rows;
            let id = |&i: &usize| Some((songs.get(i)?.id.clone(), (0usize, Vec::new())));
            let mut ids: hashbrown::HashMap<_, _> = rows.iter().filter_map(id).collect();
            let mut kept = Vec::with_capacity(rows.len());
            let mut selected = rows.iter().copied().peekable();
            let end = rows.last()?.saturating_add(1);
            for (i, s) in songs.iter().take(end).enumerate() {
                if let Some((count, _)) = ids.get_mut(&s.id) {
                    if selected.next_if_eq(&i).is_some() {
                        kept.push((i, s.id.clone(), *count));
                    }
                    *count += 1;
                }
            }
            Some((sel.clone(), *row, kept, ids))
        });
        let result = change(self);
        self.update_playlist_view();
        if let Some((sel, row, kept, mut ids)) = kept {
            let Some((songs, ..)) = self.songs_of(&sel) else {
                self.selection.clear();
                return result;
            };
            let mut left: usize = ids.values().map(|v| v.0).sum();
            for (i, s) in songs.iter().enumerate() {
                if let Some((count, places)) = ids.get_mut(&s.id)
                    && places.len() < *count
                {
                    places.push(i);
                    left -= 1;
                    if left == 0 {
                        break;
                    }
                }
            }
            let moved = kept.into_iter().filter_map(|(old, id, copy)| {
                let places = &ids[&id].1;
                Some((old, *places.get(copy).or_else(|| places.last())?))
            });
            self.move_picked(sel, row, moved.collect());
        }
        result
    }

    pub(super) fn move_picked(&mut self, sel: String, row: usize, moved: HashMap<usize, usize>) {
        if let Some(menu) = &mut self.menu
            && let Some((key, n)) = menu.row.rsplit_once('#')
            && key == sel
        {
            let n = n.parse().ok().and_then(|n| moved.get(&n));
            menu.row = n.map_or_else(String::new, |n| format!("{sel}#{n}"));
        }
        self.selection.rows = moved.values().copied().collect();
        let Some(row) = moved.get(&row).or(self.selection.rows.first()).copied() else {
            return self.selection.clear();
        };
        self.selection.anchor = moved.get(&self.selection.anchor).copied().unwrap_or(row);
        self.selection.at = Some((sel, row));
    }

    pub(super) fn shown_rows(&self, key: &str) -> usize {
        let popular = either(self.artist.popular_all, crate::api::POPULAR, 5);
        either(key.starts_with("artist:"), popular, usize::MAX)
    }

    pub(super) fn select_all(&mut self) -> Effect {
        let key = match self.route.strip_prefix("search:") {
            Some(find) if self.search.tab == LYRICS_TAB => format!("words:{find}"),
            _ => self.route.clone(),
        };
        let (songs, ..) = self.songs_of(&key)?;
        let rows = songs.iter().take(self.shown_rows(&key)).enumerate();
        let tracks = rows.filter(|(_, s)| !s.is_dir && s.url.is_empty());
        self.selection.rows = tracks.map(|(i, _)| i).collect();
        let first = self.selection.rows.first().copied();
        (self.selection.anchor, self.selection.at) = (first.unwrap_or(0), first.map(|i| (key, i)));
        self.set_full(false)
    }

    fn picked_songs(&self, key: &str) -> impl Iterator<Item = (usize, &Song)> {
        let songs = self.songs_of(key).map(|(songs, ..)| songs);
        let selected = self.selection.rows.iter();
        selected.filter_map(move |&i| Some((i, songs.as_ref()?.get(i)?)))
    }

    fn remove_picked(&self, key: &str) -> Option<Message> {
        let key = self.owns_playlist(key).then(|| key.to_owned())?;
        Some(task(move |a| {
            let server_row = |i: usize| a.playlist_rows(&key).map_or(i, |rows| rows[i] as usize);
            let rows = a.picked_songs(&key).map(|(i, _)| server_row(i)).collect();
            a.remove_rows(rows)
        }))
    }

    pub(super) fn delete_selected(&mut self) -> Effect {
        let remove = self.remove_picked(&self.route);
        self.handle(remove.filter(|_| self.selection.is_in(&self.route))?)
    }

    pub(crate) fn pick_row(&mut self, key: String, n: usize, mods: Modifiers) {
        self.selection.pick(key.clone(), n, mods);
        if key.starts_with("folder:")
            && let Some((_, songs)) = self
                .pages
                .get(&key)
                .and_then(|p| p.downcast_ref::<(String, Vec<Song>)>())
        {
            self.selection
                .rows
                .retain(|&i| songs.get(i).is_some_and(|s| !s.is_dir));
            if self.selection.rows.is_empty() {
                self.selection.clear();
            }
        }
    }

    pub(super) fn open_row_menu(&mut self, key: String, n: usize) -> Effect {
        if !self.selection.is_in(&key) || !self.selection.rows.contains(&n) {
            self.pick_row(key.clone(), n, Modifiers::empty());
        }
        let songs = self.picked_songs(&key).map(|(_, s)| s);
        let songs: Vec<Song> = songs.filter(|s| !s.is_dir).cloned().collect();
        (!songs.is_empty()).then_some(())?;
        let remove = self.remove_picked(&key);
        let remove = remove.map(|m| ("Remove from this playlist", m));
        self.open_menu(MenuKind::Song(songs, remove));
        self.menu.as_mut()?.row = format!("{key}#{n}");
        None
    }

    pub(super) fn move_selection(&mut self, up: bool, mods: Modifiers) -> Effect {
        if self.menu.is_some() {
            return Some(self.focus_move(up));
        }
        let (key, row) = self.selection.at.clone().filter(|_| self.modal.is_none())?;
        let (songs, ..) = self.songs_of(&key)?;
        let len = songs.len().min(self.shown_rows(&key));
        let row = row.min(len.checked_sub(1)?);
        let playable = |&i: &usize| !songs.at(i).is_dir;
        let next = match up {
            true => (0..row).rev().find(playable),
            false => (row + 1..len).find(playable),
        };
        let row = next.unwrap_or(row);
        self.pick_row(key.clone(), row, mods);
        let list = match key.split(':').next() {
            Some("words") => return Some(Focus::lyric(row)),
            _ if key != self.route => crate::pages::release_top(self, &key)?,
            Some("folder") => crate::pages::DIR_Y,
            _ => crate::pages::list_y(self),
        };
        let next_page = self.next_offset(&key).filter(|&n| row + LOAD_AHEAD >= n);
        let more = next_page.and_then(|offset| self.request(&key, offset));
        let headers = self.disc_headers(&self.route);
        let headers = headers.map_or(0, |h| h.partition_point(|&(_, first)| first <= row));
        let h = self.row_h();
        let top = list + (row + headers) as f32 * h;
        let (offset, height) = (self.at.get(), self.scroll().1);
        let target = match () {
            _ if top < offset + EDGE => (top - EDGE).max(0.0),
            _ if top + h > offset + height => (top + h - height).max(0.0),
            _ => return more,
        };
        self.scrolls.insert(self.route.clone(), (target, height));
        batch![more, self.scroll_to(target)]
    }
}
