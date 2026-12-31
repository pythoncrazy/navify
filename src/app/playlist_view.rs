use super::*;
use crate::api::search::Index;

pub(super) struct PlaylistView {
    pub(super) route: String,
    typed: Option<String>,
    query: String,
    sort: u8,
    version: u64,
    page: AnyWeak,
    rows: Option<Arc<Vec<u32>>>,
    folded: Option<Index>,
}

impl App {
    pub(super) fn playlist_rows(&self, key: &str) -> Option<&Arc<Vec<u32>>> {
        self.playlist_view
            .as_ref()
            .filter(|v| v.route == key)?
            .rows
            .as_ref()
    }

    pub(crate) fn playlist_sort(&self) -> u8 {
        let saved = self.cfg.settings.sorts.get(&self.route).copied();
        let known = |sort: &u8| sort & crate::pages::SORT_KEY <= 8;
        saved.filter(known).unwrap_or(0)
    }

    pub(super) fn update_playlist_view(&mut self) {
        let liked = self.route == "liked";
        let active = liked || self.route.starts_with("playlist:");
        let key = either(liked, "lib", self.route.as_str());
        let Some(page) = active.then(|| self.pages.get(key)).flatten() else {
            let old = self.playlist_view.take();
            if old.is_some_and(|v| v.route == self.route) && self.selection.is_in(&self.route) {
                self.selection.clear();
            }
            return;
        };
        let sort = self.playlist_sort();
        let (weak, sort_key) = (Arc::downgrade(page), crate::pages::SORT_KEY);
        let index = self.catalog.as_ref();
        let index = index.map_or(0, |c| Arc::as_ptr(&c.data).addr() as u64);
        let ver = match sort & sort_key {
            7 => {
                let plays = self.edits.plays.values().map(|&n| u64::from(n));
                plays.fold(index, u64::wrapping_add)
            }
            8 => {
                let sum: u64 = self.edits.ratings.values().map(|&r| u64::from(r) + 1).sum();
                index.wrapping_add(sum ^ (self.edits.rating_seq << 16))
            }
            _ => 0,
        };
        let same = self.playlist_view.as_ref().map(|v| {
            let order = v.typed == self.search.page && v.sort == sort && v.version == ver;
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
            && v.sort == sort
            && v.version == ver
        {
            v.typed = self.search.page.clone();
            v.folded = v.folded.take().filter(|_| self.search.page.is_some());
            return;
        }
        let old = self.playlist_view.as_mut().filter(|_| same_page);
        let old = old.map(|v| {
            (
                (take(&mut v.query), v.sort, v.version),
                v.rows.clone(),
                v.folded.take(),
            )
        });
        let ((old_q, old_sort, old_ver), old_rows, mut folded) = old.unwrap_or_default();
        let rows = song_list(page).and_then(|(songs, _)| {
            (!query.is_empty() || sort != 0).then_some(())?;
            let (key, down) = (sort_key, crate::pages::SORT_DOWN);
            let same_key = same_page && old_ver == ver && (old_sort & key) == (sort & key);
            let narrow = !query.is_empty() && query.contains(&old_q);
            let build =
                || Index::separated(songs.iter().map(|s| [&*s.title, &*s.artist, &*s.album]));
            if same_key && (query == old_q || narrow && old_rows.is_some()) {
                let mut rows = if query == old_q {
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
                if (old_sort & down) != (sort & down) {
                    rows.reverse();
                }
                return Some(Arc::new(rows));
            }
            let mut rows = match query.is_empty() {
                true => range(songs.len()),
                false => folded.get_or_insert_with(build).find_rows(&query),
            };
            let song = |i: u32| &songs[i as usize];
            match sort & key {
                1 => rows = catalog::by_text_at(rows, |i| (&songs[i].title, false)),
                2 => rows = catalog::by_text_at(rows, |i| (&songs[i].artist, true)),
                3 => rows = catalog::by_text_at(rows, |i| (&songs[i].album, true)),
                4 => rows.sort_by_cached_key(|&i| {
                    either(liked, &*song(i).starred_at, &*song(i).created)
                }),
                5 => rows.sort_by_cached_key(|&i| song(i).year),
                6 => rows.sort_by_cached_key(|&i| (song(i).duration * 1000.0) as u32),
                7 => rows.sort_by_cached_key(|&i| self.plays_of(song(i))),
                8 => rows.sort_by_cached_key(|&i| self.rating_of(song(i))),
                _ => {}
            }
            if sort & down != 0 {
                rows.reverse();
            }
            Some(Arc::new(rows))
        });
        let folded = folded.filter(|_| self.search.page.is_some());
        let view = PlaylistView {
            route: self.route.clone(),
            typed: self.search.page.clone(),
            query,
            sort,
            version: ver,
            page: weak,
            rows,
            folded,
        };
        let same_sel = |a: &Self, sel: &str| same_page && sel == a.route;
        self.keep_picked(same_sel, |a| a.playlist_view = Some(view));
    }
}
