use super::*;
const LOAD_AHEAD: usize = 20;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowSet(Vec<usize>);

impl std::ops::Deref for RowSet {
    type Target = [usize];
    fn deref(&self) -> &[usize] {
        &self.0
    }
}

impl RowSet {
    pub(super) fn from_vec(mut rows: Vec<usize>) -> Self {
        if !rows.is_sorted_by(|a, b| a < b) {
            rows.sort_unstable();
            rows.dedup();
        }
        Self(rows)
    }

    pub fn contains(&self, row: &usize) -> bool {
        self.0.binary_search(row).is_ok()
    }

    #[cfg(test)]
    pub fn insert(&mut self, row: usize) -> bool {
        match self.0.binary_search(&row) {
            Ok(_) => false,
            Err(pos) => {
                self.0.insert(pos, row);
                true
            }
        }
    }
}

#[cfg(test)]
impl<const N: usize> From<[usize; N]> for RowSet {
    fn from(rows: [usize; N]) -> Self {
        Self::from_vec(rows.into())
    }
}

#[derive(Default)]
pub struct Selection {
    pub at: Option<(String, usize)>,
    pub rows: RowSet,
    pub(super) anchor: usize,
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
            self.rows = RowSet((self.anchor.min(n)..=self.anchor.max(n)).collect());
        } else {
            if !(same && mods.command()) {
                self.rows = RowSet(vec![n]);
            } else {
                match self.rows.0.binary_search(&n) {
                    Ok(pos) => {
                        self.rows.0.remove(pos);
                        let prev = pos.checked_sub(1).map(|i| self.rows.0[i]);
                        let next = self.rows.0.get(pos).copied();
                        let near = [prev, next].into_iter().flatten();
                        n = near.min_by_key(|i| i.abs_diff(n)).unwrap_or(n);
                    }
                    Err(pos) => self.rows.0.insert(pos, n),
                }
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
            let want = [Some(row), Some(self.selection.anchor), self.menu_row(&sel)];
            let (mut next, mut moved) = (Vec::with_capacity(kept.len()), [None; 3]);
            for (old, id, copy) in kept {
                let places = &ids[&id].1;
                let Some(&to) = places.get(copy).or_else(|| places.last()) else {
                    continue;
                };
                next.push(to);
                for (w, m) in want.iter().zip(&mut moved) {
                    if *w == Some(old) {
                        *m = Some(to);
                    }
                }
            }
            self.move_picked(sel, RowSet::from_vec(next), moved);
        }
        result
    }

    pub(super) fn menu_row(&self, sel: &str) -> Option<usize> {
        let (key, n) = self.menu.as_ref()?.row.rsplit_once('#')?;
        (key == sel).then(|| n.parse().ok()).flatten()
    }

    pub(super) fn move_picked(&mut self, sel: String, rows: RowSet, moved: [Option<usize>; 3]) {
        if let Some(m) = &mut self.menu
            && m.row.rsplit_once('#').is_some_and(|(key, _)| key == sel)
        {
            m.row = moved[2].map_or_else(String::new, |n| format!("{sel}#{n}"));
        }
        self.selection.rows = rows;
        let Some(row) = moved[0].or_else(|| self.selection.rows.first().copied()) else {
            return self.selection.clear();
        };
        self.selection.anchor = moved[1].unwrap_or(row);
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
        let count = songs.len().min(self.shown_rows(&key));
        let mut picked = Vec::with_capacity(count);
        let tracks = songs.iter().take(count).enumerate();
        picked.extend(tracks.filter_map(|(i, s)| (!s.is_dir && s.url.is_empty()).then_some(i)));
        self.selection.rows = RowSet(picked);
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
            && let Some(p) = self.pages.get(&key)
            && let Some((_, songs)) = p.downcast_ref::<(String, Vec<Song>)>()
        {
            let rows = &mut self.selection.rows.0;
            rows.retain(|&i| songs.get(i).is_some_and(|s| !s.is_dir));
            if rows.is_empty() {
                self.selection.clear();
            }
        }
    }

    pub(crate) fn open_row_menu(&mut self, (key, n): (String, usize)) -> Effect {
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
        let next = up.then(|| (0..row).rev().find(playable));
        let next = next.unwrap_or_else(|| (row + 1..len).find(playable));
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
        let (h, offset, height) = (self.row_h(), self.at.get(), self.scroll().1);
        let top = list + (row + headers) as f32 * h;
        let target = match () {
            _ if top < offset + EDGE => (top - EDGE).max(0.0),
            _ if top + h > offset + height => (top + h - height).max(0.0),
            _ => return more,
        };
        self.save_scroll(self.route.clone(), (target, height));
        batch![more, self.scroll_to(target)]
    }
}
