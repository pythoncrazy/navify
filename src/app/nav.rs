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
        if route == self.route && !route.starts_with("search") {
            return None;
        }
        self.history.truncate(self.hi + 1);
        self.history.push(route);
        self.hi = self.history.len() - 1;
        self.show()
    }

    pub(super) fn show(&mut self) -> Effect {
        self.search_stop = Default::default();
        self.recording = None;
        let route = self.history[self.hi].clone();
        self.warm.aim.take_if(|aim| *aim != route);
        if self.warm.timer.is_some() && self.warm.opened.as_ref() != Some(&route) {
            (self.warm.timer, self.warm.opened) = (None, None);
        }
        let (offset, height) = self.scroll();
        if offset != self.at.get() {
            let scroll = (self.at.get(), height);
            self.scrolls.insert(self.route.clone(), scroll);
        }
        (self.route, self.pl_find, self.pl_more) = (route.clone(), None, None);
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
        if !route.starts_with("search") {
            self.search_tab = 0;
        }
        let query = route.strip_prefix("search:").unwrap_or("");
        if self.search_q.trim() != query {
            self.search_q = query.into();
        }
        self.seeds.clear();
        let pages = self.request_all(self.page_keys());
        let key = self.key_of(&route);
        self.seeds.extend(self.seed(&key).map(|page| (key, page)));
        let window = self.full.then(|| self.set_full(false)).flatten();
        let discs = self.disc_load();
        self.lyric |= route == "lyrics";
        let offset = self.scrolls.get(&route).map_or(0.0, |scroll| scroll.0);
        let scroll = (route != "lyrics").then(|| self.scroll_to(offset));
        let system = || Task::batch([scan_devices(), self.disk(None)]);
        batch![
            pages,
            window,
            discs,
            scroll,
            (route == "settings").then(system)
        ]
    }

    pub(super) fn scrolled(&mut self, offset: f32, height: f32, content: f32) -> Effect {
        let (key, row_h) = (self.route.clone(), self.row_h() as usize);
        let old = self.scrolls.insert(key.clone(), (offset, height));
        let (old_offset, old_height) = old.unwrap_or_default();
        let moved = old_offset as usize / row_h != offset as usize / row_h || old_height != height;
        let near_end = content > 0.0 && offset + height * 3.0 >= content;
        let next = self.next_offset(&key).filter(|_| near_end);
        let more = next.and_then(|offset| self.request(&key, offset));
        let discs = moved.then(|| self.disc_load());
        batch![more, discs]
    }

    pub(super) fn search(&mut self, text: String) -> Effect {
        self.search_stop[0] = None;
        self.search_q = text;
        let route = match self.search_q.trim() {
            "" => "search".into(),
            query => format!("search:{query}"),
        };
        if route == self.route {
            return self.request(&self.key_of(&route), 0);
        }
        if !self.route.starts_with("search") {
            return self.nav(route);
        }
        self.history.truncate(self.hi + 1);
        self.history[self.hi] = route;
        self.show()
    }

    pub(crate) fn type_search(&mut self, text: String, i: usize, submit: bool) -> Effect {
        fn input(a: &mut App, i: usize) -> &mut String {
            match i {
                0 => &mut a.search_q,
                1 => a.pl_more.get_or_insert_default(),
                _ => a.quick.get_or_insert_default(),
            }
        }
        self.search_stop[i] = None;
        input(self, i).clone_from(&text);
        self.quick_at = 0;
        let query = text.trim();
        if i > 0 && query.is_empty() {
            return None;
        }
        let key = format!("search:{query}");
        let wait = !submit
            && !query.is_empty()
            && self.catalog.is_none()
            && self.data::<Trio>(&key).is_none();
        let run = move |a: &mut App| {
            let open = [true, a.pl_more.is_some(), a.quick.is_some()][i];
            if !open || *input(a, i) != text {
                return None;
            }
            a.search_stop[i] = None;
            match i {
                0 => a.search(text),
                _ => a.request(&key, 0),
            }
        };
        let Some(session) = self.session.clone().filter(|_| wait) else {
            return run(self);
        };
        let delay = later(SEARCH_DELAY, reply(session, run));
        Some(stoppable(delay, &mut self.search_stop[i]))
    }

    pub(super) fn warm_page(&mut self, route: String) -> Effect {
        self.warm.aim = Some(route.clone());
        let key = self.key_of(&route);
        let (kind, id) = route.split_once(':').unwrap_or((&route, ""));
        let album = self.catalog.as_ref().and_then(|c| c.album(id));
        let in_index = kind == "album" && album.is_some();
        let cover = match kind {
            "album" => self.find_album(id).map(|a| a.cover),
            "playlist" => self.playlist(id).map(|p| p.cover.clone()),
            "artist" => self.find_artist(id).map(|a| a.cover.clone()),
            _ => None,
        };
        let size = self.bucket(crate::pages::art_px(self));
        let parts = ["top", "info"].map(|part| format!("{part}:{id}"));
        let parts = parts.into_iter().filter(|_| kind == "artist");
        let page = (!in_index).then(|| key.clone());
        let now = self.request_all(page.into_iter().chain(parts));
        let artist = self.data::<ArtistPage>(&route);
        let artist = artist.filter(|_| kind == "artist" && self.cfg.settings.banners);
        let banner = artist.map(|(artist, _)| artist.banner_key());
        let rest = move |a: &mut App| {
            if a.warm.aim.as_ref() != Some(&route) {
                return None;
            }
            let page = in_index.then(|| key.clone());
            let pages = a.request_all(banner.clone().into_iter().chain(page));
            let cover = cover.as_deref();
            let cover = cover.map(|id| (a.cover_key(id).to_owned(), size));
            batch![pages, a.want_covers(cover.as_slice())]
        };
        batch![now, later(HOVER_DELAY, task(rest))]
    }
}
