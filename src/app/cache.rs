use serde_json::value::RawValue;

use super::*;

pub const PAGE: usize = 100;
pub(super) const STALE: Duration = Duration::from_secs(300);
pub(super) const KEEP: usize = 64;
const SAVED_PAGES: usize = 40;

pub type AnyData = Arc<dyn Any + Send + Sync>;
pub type Home = [Vec<Album>; 4];
pub(super) type Page<T> = (Vec<T>, usize);
pub(super) type AlbumPage = (Album, Vec<Song>);
pub(super) type ArtistPage = (Artist, Vec<Album>);
pub(super) type PlaylistPage = (Playlist, Vec<Song>);
pub(super) type Cache = HashMap<String, (Instant, AnyData)>;
pub(crate) type DiscHeaders = (bool, Vec<(usize, usize)>);
pub(crate) type PageIndex<K, T> = RefCell<Option<(Weak<dyn Any + Send + Sync>, K, Arc<T>)>>;

#[derive(Default)]
pub(super) struct PlaylistView {
    route: String,
    find: Option<String>,
    sort: u8,
    page: usize,
    rows: Option<Arc<Vec<u32>>>,
}

fn unique<T: Clone + Send + Sync + 'static>(page: &mut AnyData) -> &mut T {
    if Arc::get_mut(page).is_none() {
        *page = Arc::new(page.downcast_ref::<T>().expect("page type").clone());
    }
    let page = Arc::get_mut(page).and_then(|page| page.downcast_mut());
    page.expect("unique page")
}

fn merge<T: Clone + Send + Sync + 'static>(
    old: &mut AnyData,
    (new, total): &Page<T>,
    offset: usize,
    same: impl Fn((&T, &T)) -> bool,
) -> Option<AnyData> {
    let (rows, old_total) = old.downcast_ref::<Page<T>>()?;
    let extends = match offset {
        0 => old_total == total && rows.len() > new.len() && rows.iter().zip(new).all(same),
        _ => rows.len() == offset,
    };
    if !extends {
        return None;
    }
    let (rows, old_total) = unique::<Page<T>>(old);
    if offset == 0 {
        rows[..new.len()].clone_from_slice(new);
    } else {
        rows.extend_from_slice(new);
    }
    let ended = new.is_empty() && offset > 0;
    *old_total = if ended { offset } else { *total };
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

macro_rules! stored {
    ($key:expr, $m:ident) => {
        match $key.split(':').next().unwrap_or_default() {
            "home" => $m!(Home),
            "lib" => $m!(Lib),
            "album" => $m!(AlbumPage),
            "playlist" => $m!(PlaylistPage),
            "artist" => $m!(ArtistPage),
            "top" => $m!(Vec<Song>),
            "info" => $m!(Info),
            "lists" => $m!(Lists),
            _ => None,
        }
    };
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Snapshot<T> {
    pub(super) server: String,
    #[serde(default)]
    pub(super) v: u32,
    #[serde(default)]
    pub(super) scan: String,
    pub(super) data: T,
}

pub(super) fn read_snapshot<T: serde::de::DeserializeOwned>(
    name: &str,
    server: &str,
) -> Option<Snapshot<T>> {
    let file = std::fs::File::open(crate::api::cache_dir(name)).ok()?;
    let mut file = flate2::read::DeflateDecoder::new(file);
    let mut raw = Vec::new();
    std::io::Read::read_to_end(&mut file, &mut raw).ok()?;
    let saved: Snapshot<T> = serde_json::from_slice(&raw).ok()?;
    (saved.server == server).then_some(saved)
}

pub(super) fn write_snapshot<T: serde::Serialize + Send + 'static>(
    name: &'static str,
    last: &'static Mutex<u64>,
    snapshot: Snapshot<T>,
) -> Task<Message> {
    use flate2::{Compression, write::DeflateEncoder};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let n = NEXT.fetch_add(1, Relaxed);
    let save = move || {
        let mut deflate = DeflateEncoder::new(Vec::new(), Compression::default());
        let mut writer = std::io::BufWriter::with_capacity(64 * 1024, &mut deflate);
        serde_json::to_writer(&mut writer, &snapshot)?;
        drop(snapshot);
        std::io::Write::flush(&mut writer)?;
        drop(writer);
        let bytes = deflate.finish()?;
        if name == "index" {
            crate::api::trim();
        }
        let mut last = last.lock().expect("cache save lock");
        if n > *last {
            config::write(&crate::api::cache_dir(name), &bytes, false)?;
            *last = n;
        }
        anyhow::Ok(())
    };
    blocking("Could not save the cache. ", save)
}

struct Pages(Cache);

impl serde::Serialize for Pages {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut pages: Vec<_> = self.0.iter().collect();
        pages.sort_unstable_by_key(|(key, (loaded, _))| {
            let first = matches!(key.as_str(), "home" | "lib" | "lists");
            (!first, std::cmp::Reverse(*loaded))
        });
        let mut map = s.serialize_map(None)?;
        let mut saved = 0;
        for (key, (_, page)) in pages {
            macro_rules! write {
                ($t:ty) => {
                    page.downcast_ref::<$t>()
                        .map(|page| map.serialize_entry(key, page))
                };
            }
            if let Some(result) = stored!(key, write) {
                result?;
                saved += 1;
            }
            if saved == SAVED_PAGES {
                break;
            }
        }
        map.end()
    }
}

pub(super) fn load_pages(server: &str) -> Cache {
    let Some(saved) = read_snapshot::<HashMap<String, Box<RawValue>>>("data", server) else {
        return Cache::new();
    };
    let now = Instant::now();
    let pages = saved.data.into_iter().filter_map(|(key, raw)| {
        macro_rules! read {
            ($t:ty) => {
                serde_json::from_str::<$t>(raw.get())
                    .ok()
                    .map(|page| Arc::new(page) as AnyData)
            };
        }
        let mut page = stored!(key, read)?;
        drop(raw);
        let data = Arc::get_mut(&mut page).expect("new cache entry");
        if let Some(lib) = data.downcast_mut::<Lib>() {
            Arc::make_mut(&mut lib.songs).shrink_to_fit();
        } else if let Some((_, songs)) = data.downcast_mut::<PlaylistPage>() {
            songs.shrink_to_fit();
        } else if let Some((_, songs)) = data.downcast_mut::<AlbumPage>() {
            songs.shrink_to_fit();
        } else if let Some((_, albums)) = data.downcast_mut::<ArtistPage>() {
            albums.shrink_to_fit();
            sort_releases(albums);
        }
        Some((key, (now, page)))
    });
    crate::api::POOL.sync_scope(Default::default(), || pages.collect())
}

async fn fetch(
    s: Session,
    key: String,
    offset: usize,
    old: Option<AnyData>,
    artist: Option<Arc<str>>,
) -> anyhow::Result<AnyData> {
    let (kind, arg) = key.split_once(':').unwrap_or((&key, ""));
    let sort = |default: &'static str| if arg.is_empty() { default } else { arg };
    Ok(match kind {
        "home" => {
            let old = old.as_ref().and_then(|old| old.downcast_ref::<Home>());
            let list = async |sort| anyhow::Ok(s.album_page(sort, &[], 0, 12, false).await?.0);
            let indexed = async |i: usize, sort| match old {
                Some(home) => Ok(home[i].clone()),
                None => list(sort).await,
            };
            let (recent, frequent) = (list("recent"), list("frequent"));
            let (newest, random) = (indexed(1, "newest"), indexed(3, "random"));
            let home = tokio::try_join!(recent, newest, frequent, random)?;
            Arc::new(Home::from(home))
        }
        "lib" => {
            let seen = async {
                match s.server.native {
                    true => s.stars().await,
                    false => Ok(Vec::new()),
                }
            };
            let (playlists, seen) = tokio::try_join!(s.playlists(), seen)?;
            let old = old.as_ref().and_then(|old| old.downcast_ref::<Lib>());
            let (artists, albums, songs) = match old {
                Some(old) if !seen.is_empty() && old.seen == seen => {
                    (old.artists.clone(), old.albums.clone(), old.songs.clone())
                }
                _ => {
                    let (artists, albums, mut songs) = s.starred().await?;
                    songs.sort_by(|a, b| b.starred_at.cmp(&a.starred_at));
                    (artists, albums, Arc::new(songs))
                }
            };
            Arc::new(Lib {
                playlists,
                artists,
                albums,
                songs,
                duration: OnceLock::new(),
                seen,
            })
        }
        "album" => Arc::new(s.album(arg).await?),
        "artist" => {
            let (artist, mut albums) = s.artist(arg).await?;
            sort_releases(&mut albums);
            Arc::new((artist, albums))
        }
        "top" => Arc::new(s.artist_top(arg, artist.as_deref()).await?),
        "info" => Arc::new(s.artist_info(arg).await?),
        "appears" => Arc::new(s.appears(arg).await?),
        "banner" => {
            let url = s.banner(arg).await.unwrap_or_default();
            if !url.is_empty() {
                let _ = s.cover(&url, 640).await;
            }
            Arc::new(url)
        }
        "playlist" => Arc::new(s.playlist(arg).await?),
        "albums" => Arc::new(s.albums(sort("newest"), &[], offset, PAGE).await?),
        "artists" => {
            let n = if s.server.native { PAGE } else { usize::MAX };
            Arc::new(s.artists(offset, n).await?)
        }
        "songs" => Arc::new(s.songs(sort("name"), offset, PAGE).await?),
        "genre" => Arc::new(s.albums("newest", &[("genre", arg)], offset, PAGE).await?),
        "genres" => Arc::new(s.genres().await?),
        "folders" => Arc::new(s.indexes().await?),
        "radio" => Arc::new(s.radios().await?),
        "folder" => Arc::new(s.directory(arg).await?),
        "lyrics" => Arc::new(s.lyrics(arg).await?),
        "song" => Arc::new(s.song(arg).await?),
        "search" => Arc::new(s.search(arg, 20).await?),
        "profile" => Arc::new(s.top().await?),
        _ => anyhow::bail!("unknown key {key}"),
    })
}

pub(super) fn song_list(page: &AnyData) -> Option<(&[Song], &str)> {
    list_in! { page;
        AlbumPage, (album, songs) => (songs, &album.name);
        PlaylistPage, (playlist, songs) => (songs, &playlist.name);
        Page<Song>, (songs, _) => (songs, "Songs");
        Trio, (_, _, songs) => (songs, "Search");
        (String, Vec<Song>), (name, songs) => (songs, name);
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
        let cached = self.cache.get(key).map(|(_, page)| page);
        cached.or_else(|| self.seeds.get(key))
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
        if !key.starts_with("album:") {
            return None;
        }
        let page = self.page(key)?;
        let songs = &page.downcast_ref::<AlbumPage>()?.1;
        let build = || {
            let mut headers = Vec::new();
            for (i, pair) in (1..).zip(songs.windows(2)) {
                if pair[0].disc != pair[1].disc {
                    if headers.is_empty() {
                        headers.push((0, 0));
                    }
                    headers.push((i + headers.len(), i));
                }
            }
            ((), (songs.iter().all(|s| s.track > 0), headers))
        };
        Some(Self::page_index(page, &self.headers, |()| true, build))
    }

    pub(crate) fn songs_of(&self, key: &str) -> Option<(Rows<'_, Song>, &str)> {
        if key == "liked" {
            return Some((Rows(&self.data::<Lib>("lib")?.songs, None), "Liked Songs"));
        }
        if let Some(id) = key.strip_prefix("artist:") {
            let top = self.data::<Vec<Song>>(&format!("top:{id}"))?;
            return Some((Rows(top, None), &self.find_artist(id)?.name));
        }
        if key.split(':').next() == Some("songs") {
            return Some((self.listed(key, |t| &t.2)?, "Songs"));
        }
        let (songs, name) = song_list(&self.cache.get(key)?.1)?;
        let rows = self.playlist_rows(key).map(|rows| rows.as_slice());
        Some((Rows(songs, rows), name))
    }

    pub(crate) fn listed<T: 'static>(
        &self,
        key: &str,
        all: fn(&Trio) -> &Vec<T>,
    ) -> Option<Rows<'_, T>> {
        match self.data::<Vec<u32>>(key) {
            Some(order) => Some(Rows(all(&self.catalog.as_ref()?.data), Some(order))),
            None => Some(Rows(&self.data::<Page<T>>(key)?.0, None)),
        }
    }

    pub(super) fn partial(&self, key: &str) -> bool {
        let page = self.data::<Page<Song>>(key);
        page.is_some_and(|(songs, total)| songs.len() < *total)
    }

    pub(super) fn next_offset(&self, key: &str) -> Option<usize> {
        let page = &self.cache.get(key)?.1;
        pager!(page, p => (p.0.len() < p.1).then_some(p.0.len()))
    }

    pub(super) fn edit<T: Clone + Send + Sync + 'static>(
        &mut self,
        key: &str,
        edit: impl FnOnce(&mut T),
    ) {
        if key == "lib" {
            self.sidebar.take();
        }
        if self.pl_view.route == key {
            self.pl_view.page = 0;
        }
        if let Some((_, page)) = self.cache.get_mut(key)
            && page.is::<T>()
        {
            edit(unique(page));
        }
    }

    pub(crate) fn request(&mut self, key: &str, offset: usize) -> Effect {
        if offset == 0
            && !self.stale.contains(key)
            && let Some((loaded, page)) = self.cache.get(key)
            && loaded.elapsed() < STALE
            && (key.starts_with("banner:") || !page.is::<String>())
        {
            return None;
        }
        if key == "lib" && self.writes > 0 {
            self.asked.insert(key.into(), None);
            return None;
        }
        if let Some(edit) = self.dirty.get_mut(key) {
            edit.reload = true;
            return None;
        }
        if offset == 0
            && indexed(key)
            && let Some(page) = self.local(key)
        {
            self.stale.remove(key);
            self.seeds.remove(key);
            self.cache.insert(key.into(), (Instant::now(), page));
            return None;
        }
        if key == "home"
            && let Some(wanted) = &mut self.home_wait
        {
            *wanted = true;
            return None;
        }
        let native = self.session.as_ref().map(|s| s.server.native)?;
        if !self.pending.insert(format!("{key}#{offset}")) {
            return None;
        }
        if offset == 0
            && let Some(id) = key.strip_prefix("playlist:")
            && let Some(p) = self.playlist(id)
        {
            self.asked.insert(key.into(), Some(p.changed.clone()));
        }
        let old = match key {
            "lib" => self.cache.get(key).map(|(_, page)| page.clone()),
            "home" => self.catalog.as_ref().map(|c| {
                let top = |key| {
                    let order = c.order(key).expect("album order");
                    let albums = order.iter().map(|&i| &c.data.1[i as usize]);
                    albums.take(12).cloned().collect::<Vec<_>>()
                };
                Arc::new([vec![], top("albums:newest"), vec![], top("albums:random")]) as AnyData
            }),
            _ => None,
        };
        let artist = key.strip_prefix("top:").filter(|_| !native);
        let artist = artist.and_then(|id| self.find_artist(id));
        let artist = artist.map(|a| a.name.clone());
        let (wanted, key) = (key.to_string(), key.to_string());
        let load = move |s| fetch(s, wanted, offset, old, artist);
        self.ask(load, move |a, page| match page {
            Err(e) if is_expired(&e) => a.renew_session(key),
            page => a.page_loaded(key, offset, page.map_err(|e| e.to_string())),
        })
    }

    pub(super) fn request_all(&mut self, keys: impl IntoIterator<Item = String>) -> Task<Message> {
        Task::batch(keys.into_iter().filter_map(|key| self.request(&key, 0)))
    }

    pub(super) fn page_loaded(
        &mut self,
        key: String,
        offset: usize,
        result: Result<AnyData, String>,
    ) -> Effect {
        self.pending.remove(&format!("{key}#{offset}"));
        if self.data::<Vec<u32>>(&key).is_some() {
            return None;
        }
        if let Some(query) = key.strip_prefix("search:") {
            let mut finders = self.pl_more.iter().chain(&self.quick);
            let shown = self.route == key || finders.any(|text| text.trim() == query);
            if self.catalog.is_some() || !shown && result.is_err() {
                return None;
            }
        }
        if offset == 0 && self.asked.get(&key) == Some(&None) {
            self.asked.remove(&key);
            if self.dirty.contains_key(&key) {
                return None;
            }
            self.stale.insert(key.clone());
            return self.request(&key, 0);
        }
        match result {
            Ok(page) => self.store_page(key, offset, page),
            Err(e) => self.load_failed(key, e),
        }
    }

    fn load_failed(&mut self, key: String, error: String) -> Effect {
        if self.shot.is_some() {
            eprintln!("LOAD-ERR {key} {error}");
        }
        let seed = self.seeds.remove(&key);
        if let Some(seed) = seed
            && self.catalog.is_some()
            && !key.starts_with("playlist:")
        {
            self.cache.insert(key.clone(), (Instant::now(), seed));
            self.stale.insert(key.clone());
        }
        self.asked.remove(&key);
        if self.cache.contains_key(&key) || key != self.key_of(&self.route) {
            return self.warn(error.clone(), &error);
        }
        self.cache.insert(key, (Instant::now(), Arc::new(error)));
        None
    }

    fn store_page(&mut self, key: String, offset: usize, page: AnyData) -> Effect {
        self.told = None;
        self.stale.remove(&key);
        if let Some((playlist, songs)) = page.downcast_ref::<PlaylistPage>()
            && let Some(changed) = self.asked.remove(&key).flatten()
        {
            let lists = self.cache.entry("lists".into());
            let (_, lists) = lists.or_insert_with(|| (Instant::now(), Arc::new(Lists::new())));
            let ids = songs.iter().map(|s| s.id.clone()).collect();
            unique::<Lists>(lists).insert(playlist.id.clone(), (changed, ids));
        }
        let artist = key.strip_prefix("artist:");
        let artist = artist.and_then(|id| self.find_artist(id));
        let music_brainz_id = artist.map(|a| a.music_brainz_id.clone());
        let seeded = self.seeds.remove(&key).is_some();
        let old = self.cache.get_mut(&key).map(|(_, page)| page);
        let missing = old.is_none();
        let merged =
            old.and_then(|old| pager!(page, new => merge(old, new, offset, |(a, b)| a.id == b.id)));
        let mut page = match merged {
            Some(page) => page,
            None if offset == 0 => page,
            None => return None,
        };
        if let Some(id) = music_brainz_id
            && let Some(data) = Arc::get_mut(&mut page)
            && let Some((artist, _)) = data.downcast_mut::<ArtistPage>()
            && artist.music_brainz_id.is_empty()
        {
            artist.music_brainz_id = id;
        }
        let artist = page.downcast_ref::<ArtistPage>();
        let banner = artist
            .filter(|_| key.starts_with("artist:") && self.cfg.settings.banners)
            .map(|(artist, _)| artist.banner_key());
        self.cache.insert(key.clone(), (Instant::now(), page));
        let (mut index, mut pages) = (None, None);
        if key == "lib" {
            if self.catalog.is_some() {
                self.starred.clear();
                self.other_stars = Default::default();
            }
            let old = self.catalog_at.is_some_and(|t| t.elapsed() > STALE);
            index = old.then(|| self.check_index()).flatten();
            pages = Some(self.refresh_pages(false));
        }
        let banner = banner.and_then(|banner| self.request(&banner, 0));
        let shot = shot_key(self.shot.as_deref());
        let shot = shot.is_some_and(|shot| shot == key || shot == "liked" && key == "lib");
        let shot = shot.then(|| self.apply_shot_setup()).flatten();
        let shown = key == self.key_of(&self.route) || (self.route == "home" && key == "lib");
        self.covers.wait |= offset == 0 && !seeded && shown && missing;
        batch![index, pages, banner, shot, self.disc_load()]
    }

    pub(super) fn trim_cache(&mut self) {
        if self.cache.len() <= KEEP {
            return;
        }
        let mut keep = self.page_keys();
        keep.extend(["lists", "devices", "disk", "songs:recent"].map(String::from));
        keep.extend(crate::pages::disc_keys(self));
        keep.extend(self.lead_artist().map(|id| format!("info:{id}")));
        keep.extend(self.current_song().map(|s| format!("lyrics:{}", s.id)));
        let finders = self.pl_more.iter().chain(&self.quick);
        keep.extend(finders.map(|text| format!("search:{}", text.trim())));
        while self.cache.len() > KEEP {
            let free = |key| !keep.contains(key) && !self.dirty.contains_key(key);
            let unused = self.cache.iter().filter(|(key, _)| free(key));
            let oldest = unused
                .min_by_key(|(key, (loaded, _))| (!self.stale.contains(*key), *loaded, *key))
                .map(|(key, _)| key.clone());
            let Some(key) = oldest else { break };
            self.cache.remove(&key);
            self.stale.remove(&key);
        }
    }

    pub(super) fn save_pages(&self) -> Effect {
        let s = self.session.as_ref()?;
        static LAST: Mutex<u64> = Mutex::new(0);
        let pages = Snapshot {
            server: s.server.id.clone(),
            v: 0,
            scan: String::new(),
            data: Pages(self.cache.clone()),
        };
        Some(write_snapshot("data", &LAST, pages))
    }

    pub(super) fn disk(&self, cover_limit: Option<u64>) -> Task<Message> {
        let dir = crate::api::cache_dir("");
        let scan = move || {
            if let Some(limit) = cover_limit {
                crate::api::prune(&dir.join("covers"), limit);
            }
            let files = crate::api::cache_files(&dir);
            files.iter().map(|file| file.2).sum::<u64>()
        };
        Task::perform(off(scan), |bytes| {
            Message::Loaded("disk".into(), 0, Ok(Arc::new(bytes)))
        })
    }

    pub fn disc_load(&mut self) -> Task<Message> {
        self.request_all(crate::pages::disc_keys(self))
    }

    pub fn key_of(&self, route: &str) -> String {
        if let Some(artist) = route.strip_prefix("discography:") {
            return format!("artist:{}", artist.split(':').next().unwrap_or(artist));
        }
        match (route, self.current_song()) {
            ("settings" | "login" | "search" | "genres", _) => "genres".into(),
            ("lyrics", Some(s)) if s.url.is_empty() => format!("lyrics:{}", s.id),
            ("lyrics" | "liked", _) => "lib".into(),
            _ => route.into(),
        }
    }

    pub(super) fn page_keys(&self) -> Vec<String> {
        let mut keys = vec![self.key_of(&self.route)];
        if keys[0] != "lib" {
            keys.push("lib".into());
        }
        if let Some(id) = self.route.strip_prefix("artist:") {
            keys.extend(["top", "info", "appears"].map(|kind| format!("{kind}:{id}")));
            let artist = self.find_artist(id).filter(|_| self.cfg.settings.banners);
            keys.extend(artist.map(Artist::banner_key));
        }
        keys
    }

    pub fn retry(&mut self) -> Effect {
        let key = self.key_of(&self.route);
        self.cache.remove(&key);
        self.request(&key, 0)
    }

    pub(super) fn playlist_rows(&self, key: &str) -> Option<&Arc<Vec<u32>>> {
        let rows = self.pl_view.rows.as_ref();
        rows.filter(|_| self.pl_view.route == key)
    }

    pub(super) fn server_row(&self, key: &str, row: usize) -> usize {
        self.playlist_rows(key).map_or(row, |v| v[row] as usize)
    }

    pub(super) fn update_playlist_view(&mut self) {
        let page = self.cache.get(&self.route);
        let page = page.map_or(0, |(_, page)| Arc::as_ptr(page).cast::<()>() as usize);
        let view = &self.pl_view;
        let same_route = view.route == self.route;
        let same_order = view.find == self.pl_find && view.sort == self.pl_sort;
        if same_route && same_order && view.page == page {
            return;
        }
        let playlist = self.route.starts_with("playlist:");
        if same_route && (!same_order || playlist) && self.selected(&self.route) {
            self.deselect();
        }
        let rows = playlist.then(|| self.sort_playlist()).flatten();
        self.pl_view = PlaylistView {
            route: self.route.clone(),
            find: self.pl_find.clone(),
            sort: self.pl_sort,
            page,
            rows: rows.map(Arc::new),
        };
    }

    fn sort_playlist(&self) -> Option<Vec<u32>> {
        let query = self.pl_find.as_deref().unwrap_or("").to_lowercase();
        if query.is_empty() && self.pl_sort == 0 {
            return None;
        }
        let songs = &self.data::<PlaylistPage>(&self.route)?.1;
        let song = |i: u32| &songs[i as usize];
        let mut rows = range(songs.len());
        rows.retain(|&i| {
            let s = song(i);
            let mut texts = [&*s.title, &s.artist, &s.album].into_iter();
            texts.any(|text| contains(text, &query))
        });
        match self.pl_sort & 15 {
            1 => rows.sort_by_cached_key(|&i| song(i).title.to_lowercase()),
            2 => rows.sort_by_cached_key(|&i| song(i).artist.to_lowercase()),
            3 => rows.sort_by_cached_key(|&i| song(i).album.to_lowercase()),
            4 => rows.sort_by_key(|&i| &song(i).created),
            5 => rows.sort_by_key(|&i| song(i).year),
            6 => rows.sort_by_key(|&i| (song(i).duration * 1000.0) as u32),
            _ => {}
        }
        if self.pl_sort & 16 != 0 {
            rows.reverse();
        }
        Some(rows)
    }
}
