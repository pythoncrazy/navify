use super::*;

struct Folded {
    text: Vec<u8>,
    ends: Vec<u32>,
}

impl Folded {
    fn new(songs: &[Song]) -> Self {
        let mut text = Vec::with_capacity(songs.len().saturating_mul(64));
        let mut ends = Vec::with_capacity(songs.len());
        let mut seen: HashMap<(*const u8, usize), (usize, usize)> = HashMap::new();
        let mut buf = String::new();
        for s in songs {
            crate::api::fold_into(&mut buf, &s.title);
            text.extend_from_slice(buf.as_bytes());
            text.push(b'\n');
            for t in [&*s.artist, &*s.album] {
                if !t.is_empty() {
                    if let Some(&(start, end)) = seen.get(&(t.as_ptr(), t.len())) {
                        text.extend_from_within(start..end);
                    } else {
                        crate::api::fold_into(&mut buf, t);
                        let start = text.len();
                        text.extend_from_slice(buf.as_bytes());
                        seen.insert((t.as_ptr(), t.len()), (start, text.len()));
                    }
                }
                text.push(b'\n');
            }
            ends.push(row32(text.len()));
        }
        Self { text, ends }
    }

    fn find(&self, query: &str) -> Vec<u32> {
        let finder = memchr::memmem::Finder::new(query);
        let (mut rows, mut at, mut next) = (Vec::new(), 0usize, 0usize);
        while let Some(pos) = finder.find(&self.text[at..]) {
            let found = at + pos;
            let row = if (self.ends[next] as usize) > found {
                next
            } else {
                next + self.ends[next..].partition_point(|&e| e as usize <= found)
            };
            rows.push(row32(row));
            next = row + 1;
            at = self.ends[row] as usize;
        }
        rows
    }
}

pub(super) struct PlaylistView {
    pub(super) route: String,
    find: Option<String>,
    query: String,
    sort: u8,
    page: Weak<dyn Any + Send + Sync>,
    rows: Option<Arc<Vec<u32>>>,
    folded: Option<Folded>,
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
        let (old_query, old_sort, old_rows, mut folded) = match prev {
            Some(v) => (v.query, v.sort, v.rows, v.folded),
            None => (String::new(), 0, None, None),
        };
        let songs = page.downcast_ref::<PlaylistPage>().map(|p| &p.1);
        let rows = songs.and_then(|songs| {
            (!query.is_empty() || self.playlist_sort != 0).then_some(())?;
            let (key, down) = (crate::pages::SORT_KEY, crate::pages::SORT_DOWN);
            let same_key = same_page && (old_sort & key) == (self.playlist_sort & key);
            let flipped = (old_sort & down) != (self.playlist_sort & down);
            if same_key && query == old_query {
                let mut rows = old_rows
                    .as_deref()
                    .map_or_else(|| range(songs.len()), Vec::clone);
                if flipped {
                    rows.reverse();
                }
                return Some(Arc::new(rows));
            }
            let mut rows = if !query.is_empty() {
                let index = folded.get_or_insert_with(|| Folded::new(songs));
                if same_key
                    && query.contains(&old_query)
                    && let Some(prev) = old_rows.as_deref()
                {
                    let finder = memchr::memmem::Finder::new(query.as_str());
                    let hit = |&i: &u32| {
                        let i = i as usize;
                        let start = i.checked_sub(1).map_or(0, |p| index.ends[p] as usize);
                        finder
                            .find(&index.text[start..index.ends[i] as usize])
                            .is_some()
                    };
                    let mut rows: Vec<u32> = prev.iter().copied().filter(hit).collect();
                    if flipped {
                        rows.reverse();
                    }
                    return Some(Arc::new(rows));
                }
                index.find(&query)
            } else {
                range(songs.len())
            };
            let song = |i: u32| &songs[i as usize];
            match usize::from(self.playlist_sort & key) {
                1 => rows = catalog::by_text(songs, rows, |s| (&s.title, false)),
                2 => rows = catalog::by_text(songs, rows, |s| (&s.artist, true)),
                3 => rows = catalog::by_text(songs, rows, |s| (&s.album, true)),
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
            let (next, moved) = match self.playlist_rows(&sel) {
                Some(new) => {
                    let mut mark = vec![0u64; len.div_ceil(64)];
                    for &i in self.selection.rows.iter() {
                        if let Some(n) = at(i).filter(|&n| (n as usize) < len) {
                            mark[n as usize / 64] |= 1 << (n & 63);
                        }
                    }
                    let mut next = Vec::with_capacity(self.selection.rows.len().min(new.len()));
                    let mut moved = [None; 3];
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
                    (next, moved)
                }
                None => {
                    let next = self
                        .selection
                        .rows
                        .iter()
                        .filter_map(|&i| Some(at(i)? as usize))
                        .collect();
                    (next, want.map(|n| n.map(|n| n as usize)))
                }
            };
            self.move_picked(sel, select::RowSet::from_vec(next), moved);
        }
    }
}
