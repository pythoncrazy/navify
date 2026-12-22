use super::*;

#[derive(Default)]
pub(super) struct PlaylistView {
    pub(super) route: String,
    find: Option<String>,
    sort: u8,
    pub(super) page: usize,
    rows: Option<Arc<Vec<u32>>>,
}

impl App {
    pub(super) fn playlist_rows(&self, key: &str) -> Option<&Arc<Vec<u32>>> {
        let rows = self.playlist_view.rows.as_ref();
        rows.filter(|_| self.playlist_view.route == key)
    }

    pub(super) fn update_playlist_view(&mut self) {
        let page = self.pages.get(&self.route);
        let page = page.map_or(0, |page| Arc::as_ptr(page).cast::<()>() as usize);
        let view = &self.playlist_view;
        let same_route = view.route == self.route;
        let same_order = view.find == self.search.page && view.sort == self.playlist_sort;
        if same_route && same_order && view.page == page {
            return;
        }
        let (playlist, reorder) = (self.route.starts_with("playlist:"), view.page == page);
        let gone = !same_order && !reorder || playlist && page == 0;
        if same_route && gone && self.selection.is_in(&self.route) {
            self.selection.clear();
        }
        let rows = playlist.then(|| self.sort_playlist()).flatten();
        let view = PlaylistView {
            route: self.route.clone(),
            find: self.search.page.clone(),
            sort: self.playlist_sort,
            page,
            rows: rows.map(Arc::new),
        };
        if playlist
            && same_route
            && reorder
            && let Some((sel, row)) = self
                .selection
                .at
                .clone()
                .filter(|(sel, _)| *sel == self.route)
        {
            let old = self.playlist_rows(&sel);
            let picked = self.selection.rows.iter().filter_map(|&i| {
                let n = match old {
                    Some(rows) => *rows.get(i)?,
                    None => row32(i),
                };
                Some((n, i))
            });
            let moved = match &view.rows {
                Some(rows) => {
                    let picked: HashMap<_, _> = picked.collect();
                    rows.iter()
                        .enumerate()
                        .filter_map(|(i, n)| Some((*picked.get(n)?, i)))
                        .collect()
                }
                None => picked.map(|(n, i)| (i, n as usize)).collect(),
            };
            self.move_picked(sel, row, moved);
        }
        self.playlist_view = view;
    }

    fn sort_playlist<'a>(&'a self) -> Option<Vec<u32>> {
        let query = crate::api::fold(self.search.page.as_deref().unwrap_or(""));
        if query.is_empty() && self.playlist_sort == 0 {
            return None;
        }
        let songs = &self.data::<PlaylistPage>(&self.route)?.1;
        let song = |i: u32| &songs[i as usize];
        let texts = |s: &'a Song| [&*s.title, &s.artist, &s.album];
        let mut rows = range(songs.len());
        if !query.is_empty() {
            let has_query = |text: &str| crate::api::fold(text).contains(&query);
            rows.retain(|&i| texts(song(i)).into_iter().any(has_query));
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
        Some(rows)
    }
}
