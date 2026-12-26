use super::*;
use crate::api::search::Index;

pub(super) struct PlaylistView {
    pub(super) route: String,
    find: Option<String>,
    query: String,
    sort: u8,
    page: Weak<dyn Any + Send + Sync>,
    rows: Option<Arc<Vec<u32>>>,
    folded: Option<Index>,
}

impl App {
    pub(super) fn playlist_rows(&self, key: &str) -> Option<&Arc<Vec<u32>>> {
        let view = self.playlist_view.as_ref().filter(|v| v.route == key)?;
        view.rows.as_ref()
    }

    pub(super) fn update_playlist_view(&mut self) {
        let playlist = self.route.starts_with("playlist:");
        let Some(page) = playlist.then(|| self.pages.get(&self.route)).flatten() else {
            let old = self.playlist_view.take();
            if old.is_some_and(|v| v.route == self.route) && self.selection.is_in(&self.route) {
                self.selection.clear();
            }
            return;
        };
        let weak = Arc::downgrade(page);
        let same = self.playlist_view.as_ref().map(|v| {
            let order = v.find == self.search.page && v.sort == self.playlist_sort;
            (v.route == self.route, order, v.page.ptr_eq(&weak))
        });
        if same == Some((true, true, true)) {
            return;
        }
        if same == Some((true, false, false)) && self.selection.is_in(&self.route) {
            self.selection.clear();
        }
        let same_page = same == Some((true, false, true));
        let query = crate::api::fold(self.search.page.as_deref().unwrap_or(""));
        if same_page
            && let Some(v) = self.playlist_view.as_mut()
            && v.query == query
            && v.sort == self.playlist_sort
        {
            v.find = self.search.page.clone();
            v.folded = v.folded.take().filter(|_| self.search.page.is_some());
            return;
        }
        let prev = self.playlist_view.take().filter(|_| same_page);
        let (old_query, old_sort, old_rows, mut folded) =
            prev.map_or_else(Default::default, |v| (v.query, v.sort, v.rows, v.folded));
        let songs = page.downcast_ref::<PlaylistPage>().map(|p| &p.1);
        let rows = songs.and_then(|songs| {
            (!query.is_empty() || self.playlist_sort != 0).then_some(())?;
            let (key, down) = (crate::pages::SORT_KEY, crate::pages::SORT_DOWN);
            let same_key = same_page && (old_sort & key) == (self.playlist_sort & key);
            let flipped = (old_sort & down) != (self.playlist_sort & down);
            let narrow = !query.is_empty() && query.contains(&old_query);
            let build =
                || Index::separated(songs.iter().map(|s| [&*s.title, &*s.artist, &*s.album]));
            if same_key && (query == old_query || narrow && old_rows.is_some()) {
                let mut rows = if query == old_query {
                    old_rows
                        .as_deref()
                        .map_or_else(|| range(songs.len()), Vec::clone)
                } else {
                    let index = folded.get_or_insert_with(build);
                    let finder = memchr::memmem::Finder::new(query.as_str());
                    let prev = old_rows.as_deref().expect("checked");
                    prev.iter()
                        .copied()
                        .filter(|&i| index.row_has(i, &finder))
                        .collect()
                };
                if flipped {
                    rows.reverse();
                }
                return Some(Arc::new(rows));
            }
            let mut rows = match query.is_empty() {
                true => range(songs.len()),
                false => folded.get_or_insert_with(build).find_rows(&query),
            };
            let song = |i: u32| &songs[i as usize];
            match usize::from(self.playlist_sort & key) {
                1 => rows = catalog::by_text_at(rows, |i| (&songs[i].title, false)),
                2 => rows = catalog::by_text_at(rows, |i| (&songs[i].artist, true)),
                3 => rows = catalog::by_text_at(rows, |i| (&songs[i].album, true)),
                4 => rows.sort_by_cached_key(|&i| &*song(i).created),
                5 => rows.sort_by_cached_key(|&i| song(i).year),
                6 => rows.sort_by_cached_key(|&i| (song(i).duration * 1000.0) as u32),
                _ => {}
            }
            if self.playlist_sort & down != 0 {
                rows.reverse();
            }
            Some(Arc::new(rows))
        });
        let len = songs.map_or(0, Vec::len);
        self.playlist_view = Some(PlaylistView {
            route: self.route.clone(),
            find: self.search.page.clone(),
            query,
            sort: self.playlist_sort,
            page: weak,
            rows,
            folded: folded.filter(|_| self.search.page.is_some()),
        });
        if same_page
            && let Some((sel, row)) = self.selection.at.clone()
            && sel == self.route
        {
            let old = old_rows.as_deref();
            let at = |i| old.map_or_else(|| Some(row32(i)), |r| r.get(i).copied());
            let want = [Some(row), Some(self.selection.anchor), self.menu_row(&sel)]
                .map(|i| i.filter(|i| self.selection.rows.contains(i)).and_then(at));
            let mut moved = [None; 3];
            let next = match self.playlist_rows(&sel) {
                Some(new) => {
                    let mut mark = vec![0u64; len.div_ceil(64)];
                    for &i in self.selection.rows.iter() {
                        if let Some(n) = at(i).filter(|&n| (n as usize) < len) {
                            mark[n as usize / 64] |= 1 << (n & 63);
                        }
                    }
                    let mut next = Vec::with_capacity(self.selection.rows.len().min(new.len()));
                    for (i, &n) in new.iter().enumerate() {
                        if (mark[n as usize / 64] >> (n & 63)) & 1 != 0 {
                            next.push(i);
                            for (w, m) in want.iter().zip(&mut moved) {
                                if *w == Some(n) {
                                    *m = Some(i);
                                }
                            }
                        }
                    }
                    next
                }
                None => {
                    moved = want.map(|n| n.map(|n| n as usize));
                    self.selection
                        .rows
                        .iter()
                        .filter_map(|&i| Some(at(i)? as usize))
                        .collect()
                }
            };
            self.move_picked(sel, select::RowSet::from_vec(next), moved);
        }
    }
}
