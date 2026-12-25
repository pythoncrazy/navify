use anyhow::Context;
use iced::futures::future::BoxFuture;
use std::future::ready;

use super::*;

pub const PAGE: usize = 100;
pub(super) const STALE: Duration = Duration::from_secs(300);
pub(super) const KEEP: usize = 64;
pub(super) const HOME_ROW: usize = 12;
pub(super) const SEARCH_HITS: usize = 20;

pub type AnyData = Arc<dyn Any + Send + Sync>;
pub(super) type PageResult = Result<AnyData, String>;
pub type Home = [Vec<Album>; 4];
pub(super) type Page<T> = (Vec<T>, usize);
pub(crate) type AlbumPage = (Album, Vec<Song>);
pub(crate) type ArtistPage = (Artist, Vec<Album>);
pub(crate) type PlaylistPage = (Playlist, Vec<Song>);
pub(super) type Cache = HashMap<String, CachedPage>;
pub(crate) type DiscHeaders = Vec<(usize, usize)>;
pub(crate) type PageIndex<K, T> = RefCell<Option<(Weak<dyn Any + Send + Sync>, K, Arc<T>)>>;

#[derive(Clone)]
pub(crate) struct CachedPage {
    pub(super) at: Instant,
    pub(super) page: AnyData,
    pub(super) stale: bool,
}

impl CachedPage {
    pub(super) fn new(page: AnyData, stale: bool) -> Self {
        let at = Instant::now();
        Self { at, page, stale }
    }

    pub(super) fn is_fresh(&self) -> bool {
        !self.stale && self.at.elapsed() < STALE
    }
}

#[derive(Default)]
pub struct Pages {
    pub(crate) cache: Cache,
    pub(crate) seed: Option<(String, AnyData)>,
    pub(crate) pending: HashSet<String>,
    pub(super) words: Option<Arc<str>>,
    pub(super) asked: HashMap<String, String>,
    pub(super) outdated: HashSet<String>,
    pub(super) home_wait: Option<bool>,
    pub(super) home_rest: Option<[Vec<Album>; 2]>,
}

impl Pages {
    pub(crate) fn get(&self, key: &str) -> Option<&AnyData> {
        Some(&self.cache.get(key)?.page)
    }

    fn take_seed(&mut self, key: &str) -> Option<AnyData> {
        self.seed.take_if(|(k, _)| k == key).map(|(_, page)| page)
    }

    pub(super) fn all(&self) -> impl Iterator<Item = &AnyData> + Clone {
        self.cache.values().map(|cached| &cached.page)
    }

    pub(crate) fn put(&mut self, key: String, page: AnyData) {
        self.cache.insert(key, CachedPage::new(page, false));
    }

    pub(super) fn mark_stale(&mut self, key: &str) {
        if let Some(cached) = self.cache.get_mut(key) {
            cached.stale = true;
        }
    }

    pub(crate) fn is_loading(&self, key: &str) -> bool {
        self.pending.contains(&format!("{key}#0"))
    }

    pub(super) fn stop_words(&mut self) {
        if let Some(key) = self.words.take() {
            self.pending.remove(&*key);
        }
    }
}

#[derive(Default)]
pub struct ArtistView {
    pub popular_all: bool,
    pub chip: u8,
    pub reversed: bool,
    pub by_name: bool,
    pub(crate) order: PageIndex<(String, bool, bool), Vec<u32>>,
    pub(crate) shelf: PageIndex<(usize, usize), ([bool; 4], Vec<usize>)>,
}

pub(super) trait Shared: Clone + Any + Send + Sync {}
impl<T: Clone + Any + Send + Sync> Shared for T {}

fn unique<T: Shared>(page: &mut AnyData) -> &mut T {
    if Arc::get_mut(page).is_none() {
        *page = Arc::new(page.downcast_ref::<T>().expect("page type").clone());
    }
    let page = Arc::get_mut(page).and_then(|page| page.downcast_mut());
    page.expect("unique page")
}

fn merge<T: Shared>(
    old: &mut AnyData,
    (new, total): &Page<T>,
    offset: usize,
    estimated: bool,
    id: impl Fn(&T) -> &Id,
) -> Option<AnyData> {
    let (rows, old_total) = old.downcast_ref::<Page<T>>()?;
    if offset == 0 {
        let guess = estimated && *total == new.len() + 1 && old_total > total;
        let same = rows.iter().zip(new).all(|(old, new)| id(old) == id(new));
        if !(old_total == total || guess) || rows.len() <= new.len() || !same {
            return None;
        }
        let (rows, old_total) = unique::<Page<T>>(old);
        rows.splice(..new.len(), new.iter().cloned());
        *old_total = (*old_total).max(*total);
    } else {
        if rows.len() != offset {
            return None;
        }
        let seen: HashSet<&Id> = rows.iter().map(&id).collect();
        let fresh = new.iter().filter(|n| !seen.contains(id(n)));
        let fresh: Vec<T> = fresh.cloned().collect();
        let (rows, old_total) = unique::<Page<T>>(old);
        *old_total = either(fresh.is_empty(), offset, *total);
        rows.extend(fresh);
    }
    Some(old.clone())
}

macro_rules! pager {
    ($page:expr, $p:ident => $e:expr) => {
        ($page.downcast_ref::<Page<Album>>().and_then(|$p| $e))
            .or_else(|| $page.downcast_ref::<Page<Artist>>().and_then(|$p| $e))
            .or_else(|| $page.downcast_ref::<Page<Song>>().and_then(|$p| $e))
    };
}

macro_rules! list_in {
    ($page:expr; $($t:ty, $content:pat => $list:expr;)+) => {{
        $(if let Some($content) = $page.downcast_ref::<$t>() {
            return Some($list);
        })+
        None
    }};
}

async fn load_home(s: &Session, old: Option<[Vec<Album>; 2]>) -> anyhow::Result<Home> {
    let list = async |sort, known| match known {
        Some(rows) => anyhow::Ok(rows),
        None => Ok(s.albums(sort, &[], 0, HOME_ROW, false).await?.0),
    };
    let [newest, random] = old.map(|v| v.map(Some)).unwrap_or_default();
    let (recent, frequent) = (list("recent", None), list("frequent", None));
    let (newest, random) = (list("newest", newest), list("random", random));
    Ok(tokio::try_join!(recent, newest, frequent, random)?.into())
}

async fn load_lib(s: &Session, old: Option<&Lib>) -> anyhow::Result<Lib> {
    let need_starred = !s.server.native || old.is_none_or(|old| old.seen.is_empty());
    let starred = iced::futures::future::OptionFuture::from(need_starred.then(|| s.starred()));
    let starred = async { starred.await.transpose() };
    let (playlists, seen, starred) = tokio::try_join!(s.playlists(), s.stars(), starred)?;
    let mut lib = Lib {
        playlists,
        seen,
        ..Lib::default()
    };
    if let Some(old) = old.filter(|old| !lib.seen.is_empty() && old.seen == lib.seen) {
        lib.artists.clone_from(&old.artists);
        lib.albums.clone_from(&old.albums);
        (lib.songs, lib.duration) = (old.songs.clone(), old.duration.clone());
    } else {
        let (artists, albums, mut songs) = match starred {
            Some(starred) => starred,
            None => s.starred().await?,
        };
        songs.sort_by(|a, b| b.starred_at.cmp(&a.starred_at));
        (lib.artists, lib.albums, lib.songs) = (artists, albums, Arc::new(songs));
    }
    Ok(lib)
}

pub(super) fn song_list(page: &AnyData) -> Option<(&[Song], &str)> {
    list_in! { page;
        AlbumPage, (album, songs) => (songs, &album.name);
        PlaylistPage, (playlist, songs) => (songs, &playlist.name);
        Page<Song>, (songs, _) => (songs, "Songs");
        Trio, (_, _, songs) => (songs, "Search");
        (String, Vec<Song>), (name, songs) => (songs, name);
        LyricHits, (songs, _) => (songs, "Lyrics");
        Vec<Song>, songs => (songs, "Popular");
        (Vec<Artist>, Vec<Song>), (_, songs) => (songs, "Top tracks");
    }
}

pub(super) fn album_list(page: &AnyData) -> Option<&[Album]> {
    list_in! { page;
        Page<Album>, (albums, _) => albums;
        Trio, (_, albums, _) => albums;
        ArtistPage, (_, albums) => albums;
        Vec<Album>, albums => albums;
        Lib, lib => &lib.albums;
        AlbumPage, (album, _) => std::slice::from_ref(album);
    }
}

pub(super) fn artist_list(page: &AnyData) -> Option<&[Artist]> {
    list_in! { page;
        Lib, lib => &lib.artists;
        Page<Artist>, (artists, _) => artists;
        Trio, (artists, _, _) => artists;
        ArtistPage, (artist, _) => std::slice::from_ref(artist);
        (Vec<Artist>, Vec<Song>), (artists, _) => artists;
        Vec<Artist>, artists => artists;
        Info, info => &info.similar;
    }
}

impl App {
    pub(crate) fn page(&self, key: &str) -> Option<&AnyData> {
        let seed = || self.pages.seed.as_ref().filter(|(k, _)| k == key);
        self.pages.get(key).or_else(|| Some(&seed()?.1))
    }

    pub fn data<T: 'static>(&self, key: &str) -> Option<&T> {
        self.page(key)?.downcast_ref()
    }

    pub(crate) fn page_index<K, T>(
        page: &AnyData,
        slot: &PageIndex<K, T>,
        matches: impl FnOnce(&K) -> bool,
        build: impl FnOnce() -> (K, T),
    ) -> Arc<T> {
        let page = Arc::downgrade(page);
        let mut saved = slot.borrow_mut();
        if let Some((old, options, index)) = saved.as_ref()
            && old.ptr_eq(&page)
            && matches(options)
        {
            return index.clone();
        }
        let (options, index) = build();
        let index = Arc::new(index);
        *saved = Some((page, options, index.clone()));
        index
    }

    pub(crate) fn disc_headers(&self, key: &str) -> Option<Arc<DiscHeaders>> {
        let page = self.page(key)?;
        let songs = &page.downcast_ref::<AlbumPage>()?.1;
        let build = || {
            let starts = (1..songs.len()).filter(|&i| songs[i - 1].disc != songs[i].disc);
            let discs = std::iter::once(0).chain(starts).enumerate();
            let headers: Vec<_> = discs.map(|(n, first)| (first + n, first)).collect();
            ((), either(headers.len() == 1, Vec::new(), headers))
        };
        Some(Self::page_index(page, &self.headers, |()| true, build))
    }

    pub(crate) fn songs_of(&self, key: &str) -> Option<(Rows<'_, Song>, &str, &AnyData)> {
        if key == "liked" {
            let page = self.page("lib")?;
            let lib = page.downcast_ref::<Lib>()?;
            return Some((Rows(&lib.songs, None), "Liked Songs", page));
        }
        if let Some(id) = key.strip_prefix("artist:") {
            let page = self.page(&format!("top:{id}"))?;
            let rows = Rows(page.downcast_ref::<Vec<Song>>()?, None);
            return Some((rows, &self.find_artist(id)?.name, page));
        }
        let page = self.page(key)?;
        if let Some(order) = page.downcast_ref::<Vec<u32>>() {
            let songs = &self.catalog.as_ref()?.data.2;
            let catalog = matches!(key.split(':').next(), Some("songs"));
            return catalog.then_some((Rows(songs, Some(order)), "Songs", page));
        }
        let (songs, name) = song_list(page)?;
        let order = self.playlist_rows(key).map(|rows| rows.as_slice());
        Some((Rows(songs, order), name, page))
    }

    pub(crate) fn listed<T: 'static>(
        &self,
        key: &str,
        all: fn(&Trio) -> &Vec<T>,
    ) -> Option<Rows<'_, T>> {
        let page = self.page(key)?;
        match page.downcast_ref::<Vec<u32>>() {
            Some(order) => Some(Rows(all(&self.catalog.as_ref()?.data), Some(order))),
            None => Some(Rows(&page.downcast_ref::<Page<T>>()?.0, None)),
        }
    }

    pub(super) fn next_offset(&self, key: &str) -> Option<usize> {
        let page = self.pages.get(key)?;
        pager!(page, p => (p.0.len() < p.1).then_some(p.0.len()))
    }

    pub(super) fn edit<T: Shared>(&mut self, key: &str, edit: impl FnOnce(&mut T)) {
        self.sidebar.borrow_mut().take_if(|_| key == "lib");
        let reads = |a: &Self, sel: &str| a.page_key(sel) == key;
        self.keep_picked(reads, |a| {
            if a.playlist_view.route == key {
                a.playlist_view.page = None;
            }
            let cached = a.pages.cache.get_mut(key);
            if let Some(page) = cached.filter(|page| page.page.is::<T>()) {
                edit(unique(&mut page.page));
            }
        });
    }

    pub(crate) fn request(&mut self, key: &str, offset: usize) -> Effect {
        if offset == 0
            && let Some(cached) = self.pages.cache.get(key)
            && cached.is_fresh()
            && (key.starts_with("banner:") || !cached.page.is::<String>())
        {
            return None;
        }
        if key == "lib" && self.edits.writes > 0 {
            self.pages.outdated.insert(key.into());
            return None;
        }
        if let Some(edit) = self.edits.playlists.get_mut(key) {
            edit.reload = true;
            return None;
        }
        if offset == 0
            && let Some(page) = self.local(key)
        {
            self.pages.take_seed(key);
            self.pages.put(key.into(), page);
            return None;
        }
        let s = self.session.as_ref()?;
        if !self.pages.pending.insert(format!("{key}#{offset}")) {
            return None;
        }
        let partial = key == "home" && self.catalog.is_none() && self.pages.home_wait.is_some();
        if partial {
            self.pages.home_wait = Some(true);
        }
        if let Some(query) = key.strip_prefix("words:") {
            self.pages.stop_words();
            let active = Arc::downgrade(self.pages.words.insert(format!("{key}#{offset}").into()));
            let current = active.clone();
            let data = self
                .catalog
                .as_ref()
                .map(|c| (c.data.clone(), c.songs_by_id.clone()));
            let data = data.zip(self.lyrics_head());
            let query = crate::api::fold(query);
            let load = move || {
                let ((data, by_id), head) = data.context("The library index did not load.")?;
                let hits =
                    search_lyrics(&data, &by_id, &head, &query, || active.strong_count() != 0)?;
                anyhow::Ok(Arc::new(hits) as AnyData)
            };
            let key = key.to_owned();
            return self.perform(off(load), move |a, page| {
                current.upgrade()?;
                a.pages.words = None;
                a.page_loaded(key, offset, page.map_err(|e| e.to_string()))
            });
        }
        if offset == 0
            && let Some(id) = key.strip_prefix("playlist:")
            && let Some(p) = self.playlist(id)
        {
            self.pages.asked.insert(key.into(), p.changed.clone());
        }
        let s = s.clone();
        let (kind, arg) = key.split_once(':').unwrap_or((key, ""));
        let arg = match (kind, arg) {
            ("albums", "") => "newest",
            ("songs", "") => "name",
            _ => arg,
        };
        let arg = arg.to_owned();
        let n = either(s.server.native, PAGE, usize::MAX);
        macro_rules! load {
            ($get:expr) => {
                Box::pin(async move { anyhow::Ok(Arc::new($get.await?) as AnyData) })
            };
        }
        let load: BoxFuture<'static, anyhow::Result<AnyData>> = match kind {
            "home" => {
                let old = self
                    .catalog
                    .as_ref()
                    .map(Catalog::home)
                    .or_else(|| partial.then(Default::default));
                load!(load_home(&s, old))
            }
            "lib" => {
                let old = self.pages.get(key).cloned();
                let old = old.and_then(|p| p.downcast::<Lib>().ok());
                load!(load_lib(&s, old.as_deref()))
            }
            "album" => load!(s.album(&arg)),
            "artist" => load!(async {
                let (artist, mut albums) = s.artist(&arg).await?;
                sort_releases(&mut albums);
                anyhow::Ok((artist, albums))
            }),
            "top" => {
                let artist = (!s.server.native).then(|| self.find_artist(&arg)).flatten();
                let name = artist.map(|a| a.name.clone());
                load!(s.top_songs(&arg, name.as_deref()))
            }
            "info" => load!(s.artist_info(&arg)),
            "appears" => load!(s.appears(&arg)),
            "banner" => load!(async {
                let url = s.banner(&arg).await.unwrap_or_default();
                if !url.is_empty() {
                    let _ = s.cover(&url, LARGE).await;
                }
                anyhow::Ok(url)
            }),
            "playlist" => load!(s.playlist(&arg)),
            "albums" => load!(s.albums(&arg, &[], offset, PAGE, true)),
            "artists" => load!(s.artists(offset, n)),
            "songs" => load!(s.songs(&arg, offset, Some(PAGE))),
            "genre" => load!(s.albums("newest", &[("genre", arg.as_str())], offset, PAGE, true)),
            "genres" => load!(s.genres()),
            "folders" => load!(s.indexes()),
            "radio" => load!(s.radios()),
            "folder" => load!(s.directory(&arg)),
            "lyrics" => load!(s.lyrics(&arg)),
            "song" => load!(s.song(&arg)),
            "search" => load!(s.search(&arg, SEARCH_HITS)),
            "profile" => load!(s.top()),
            _ => Box::pin(ready(Err(anyhow::anyhow!("Unknown page: {key}")))),
        };
        let (key, sent) = (key.to_owned(), Instant::now());
        self.perform(load, move |a, page| match page {
            Err(e) if is_expired(&e) => a.renew_session(key, sent),
            Ok(mut page) if partial => {
                let rest = a
                    .catalog
                    .as_ref()
                    .map(Catalog::home)
                    .or_else(|| a.pages.home_rest.take())
                    .or_else(|| {
                        a.data::<Home>("home")
                            .map(|old| [old[1].clone(), old[3].clone()])
                    });
                if let Some(rest) = rest
                    && let Some(home) =
                        Arc::get_mut(&mut page).and_then(|p| p.downcast_mut::<Home>())
                {
                    [home[1], home[3]] = rest;
                }
                a.page_loaded(key, offset, Ok(page))
            }
            page => a.page_loaded(key, offset, page.map_err(|e| e.to_string())),
        })
    }

    pub(super) fn load_home_rest(&mut self) -> Effect {
        let sent = Instant::now();
        let load = |s: Session| async move {
            let newest = s.albums("newest", &[], 0, HOME_ROW, false);
            let random = s.albums("random", &[], 0, HOME_ROW, false);
            let ((newest, _), (random, _)) = tokio::try_join!(newest, random)?;
            anyhow::Ok([newest, random])
        };
        self.ask(load, move |a, result| match result {
            Ok(rest) => {
                if a.catalog.is_some() {
                    return None;
                }
                if a.data::<Home>("home").is_some() {
                    a.edit::<Home>("home", |home| [home[1], home[3]] = rest);
                } else if a.pages.is_loading("home") {
                    a.pages.home_rest = Some(rest);
                }
                None
            }
            Err(e) if is_expired(&e) => a.renew_session("home".into(), sent),
            Err(e) => a.warn(e.to_string(), ""),
        })
    }

    pub(super) fn refetch(&mut self, key: &str) -> Effect {
        self.pages.mark_stale(key);
        self.request(key, 0)
    }

    pub(super) fn request_all(&mut self, keys: impl IntoIterator<Item = String>) -> Task<Message> {
        Task::batch(keys.into_iter().filter_map(|key| self.request(&key, 0)))
    }

    pub(super) fn page_loaded(&mut self, key: String, offset: usize, page: PageResult) -> Effect {
        self.pages.pending.remove(&format!("{key}#{offset}"));
        if self.data::<Vec<u32>>(&key).is_some() {
            return None;
        }
        if key.starts_with("search:") {
            let shown = self.route == key || self.finder_keys().any(|finder| finder == key);
            if self.catalog.is_some() || !shown && page.is_err() {
                return None;
            }
        }
        if offset == 0 && self.pages.outdated.remove(&key) {
            self.pages.asked.remove(&key);
            let gone = |id| self.playlist(id).is_none() && self.pages.cache.contains_key("lib");
            let gone = key.strip_prefix("playlist:").is_some_and(gone);
            if self.edits.playlists.contains_key(&key) || gone {
                return None;
            }
            return self.refetch(&key);
        }
        let error = match page {
            Ok(page) => return self.store_page(key, offset, page),
            Err(error) => error,
        };
        if let Some(seed) = self.pages.take_seed(&key)
            && self.catalog.is_some()
            && !key.starts_with("playlist:")
        {
            let page = CachedPage::new(seed, true);
            self.pages.cache.insert(key.clone(), page);
        }
        self.pages.asked.remove(&key);
        let dialog = match &self.modal {
            Some((id, modal::SONG)) => format!("song:{id}"),
            Some((id, modal::ARTIST)) => format!("artist:{id}"),
            _ => String::new(),
        };
        if self.pages.cache.contains_key(&key) || key != self.page_key(&self.route) && key != dialog
        {
            return self.warn(error, "");
        }
        self.pages.put(key, Arc::new(error));
        None
    }

    fn store_page(&mut self, key: String, offset: usize, page: AnyData) -> Effect {
        self.last_warning = None;
        if let Some((playlist, songs)) = page.downcast_ref::<PlaylistPage>()
            && let Some(changed) = self.pages.asked.remove(&key)
        {
            let lists = self.pages.cache.entry("lists".into());
            let lists = lists.or_insert_with(|| CachedPage::new(Arc::new(Lists::new()), false));
            let ids = songs.iter().map(|s| s.id.clone()).collect();
            unique::<Lists>(&mut lists.page).insert(playlist.id.clone(), (changed, ids));
        }
        let known = |id| Some(self.find_artist(id)?.music_brainz_id.clone());
        let music_brainz_id = key.strip_prefix("artist:").and_then(known);
        let seeded = self.pages.take_seed(&key).is_some();
        let estimated = !self.session.as_ref().is_some_and(|s| s.server.native);
        let old = self.pages.cache.get_mut(&key).map(|old| &mut old.page);
        let missing = old.is_none();
        let merged = old
            .and_then(|old| pager!(page, new => merge(old, new, offset, estimated, |row| &row.id)));
        if merged.is_none() && offset > 0 {
            return None;
        }
        let mut page = merged.unwrap_or(page);
        if let Some(id) = music_brainz_id
            && let Some(data) = Arc::get_mut(&mut page)
            && let Some((artist, _)) = data.downcast_mut::<ArtistPage>()
            && artist.music_brainz_id.is_empty()
        {
            artist.music_brainz_id = id;
        }
        self.replace_rows(key.clone(), page);
        let lib = (key == "lib").then(|| {
            if self.catalog.is_some() {
                self.edits.stars = Default::default();
            }
            let due = self.index_due.is_some_and(|due| Instant::now() >= due);
            let index = due.then(|| self.check_index()).flatten();
            let restore = std::mem::take(&mut self.saving.restore).then(|| self.restore());
            batch![index, self.refresh_pages(false), restore.flatten()]
        });
        let banner = self.banner_of(&key).and_then(|key| self.request(&key, 0));
        let shown = key == self.page_key(&self.route) || (self.route == "home" && key == "lib");
        self.covers.wait |= offset == 0 && !seeded && shown && missing;
        batch![lib.flatten(), banner, self.load_near()]
    }

    pub(super) fn trim_cache(&mut self) {
        if self.pages.cache.len() <= KEEP {
            return;
        }
        let mut keep = self.page_keys();
        keep.extend(["lists", "devices", "disk", "songs:recent"].map(String::from));
        keep.extend(crate::pages::disc_keys(self));
        keep.extend(self.lead_artist().map(|id| format!("info:{id}")));
        keep.extend(self.current_song().map(|s| format!("lyrics:{}", s.id)));
        keep.extend(self.finder_keys());
        while self.pages.cache.len() > KEEP {
            let free = |key| !keep.contains(key) && !self.edits.playlists.contains_key(key);
            let unused = self.pages.cache.iter().filter(|(key, _)| free(key));
            let oldest = unused.min_by_key(|(key, cached)| (!cached.stale, cached.at, *key));
            let Some((key, _)) = oldest else { break };
            let key = key.clone();
            self.pages.cache.remove(&key);
        }
    }

    pub fn load_near(&mut self) -> Task<Message> {
        let key = self.page_key(&self.route);
        let (offset, view) = self.scroll();
        let near = |rows: &usize| offset + view * 3.0 >= crate::pages::rows_end(self, *rows);
        let next = self.next_offset(&key).filter(near);
        let next = next.map(|rows| (key.into_owned(), rows));
        let more = next.and_then(|(key, rows)| self.request(&key, rows));
        let discs = self.request_all(crate::pages::disc_keys(self));
        Task::batch(more.into_iter().chain([discs]))
    }

    pub(crate) fn page_key<'a>(&self, route: &'a str) -> std::borrow::Cow<'a, str> {
        match route {
            "settings" | "login" | "search" | "genres" => "genres".into(),
            "lyrics" if let Some(s) = self.current_song().filter(|s| s.url.is_empty()) => {
                format!("lyrics:{}", s.id).into()
            }
            "liked" | "lyrics" => "lib".into(),
            _ if let Some(id) = route.strip_prefix("discography:") => {
                let id = id.split_once(':').map_or(id, |(id, _)| id);
                format!("artist:{id}").into()
            }
            _ => route.into(),
        }
    }

    pub fn key_of(&self, route: &str) -> String {
        self.page_key(route).into_owned()
    }

    pub(super) fn finder_keys(&self) -> impl Iterator<Item = String> {
        let finders = self.search.songs.iter().chain(&self.search.quick);
        let keys = finders.map(|text| format!("search:{}", text.trim()));
        keys.filter(|key| key != "search:")
    }

    pub(super) fn page_keys(&self) -> Vec<String> {
        let mut keys = vec![self.key_of(&self.route), "lib".into()];
        if let Some(id) = self.route.strip_prefix("artist:") {
            keys.extend(["top", "info", "appears"].map(|kind| format!("{kind}:{id}")));
            let artist = self.find_artist(id).filter(|_| self.cfg.settings.banners);
            keys.extend(artist.map(Artist::banner_key));
        }
        let find = self.route.strip_prefix("search:");
        let ready = self.catalog.is_some() && self.lyrics.head.is_empty();
        let find = find.filter(|_| self.search.tab == LYRICS_TAB && ready);
        keys.extend(find.map(|find| format!("words:{find}")));
        keys
    }

    pub(super) fn banner_of(&self, route: &str) -> Option<String> {
        let (artist, _) = self.data::<ArtistPage>(route)?;
        self.cfg.settings.banners.then(|| artist.banner_key())
    }

    pub fn retry(&mut self) -> Effect {
        let key = self.key_of(&self.route);
        self.pages.cache.remove(&key);
        self.request(&key, 0)
    }
}
