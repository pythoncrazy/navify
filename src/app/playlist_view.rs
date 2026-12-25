use super::*;

pub(super) struct PlaylistView {
    pub(super) route: String,
    find: Option<String>,
    sort: u8,
    page: Weak<dyn Any + Send + Sync>,
    rows: Option<Arc<Vec<u32>>>,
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
        let rows = (|| {
            let query = crate::api::fold(self.search.page.as_deref().unwrap_or(""));
            (!query.is_empty() || self.playlist_sort != 0).then_some(())?;
            let songs = &page.downcast_ref::<PlaylistPage>()?.1;
            let song = |i: u32| &songs[i as usize];
            fn texts(s: &Song) -> [&str; 3] {
                [&s.title, &s.artist, &s.album]
            }
            let mut rows = range(songs.len());
            if !query.is_empty() {
                let finder = memchr::memmem::Finder::new(query.as_str());
                let mut buf = String::new();
                rows.retain(|&i| {
                    texts(song(i)).into_iter().any(|t| {
                        crate::api::fold_into(&mut buf, t);
                        finder.find(buf.as_bytes()).is_some()
                    })
                });
            }
            match usize::from(self.playlist_sort & crate::pages::SORT_KEY) {
                n @ 1..=3 => rows = catalog::by_text(songs, rows, |s| (texts(s)[n - 1], n > 1)),
                4 => rows.sort_by_key(|&i| &song(i).created),
                5 => rows.sort_by_key(|&i| song(i).year),
                6 => rows.sort_by_key(|&i| (song(i).duration * 1000.0) as u32),
                _ => {}
            }
            if self.playlist_sort & crate::pages::SORT_DOWN != 0 {
                rows.reverse();
            }
            Some(Arc::new(rows))
        })();
        let new = PlaylistView {
            route: self.route.clone(),
            find: self.search.page.clone(),
            sort: self.playlist_sort,
            page: weak,
            rows,
        };
        let old = self.playlist_view.replace(new).and_then(|v| v.rows);
        if same == Some((true, false, true))
            && let Some((sel, row)) = &self.selection.at
            && *sel == self.route
        {
            let old = old.as_deref();
            let at = |i| old.map_or_else(|| Some(row32(i)), |r| r.get(i).copied());
            let rows = self.selection.rows.iter();
            let picked: HashMap<_, _> = rows.filter_map(|&i| Some((at(i)?, i))).collect();
            let moved = match self.playlist_rows(sel) {
                Some(r) => {
                    let m = r.iter().enumerate();
                    m.filter_map(|(i, n)| Some((*picked.get(n)?, i))).collect()
                }
                None => picked.into_iter().map(|(n, i)| (i, n as usize)).collect(),
            };
            self.move_picked(sel.clone(), *row, moved);
        }
    }
}
