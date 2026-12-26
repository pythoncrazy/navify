use super::*;

const HOVER_DELAY: f32 = 0.15;
const SEARCH_DELAY: f32 = 0.12;
const LYRICS_DELAY: f32 = 0.06;
pub(super) const MAX_HISTORY: usize = 256;
pub(super) const MAX_SCROLLS: usize = 256;

#[derive(Default)]
pub(super) struct Warm {
    pub(super) aim: Option<String>,
    pub(super) opened: Option<(String, Id)>,
    pub(super) cursor: u64,
    pub(super) timer: Timer,
    pub(super) page_timer: Timer,
}

#[derive(Default)]
pub struct History {
    pub(super) routes: Vec<String>,
    pub(super) at: usize,
}

impl History {
    pub(super) fn new(route: &str) -> Self {
        let routes = vec![route.into()];
        Self { routes, at: 0 }
    }

    pub fn step(&self, step: isize) -> Option<usize> {
        let at = self.at.checked_add_signed(step);
        at.filter(|&at| at < self.routes.len())
    }

    pub(super) fn remove(&mut self, route: &str) {
        let split = self.at.saturating_add(1).min(self.routes.len());
        let forward = self.routes.split_off(split);
        self.routes.retain(|shown| shown != route);
        self.routes.dedup();
        if self.routes.is_empty() {
            self.routes.push("home".into());
        }
        self.at = self.routes.len() - 1;
        self.routes
            .extend(forward.into_iter().filter(|r| r != route));
        self.routes.dedup();
    }
}

#[derive(Default)]
pub struct Search {
    pub text: String,
    pub tab: usize,
    stop: [Timer; 3],
    pub page: Option<String>,
    pub songs: Option<String>,
    pub library: Option<String>,
    pub quick: Option<String>,
    pub quick_pick: Option<(usize, String)>,
}

impl App {
    pub(super) fn nav(&mut self, route: String) -> Effect {
        self.menu = None;
        if route == self.route {
            self.scrolls.remove(&route);
            return batch![self.set_full(false), self.scroll_to(0.0)];
        }
        self.history.routes.truncate(self.history.at + 1);
        self.history.routes.push(route);
        if self.history.routes.len() > MAX_HISTORY {
            let extra = self.history.routes.len() - MAX_HISTORY;
            self.history.routes.drain(..extra);
        }
        self.history.at = self.history.routes.len() - 1;
        self.show()
    }

    pub(super) fn show(&mut self) -> Effect {
        (self.search.stop, self.recording, self.menu, self.headers) = Default::default();
        self.pages.stop_words();
        let route = self.history.routes[self.history.at].clone();
        if self.warm.aim.take_if(|aim| *aim != route).is_some() {
            self.warm.page_timer = None;
        }
        if self.warm.timer.is_some() && self.warm.opened.as_ref().is_none_or(|o| o.0 != route) {
            (self.warm.timer, self.warm.opened) = (None, None);
        }
        let (offset, height) = self.scroll();
        if offset != self.at.get() && self.route != "lyrics" {
            let scroll = (self.at.get(), height);
            self.save_scroll(self.route.clone(), scroll);
        }
        if self.route.starts_with("search:") && !route.starts_with("search:") {
            lyrics::clear_cache();
        }
        if !route.starts_with("search") && std::mem::take(&mut self.search.tab) != 0 {
            self.scrolls.remove(&self.route);
        }
        (self.route, self.search.page, self.search.songs) = (route.clone(), None, None);
        (self.covers.wait, self.pages.seed) = (false, None);
        if !self.covers.failed.is_empty() {
            self.covers.failed.clear();
            self.covers.shown.clear();
        }
        self.panel = either(self.panel == panel::ADD, 0, self.panel);
        self.selection.clear();
        self.hover
            .take_if(|h| !h.starts_with("lib") && h != "queue" && h != "search");
        (self.artist.popular_all, self.artist.chip) = (false, 0);
        let disc = route.starts_with("discography:");
        self.artist.order.get_mut().take_if(|_| !disc);
        let query = route.strip_prefix("search:").unwrap_or("");
        if self.search.text.trim() != query {
            self.search.text = query.into();
        }
        let pages = self.request_all(self.page_keys());
        let key = self.key_of(&route);
        self.pages.seed = self.seed(&key).map(|page| (key, page));
        self.lyric |= route == "lyrics";
        let scroll = self.scroll_to(self.scrolls.get(&route).map_or(0.0, |scroll| scroll.0));
        let (window, near) = (self.set_full(false), self.load_near());
        let sys =
            (route == "settings").then(|| Task::batch([scan_devices(), self.cache_size(None)]));
        batch![pages, window, near, scroll, sys, self.trim_later()]
    }

    pub(super) fn save_scroll(&mut self, route: String, scroll: (f32, f32)) {
        self.scrolls.insert(route, scroll);
        if self.scrolls.len() <= MAX_SCROLLS {
            return;
        }
        let routes = &self.history.routes;
        let active: HashSet<&str> = routes
            .iter()
            .map(String::as_str)
            .chain([&*self.route])
            .collect();
        self.scrolls.retain(|k, _| active.contains(k.as_str()));
        let mut extra = self.scrolls.len().saturating_sub(MAX_SCROLLS);
        self.scrolls.retain(|k, _| {
            let drop = extra > 0 && *k != self.route;
            extra -= usize::from(drop);
            !drop
        });
    }

    pub(crate) fn scrolled(&mut self, offset: f32, height: f32) -> Effect {
        self.save_scroll(self.route.clone(), (offset, height));
        batch![self.load_near(), self.trim_later()]
    }

    fn trim_later(&mut self) -> Effect {
        self.trim.is_none().then(|| {
            let trim = async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                crate::api::off(crate::api::trim).await
            };
            let done = Task::perform(trim, |()| act(|a| a.trim = None));
            stoppable(done, &mut self.trim)
        })
    }

    pub(crate) fn show_tab(&mut self, n: usize) -> Task<Message> {
        if n != self.search.tab {
            self.pages.stop_words();
            if self.search.tab == LYRICS_TAB {
                lyrics::clear_cache();
            }
        }
        (self.search.tab, self.selection) = (n, Selection::default());
        self.scrolls.remove(&self.route);
        Task::batch([self.scroll_to(0.0), self.request_all(self.page_keys())])
    }

    pub(crate) fn search(&mut self, text: String) -> Effect {
        self.search.stop[0] = None;
        self.search.text = text;
        let route = match self.search.text.trim() {
            "" => "search".into(),
            query => format!("search:{query}"),
        };
        if route == self.route {
            return Some(self.request_all(self.page_keys()));
        }
        self.scrolls.remove(&route);
        if !self.route.starts_with("search") {
            return self.nav(route);
        }
        self.history.routes.truncate(self.history.at + 1);
        self.history.routes[self.history.at] = route;
        self.show()
    }

    pub(crate) fn type_search(&mut self, text: String, i: usize, submit: bool) -> Effect {
        let field = match i {
            0 => &mut self.search.text,
            1 => self.search.songs.get_or_insert_default(),
            _ => self.search.quick.get_or_insert_default(),
        };
        field.clone_from(&text);
        (self.search.stop[i], self.search.quick_pick) = (None, None);
        let top = (i == 2).then(|| scroll_list(crate::view::dialog::QUICK_LIST, 0.0));
        let query = text.trim();
        if i > 0 && query.is_empty() {
            return top;
        }
        let key = format!("search:{query}");
        let scan = i == 0 && self.search.tab == LYRICS_TAB && self.catalog.is_some();
        let lyrics_scan = scan && self.data::<LyricHits>(&format!("words:{query}")).is_none();
        let known = (self.catalog.is_some() || self.data::<Trio>(&key).is_some()) && !lyrics_scan;
        let wait = !submit && !query.is_empty() && !known;
        let run = move |a: &mut App| {
            let (finder, quick) = (a.search.songs.as_ref(), a.search.quick.as_ref());
            ([Some(&a.search.text), finder, quick][i] == Some(&text)).then_some(())?;
            a.search.stop[i] = None;
            match i {
                0 => a.search(text),
                _ => a.request(&key, 0),
            }
        };
        let Some(session) = self.session.as_ref().filter(|_| wait) else {
            return batch![top, run(self)];
        };
        let secs = either(lyrics_scan, LYRICS_DELAY, SEARCH_DELAY);
        let delay = later(secs, reply(session.guard(), run));
        batch![top, stoppable(delay, &mut self.search.stop[i])]
    }

    pub(crate) fn warm_page(&mut self, route: String) -> Effect {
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
        let parts = (kind == "artist").then(|| ["top", "info"].map(|part| format!("{part}:{id}")));
        let page = (!in_index).then(|| key.clone());
        let now = self.request_all(page.into_iter().chain(parts.into_iter().flatten()));
        let banner = self.banner_of(&route);
        self.warm.page_timer = None;
        let delayed = (in_index || banner.is_some() || cover.is_some()).then(|| {
            let rest = move |a: &mut App| {
                a.warm.page_timer = None;
                (a.warm.aim.as_ref() == Some(&route)).then_some(())?;
                let page = in_index.then(|| key.clone());
                let pages = a.request_all(banner.clone().into_iter().chain(page));
                let cover = cover.as_deref().map(|s| (a.cover_key(s).to_owned(), LARGE));
                batch![pages, a.want_covers(cover.as_slice())]
            };
            stoppable(later(HOVER_DELAY, task(rest)), &mut self.warm.page_timer)
        });
        batch![now, delayed]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigating_to_active_route_clears_scroll_and_exits_fullscreen() {
        let mut a = App {
            route: "home".into(),
            history: History::new("home"),
            full: true,
            ..Default::default()
        };
        a.scrolls.insert("home".into(), (420.0, 600.0));
        a.at.set(420.0);
        let effect = a.nav("home".into());
        assert!(effect.is_some());
        assert!(!a.scrolls.contains_key("home"));
        assert_eq!(a.at.get(), 0.0);
        assert!(!a.full);
        assert_eq!(a.history.routes, ["home"]);
    }
}
