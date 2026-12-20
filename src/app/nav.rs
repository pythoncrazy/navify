use super::*;

const HOVER_DELAY: f32 = 0.15;
const SEARCH_DELAY: f32 = 0.12;

#[derive(Default)]
pub(super) struct Warm {
    pub(super) aim: Option<String>,
    pub(super) opened: Option<String>,
    pub(super) cursor: u64,
    pub(super) timer: Timer,
}

impl App {
    pub(super) fn nav(&mut self, route: String) -> Effect {
        self.menu = None;
        if route == self.route {
            return None;
        }
        self.history.truncate(self.history_at + 1);
        self.history.push(route);
        self.history_at = self.history.len() - 1;
        self.show()
    }

    pub(super) fn show(&mut self) -> Effect {
        self.search_stop = Default::default();
        self.recording = None;
        let route = self.history[self.history_at].clone();
        self.warm.aim.take_if(|aim| *aim != route);
        if self.warm.timer.is_some() && self.warm.opened.as_ref() != Some(&route) {
            (self.warm.timer, self.warm.opened) = (None, None);
        }
        let (offset, height) = self.scroll();
        if offset != self.at.get() && self.route != "lyrics" {
            let scroll = (self.at.get(), height);
            self.scrolls.insert(self.route.clone(), scroll);
        }
        if !route.starts_with("search") && std::mem::take(&mut self.search_tab) != 0 {
            self.scrolls.remove(&self.route);
        }
        (self.route, self.playlist_search, self.song_finder) = (route.clone(), None, None);
        self.covers.wait = false;
        if !self.covers.failed.is_empty() {
            self.covers.failed.clear();
            self.covers.shown.clear();
        }
        if self.panel == panel::ADD {
            self.panel = 0;
        }
        self.menu = None;
        self.deselect();
        self.hover
            .take_if(|h| !h.starts_with("lib") && h != "queue" && h != "search");
        (self.popular_all, self.disc_chip) = (false, 0);
        if !route.starts_with("discography:") {
            self.disc_order.take();
        }
        self.headers.take();
        let query = route.strip_prefix("search:").unwrap_or("");
        if self.search_text.trim() != query {
            self.search_text = query.into();
        }
        self.seeds.clear();
        let pages = self.request_all(self.page_keys());
        let key = self.key_of(&route);
        self.seeds.extend(self.seed(&key).map(|page| (key, page)));
        self.lyric |= route == "lyrics";
        let scroll = self.scroll_to(self.scrolls.get(&route).map_or(0.0, |scroll| scroll.0));
        let window = self.full.then(|| self.set_full(false)).flatten();
        let discs = self.disc_load();
        let system = || Task::batch([scan_devices(), self.cache_size(None)]);
        let system = (route == "settings").then(system);
        batch![pages, window, discs, scroll, system]
    }

    pub(super) fn scrolled(&mut self, offset: f32, height: f32, content: f32) -> Effect {
        let (key, row_h) = (self.route.clone(), self.row_h() as usize);
        let old = self.scrolls.insert(key.clone(), (offset, height));
        let (old_offset, old_height) = old.unwrap_or_default();
        let moved = old_offset as usize / row_h != offset as usize / row_h || old_height != height;
        let near_end = content > 0.0 && offset + height * 3.0 >= content;
        let next = self.next_offset(&key).filter(|_| near_end);
        let more = next.and_then(|offset| self.request(&key, offset));
        batch![more, moved.then(|| self.disc_load())]
    }

    pub(crate) fn show_tab(&mut self, n: usize) -> Task<Message> {
        (self.search_tab, self.selection, self.picked) = (n, None, Default::default());
        self.scrolls.remove(&self.route);
        Task::batch([self.scroll_to(0.0), self.request_all(self.page_keys())])
    }

    pub(super) fn search(&mut self, text: String) -> Effect {
        self.search_stop[0] = None;
        self.search_text = text;
        let route = match self.search_text.trim() {
            "" => "search".into(),
            query => format!("search:{query}"),
        };
        if route == self.route {
            return self.request(&self.key_of(&route), 0);
        }
        if !self.route.starts_with("search") {
            return self.nav(route);
        }
        self.history.truncate(self.history_at + 1);
        self.history[self.history_at] = route;
        self.show()
    }

    pub(crate) fn type_search(&mut self, text: String, i: usize, submit: bool) -> Effect {
        let field = match i {
            0 => &mut self.search_text,
            1 => self.song_finder.get_or_insert_default(),
            _ => self.quick_text.get_or_insert_default(),
        };
        field.clone_from(&text);
        (self.search_stop[i], self.quick_row) = (None, 0);
        let top = (i == 2).then(|| scroll_list("quick list", 0.0));
        let query = text.trim();
        if i > 0 && query.is_empty() {
            return top;
        }
        let key = format!("search:{query}");
        let known = self.catalog.is_some() || self.data::<Trio>(&key).is_some();
        let wait = !submit && !query.is_empty() && !known;
        let run = move |a: &mut App| {
            let (finder, quick) = (a.song_finder.as_ref(), a.quick_text.as_ref());
            if [Some(&a.search_text), finder, quick][i] != Some(&text) {
                return None;
            }
            a.search_stop[i] = None;
            match i {
                0 => a.search(text),
                _ => a.request(&key, 0),
            }
        };
        let Some(session) = self.session.clone().filter(|_| wait) else {
            return batch![top, run(self)];
        };
        let delay = later(SEARCH_DELAY, reply(session, run));
        batch![top, stoppable(delay, &mut self.search_stop[i])]
    }

    pub(super) fn warm_page(&mut self, route: String) -> Effect {
        self.warm.aim = Some(route.clone());
        let key = self.key_of(&route);
        let (kind, id) = route.split_once(':').unwrap_or((&route, ""));
        let in_index = kind == "album" && self.catalog.as_ref().and_then(|c| c.album(id)).is_some();
        let cover = match kind {
            "album" => self.find_album(id).map(|a| a.cover.clone()),
            "playlist" => self.playlist(id).map(|p| p.cover.clone()),
            "artist" => self.find_artist(id).map(|a| a.cover.clone()),
            _ => None,
        };
        let parts = ["top", "info"].map(|part| format!("{part}:{id}"));
        let parts = parts.into_iter().filter(|_| kind == "artist");
        let page = (!in_index).then(|| key.clone());
        let now = self.request_all(page.into_iter().chain(parts));
        let banner = self.banner_of(&route);
        let rest = move |a: &mut App| {
            if a.warm.aim.as_ref() != Some(&route) {
                return None;
            }
            let page = in_index.then(|| key.clone());
            let pages = a.request_all(banner.clone().into_iter().chain(page));
            let cover = cover.as_deref();
            let cover = cover.map(|id| (a.cover_key(id).to_owned(), LARGE));
            batch![pages, a.want_covers(cover.as_slice())]
        };
        batch![now, later(HOVER_DELAY, task(rest))]
    }
}
