use anyhow::{Context, Result};

use super::*;

pub const PAGE: usize = 100;
pub(super) const STALE: Duration = Duration::from_secs(300);
pub(super) const KEEP: usize = 64;
const KEEP_SEARCH: usize = 8;
pub(super) const HOME_ROW: usize = 12;
pub(super) const SEARCH_HITS: usize = 20;

pub type AnyData = Arc<dyn Any + Send + Sync>;
pub(super) type PageResult = std::result::Result<AnyData, String>;
pub type Home = [Vec<Album>; 4];
pub(super) type HomeHalf = [Vec<Album>; 2];
pub(super) type Page<T> = (Vec<T>, usize);
pub(crate) type AlbumPage = (Album, Vec<Song>);
pub(crate) type ArtistPage = (Artist, Vec<Album>);
pub(crate) type PlaylistPage = (Playlist, Vec<Song>);
pub(super) type Cache = HashMap<String, CachedPage>;
pub(crate) type DiscHeaders = Vec<(usize, usize)>;
pub(crate) type PageIndex<K, T> = RefCell<Option<(Weak<dyn Any + Send + Sync>, K, Arc<T>)>>;

pub(crate) type TrackMeta = (f32, usize, bool, Vec<u32>);

pub(crate) fn track_meta_of(songs: &[Song], has_dirs: bool) -> TrackMeta {
    let (mut d, mut t, mut n, mut dirs) = (0.0f32, 0usize, true, Vec::new());
    for (i, s) in songs.iter().enumerate() {
        (d, t, n) = (
            d.max(s.duration),
            t.max(s.track as usize),
            n & (s.track > 0),
        );
        if has_dirs && s.is_dir {
            dirs.push(i as u32);
        }
    }
    (d, t, n, dirs)
}

pub(crate) type LyricLayout = (Vec<f32>, Vec<Vec<(String, bool)>>);

#[derive(Clone)]
pub(crate) struct CachedPage {
    pub(super) at: Instant,
    pub(super) page: AnyData,
    pub(super) stale: bool,
}

impl CachedPage {
    pub(super) fn new(page: AnyData, stale: bool) -> Self {
        Self {
            at: Instant::now(),
            page,
            stale,
        }
    }

    pub(crate) fn is_fresh(&self) -> bool {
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
    pub(super) home_rest: Option<HomeHalf>,
    pub(super) last_warning: Option<String>,
    pub(crate) track_meta: PageIndex<(usize, usize), TrackMeta>,
    pub(crate) lyric_layout: PageIndex<(u32, bool), LyricLayout>,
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

fn any<T: Any + Send + Sync>(v: Result<T>) -> Result<AnyData> {
    Ok(Arc::new(v?) as AnyData)
}

fn unique<T: Shared>(page: &mut AnyData) -> &mut T {
    if Arc::get_mut(page).is_none() {
        *page = Arc::new(page.downcast_ref::<T>().expect("page type").clone());
    }
    Arc::get_mut(page)
        .and_then(|p| p.downcast_mut())
        .expect("unique")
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
        let same = rows.iter().zip(new).all(|(a, b)| id(a) == id(b));
        ((old_total == total || guess) && rows.len() > new.len() && same).then_some(())?;
        let (rows, old_total) = unique::<Page<T>>(old);
        rows.splice(..new.len(), new.iter().cloned());
        *old_total = (*old_total).max(*total);
    } else {
        (rows.len() == offset).then_some(())?;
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

async fn home_pair(s: &Session, a: &str, b: &str, got: Option<HomeHalf>) -> Result<HomeHalf> {
    if let Some(rows) = got {
        return Ok(rows);
    }
    let a = s.albums(a, &[], 0, HOME_ROW, false);
    let b = s.albums(b, &[], 0, HOME_ROW, false);
    let (a, b) = tokio::try_join!(a, b)?;
    Ok([a.0, b.0])
}

async fn load_lib(s: &Session, old: Option<&Lib>) -> Result<Lib> {
    let need = !s.server.native || old.is_none_or(|o| o.seen.is_empty());
    let starred = iced::futures::future::OptionFuture::from(need.then(|| s.starred()));
    let (playlists, seen, starred) = tokio::try_join!(s.playlists(), s.stars(), async {
        starred.await.transpose()
    })?;
    let mut lib = match old.filter(|o| !seen.is_empty() && o.seen == seen) {
        Some(same) => same.clone(),
        None => {
            let (artists, albums, mut songs) = match starred {
                Some(v) => v,
                None => s.starred().await?,
            };
            songs.sort_by(|a, b| b.starred_at.cmp(&a.starred_at));
            let songs = Arc::new(songs);
            Lib {
                artists,
                albums,
                songs,
                ..Default::default()
            }
        }
    };
    (lib.playlists, lib.seen) = (playlists, seen);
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
        if let Some((old, opt, index)) = saved.as_ref()
            && old.ptr_eq(&page)
            && matches(opt)
        {
            return index.clone();
        }
        let (opt, index) = build();
        saved.insert((page, opt, Arc::new(index))).2.clone()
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

    pub(crate) fn track_meta(&self, key: &str, songs: &[Song]) -> Option<Arc<TrackMeta>> {
        let k = either(key == "liked", "lib", key);
        let page = (!key.starts_with("artist:")).then(|| self.page(k))??;
        let slice = (songs.as_ptr() as usize, songs.len());
        let build = || (slice, track_meta_of(songs, key.starts_with("folder:")));
        Some(Self::page_index(
            page,
            &self.pages.track_meta,
            |s| *s == slice,
            build,
        ))
    }

    pub(crate) fn songs_of(&self, key: &str) -> Option<(Rows<'_, Song>, &str, &AnyData)> {
        if key == "liked" {
            let page = self.page("lib")?;
            let rows = Rows(&page.downcast_ref::<Lib>()?.songs, None);
            return Some((rows, "Liked Songs", page));
        }
        if let Some(id) = key.strip_prefix("artist:") {
            let page = self.page(&format!("top:{id}"))?;
            let rows = Rows(page.downcast_ref::<Vec<Song>>()?, None);
            return Some((rows, &self.find_artist(id)?.name, page));
        }
        let page = self.page(key)?;
        if let Some(order) = page.downcast_ref::<Vec<u32>>() {
            let songs = &self.catalog.as_ref()?.data.2;
            let ok = key.split(':').next() == Some("songs");
            return ok.then_some((Rows(songs, Some(order)), "Songs", page));
        }
        let (songs, name) = song_list(page)?;
        let order = self.playlist_rows(key).map(|r| r.as_slice());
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
            a.playlist_view.take_if(|v| v.route == key);
            if let Some(p) = a.pages.cache.get_mut(key).filter(|p| p.page.is::<T>()) {
                edit(unique(&mut p.page));
            }
        });
    }

    pub(crate) fn request(&mut self, key: &str, offset: usize) -> Effect {
        let fresh =
            |c: &CachedPage| c.is_fresh() && (key.starts_with("banner:") || !c.page.is::<String>());
        if offset == 0 && self.pages.cache.get(key).is_some_and(fresh) {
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
        let top = key.strip_prefix("top:").filter(|_| !s.server.native);
        let name = top.and_then(|id| self.artist_name(id));
        if let Some(id) = top
            && name.is_none()
            && !s.server.supports("topSongsByArtistId")
            && self.pages.is_loading(&format!("artist:{id}"))
        {
            self.pages.outdated.insert(key.into());
            return None;
        }
        let pending = format!("{key}#{offset}");
        self.pages.pending.insert(pending).then_some(())?;
        let partial = key == "home" && self.catalog.is_none() && self.pages.home_wait.is_some();
        if partial {
            self.pages.home_wait = Some(true);
        }
        if let Some(query) = key.strip_prefix("words:") {
            self.pages.stop_words();
            let active = Arc::downgrade(self.pages.words.insert(format!("{key}#{offset}").into()));
            let current = active.clone();
            let cat = self.catalog.as_ref();
            let cat = cat.map(|c| (c.data.clone(), c.songs_by_id.clone()));
            let data = cat.zip(self.lyrics_head());
            let (query, key) = (crate::api::fold(query), key.to_owned());
            let load = move || {
                let ((data, by_id), head) = data.context("The library index did not load.")?;
                let live = || active.strong_count() != 0;
                any(search_lyrics(&data, &by_id, &head, &query, live))
            };
            return self.perform(off(load), move |a, page| {
                current.upgrade()?;
                a.pages.words = None;
                a.page_loaded(key, offset, page.map_err(|e| e.to_string()))
            });
        }
        let pl = key.strip_prefix("playlist:").filter(|_| offset == 0);
        if let Some(p) = pl.and_then(|id| self.playlist(id)) {
            self.pages.asked.insert(key.into(), p.changed.clone());
        }
        let home = (key == "home").then(|| self.catalog.as_ref().map(Catalog::home));
        let rest = home.and_then(|h| h.or_else(|| partial.then(Default::default)));
        let lib = (key == "lib").then(|| self.pages.get(key)?.clone().downcast().ok());
        let lib = lib.flatten();
        let (s, full, key, sent) = (s.clone(), key.to_owned(), key.to_owned(), Instant::now());
        let load = async move {
            let (kind, arg) = full.split_once(':').unwrap_or((&full, ""));
            let sort = |default| either(arg.is_empty(), default, arg);
            let n = either(s.server.native, PAGE, usize::MAX);
            match kind {
                "home" => {
                    let a = home_pair(&s, "recent", "frequent", None);
                    let b = home_pair(&s, "newest", "random", rest);
                    let ([a, c], [b, d]) = tokio::try_join!(a, b)?;
                    any(Ok([a, b, c, d]))
                }
                "lib" => any(load_lib(&s, lib.as_deref()).await),
                "album" => any(s.album(arg).await),
                "artist" => {
                    let (artist, mut albums) = s.artist(arg).await?;
                    sort_releases(&mut albums);
                    any(Ok((artist, albums)))
                }
                "top" => any(s.top_songs(arg, name.as_deref()).await),
                "info" => any(s.artist_info(arg).await),
                "appears" => any(s.appears(arg).await),
                "banner" => {
                    let url = s.banner(arg).await.unwrap_or_default();
                    if !url.is_empty() {
                        let _ = s.cover(&url, LARGE).await;
                    }
                    any(Ok(url))
                }
                "playlist" => any(s.playlist(arg).await),
                "albums" => any(s.albums(sort("newest"), &[], offset, PAGE, true).await),
                "artists" => any(s.artists(offset, n).await),
                "songs" => any(s.songs(sort("name"), offset, Some(PAGE)).await),
                "genre" => any(s
                    .albums("newest", &[("genre", arg)], offset, PAGE, true)
                    .await),
                "genres" => any(s.genres().await),
                "folders" => any(s.indexes().await),
                "radio" => any(s.radios().await),
                "folder" => any(s.directory(arg).await),
                "lyrics" => any(s.lyrics(arg).await),
                "song" => any(s.song(arg).await),
                "search" => any(s.search(arg, SEARCH_HITS).await),
                "profile" => any(s.top().await),
                _ => anyhow::bail!("Unknown page: {full}"),
            }
        };
        self.perform(load, move |a, page| match page {
            Err(e) if is_expired(&e) => a.renew_session(key, sent),
            Ok(mut page) if partial => {
                let rest = a.catalog.as_ref().map(Catalog::home);
                let rest = rest.or_else(|| a.pages.home_rest.take());
                let old = || a.data::<Home>("home").map(|h| [h[1].clone(), h[3].clone()]);
                if let Some(rest) = rest.or_else(old) {
                    let h = unique::<Home>(&mut page);
                    [h[1], h[3]] = rest;
                }
                a.page_loaded(key, offset, Ok(page))
            }
            page => a.page_loaded(key, offset, page.map_err(|e| e.to_string())),
        })
    }

    pub(super) fn load_home_rest(&mut self) -> Effect {
        let sent = Instant::now();
        let load = |s: Session| async move { home_pair(&s, "newest", "random", None).await };
        self.ask(load, move |a, result| match result {
            Ok(_) if a.catalog.is_some() => None,
            Ok(rest) => {
                if a.data::<Home>("home").is_some() {
                    a.edit::<Home>("home", |h| [h[1], h[3]] = rest);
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
        self.data::<Vec<u32>>(&key).is_none().then_some(())?;
        if key.starts_with("search:") {
            let shown = self.route == key || self.finder_keys().any(|finder| finder == key);
            (self.catalog.is_none() && (shown || page.is_ok())).then_some(())?;
        }
        if offset == 0 && self.pages.outdated.remove(&key) {
            self.pages.asked.remove(&key);
            let gone = |id| self.playlist(id).is_none() && self.pages.cache.contains_key("lib");
            let skip = self.edits.playlists.contains_key(&key)
                || key.strip_prefix("playlist:").is_some_and(gone);
            return (!skip).then(|| self.refetch(&key))?;
        }
        let page = match page {
            Ok(page) => page,
            Err(error) => {
                let seed = self.pages.take_seed(&key);
                let ok = self.catalog.is_some() && !key.starts_with("playlist:");
                if let Some(seed) = seed.filter(|_| ok) {
                    self.pages
                        .cache
                        .insert(key.clone(), CachedPage::new(seed, true));
                }
                self.pages.asked.remove(&key);
                if let Some(id) = key.strip_prefix("artist:") {
                    self.pages.outdated.remove(&format!("top:{id}"));
                }
                let dialog = match &self.modal {
                    Some((id, modal::SONG)) => key.strip_prefix("song:") == Some(&**id),
                    Some((id, modal::ARTIST)) => key.strip_prefix("artist:") == Some(&**id),
                    _ => false,
                };
                let keep = self.pages.cache.contains_key(&key)
                    || key != self.page_key(&self.route) && !dialog;
                if keep {
                    return self.warn(error, "");
                }
                self.pages.put(key, Arc::new(error));
                return None;
            }
        };
        self.pages.last_warning = None;
        if let Some((playlist, songs)) = page.downcast_ref::<PlaylistPage>()
            && let Some(changed) = self.pages.asked.remove(&key)
        {
            let lists = self.pages.cache.entry("lists".into());
            let lists = lists.or_insert_with(|| CachedPage::new(Arc::new(Lists::new()), false));
            let ids = songs.iter().map(|s| s.id.clone()).collect();
            unique::<Lists>(&mut lists.page).insert(playlist.id.clone(), (changed, ids));
        }
        let seeded = self.pages.take_seed(&key).is_some();
        let estimated = !self.session.as_ref().is_some_and(|s| s.server.native);
        let old = self.pages.cache.get_mut(&key).map(|old| &mut old.page);
        let missing = old.is_none();
        let merged =
            old.and_then(|old| pager!(page, n => merge(old, n, offset, estimated, |r| &r.id)));
        (merged.is_some() || offset == 0).then_some(())?;
        let mut page = merged.unwrap_or(page);
        if let Some(id) = key.strip_prefix("artist:")
            && let Some(data) = Arc::get_mut(&mut page)
            && let Some((artist, _)) = data.downcast_mut::<ArtistPage>()
            && artist.music_brainz_id.is_empty()
            && let Some(known) = self.find_artist(id)
        {
            artist.music_brainz_id.clone_from(&known.music_brainz_id);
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
        let top = key
            .strip_prefix("artist:")
            .map(|id| format!("top:{id}"))
            .filter(|k| self.pages.outdated.remove(k))
            .and_then(|k| self.request(&k, 0));
        let shown = key == self.page_key(&self.route) || (self.route == "home" && key == "lib");
        self.covers.wait |= offset == 0 && !seeded && shown && missing;
        batch![lib.flatten(), banner, top, self.load_near()]
    }

    pub(super) fn trim_cache(&mut self) {
        let is_transient = |k: &String| k.starts_with("search:") || k.starts_with("words:");
        let transient = self.pages.cache.keys().filter(|k| is_transient(k)).count();
        if self.pages.cache.len() <= KEEP && transient <= KEEP_SEARCH {
            return;
        }
        let mut keep: HashSet<String> = self.page_keys().into_iter().collect();
        keep.extend(["lists", "devices", "disk", "songs:recent", "folders"].map(String::from));
        keep.extend(
            crate::pages::disc_keys(self)
                .into_iter()
                .chain(self.finder_keys()),
        );
        keep.extend(self.lead_artist().map(|id| format!("info:{id}")));
        keep.extend(self.current_song().map(|s| format!("lyrics:{}", s.id)));
        match &self.modal {
            Some((id, modal::SONG)) => _ = keep.insert(format!("song:{id}")),
            Some((id, modal::ARTIST)) => {
                keep.extend([format!("artist:{id}"), format!("info:{id}")])
            }
            _ => {}
        }
        let (cache, playlists) = (&mut self.pages.cache, &self.edits.playlists);
        for pass in 0..2 {
            let (have, cap) = either(pass == 0, (transient, KEEP_SEARCH), (cache.len(), KEEP));
            let excess = have.saturating_sub(cap);
            if excess == 0 {
                continue;
            }
            let free = |k: &String| {
                !keep.contains(k) && either(pass == 0, is_transient(k), !playlists.contains_key(k))
            };
            let unused = cache.iter().filter(|(k, _)| free(k));
            let mut evict: Vec<_> = unused.map(|(k, c)| (!c.stale, c.at, k.clone())).collect();
            if evict.len() > excess {
                evict.select_nth_unstable(excess);
                evict.truncate(excess);
            }
            evict
                .into_iter()
                .for_each(|(_, _, k)| drop(cache.remove(&k)));
        }
    }

    pub fn load_near(&mut self) -> Task<Message> {
        let key = self.page_key(&self.route).into_owned();
        let (offset, view) = self.scroll();
        let near = |rows: &usize| offset + view * 3.0 >= crate::pages::rows_end(self, *rows);
        let more = self.next_offset(&key).filter(near);
        let more = more.and_then(|n| self.request(&key, n));
        let disc = self.route.starts_with("discography:");
        let discs = disc.then(|| self.request_all(crate::pages::disc_keys(self)));
        Task::batch(more.into_iter().chain(discs))
    }

    pub(crate) fn page_key<'a>(&self, route: &'a str) -> std::borrow::Cow<'a, str> {
        match route {
            "settings" | "login" | "search" | "genres" => "genres".into(),
            "lyrics" if let Some(s) = self.current_song().filter(|s| s.url.is_empty()) => {
                format!("lyrics:{}", s.id).into()
            }
            "liked" | "lyrics" => "lib".into(),
            _ if let Some(id) = route.strip_prefix("discography:") => {
                format!("artist:{}", id.split_once(':').map_or(id, |x| x.0)).into()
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
}
