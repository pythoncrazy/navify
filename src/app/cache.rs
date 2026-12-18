use anyhow::Context;
use serde_json::value::RawValue;

use crate::api::Data;

use super::*;

pub const PAGE: usize = 100;
pub(super) const STALE: Duration = Duration::from_secs(300);
pub(super) const KEEP: usize = 64;
const SAVED_PAGES: usize = 40;

pub type AnyData = Arc<dyn Any + Send + Sync>;
pub(super) type PageResult = Result<AnyData, String>;
pub type Home = [Vec<Album>; 4];
pub(super) type Page<T> = (Vec<T>, usize);
pub(crate) type AlbumPage = (Album, Vec<Song>);
pub(crate) type ArtistPage = (Artist, Vec<Album>);
pub(crate) type PlaylistPage = (Playlist, Vec<Song>);
pub(crate) type LyricHits = (String, Vec<Song>, Vec<LyricHit>);
pub(crate) type LyricHit = (Option<f32>, usize, Vec<(String, bool)>);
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
    let guess = estimated && *total == new.len() + 1 && old_total > total;
    let extends = match offset {
        0 => {
            (old_total == total || guess)
                && rows.len() > new.len()
                && rows.iter().zip(new).all(|(old, new)| id(old) == id(new))
        }
        _ => rows.len() == offset,
    };
    if !extends {
        return None;
    }
    let seen: HashSet<&Id> = rows.iter().filter(|_| offset > 0).map(&id).collect();
    let fresh: Vec<T> = new
        .iter()
        .filter(|n| !seen.contains(&id(n)))
        .cloned()
        .collect();
    let (rows, old_total) = unique::<Page<T>>(old);
    let end = either(offset == 0, new.len(), offset);
    let ended = fresh.is_empty() && offset > 0;
    rows.splice(offset..end, fresh);
    *old_total = match (ended, offset) {
        (true, _) => offset,
        (_, 0) => (*old_total).max(*total),
        _ => *total,
    };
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
            "lyrics" => $m!(Vec<crate::api::Lyrics>),
            _ => None,
        }
    };
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Snapshot<T> {
    server: String,
    #[serde(default)]
    v: u32,
    #[serde(default)]
    pub(super) scan: String,
    pub(super) data: T,
}

pub(super) fn read_snapshot<T: Data>(name: &str, server: &str, v: u32) -> Option<Snapshot<T>> {
    let file = std::fs::File::open(crate::api::cache_dir(name)).ok()?;
    let mut raw = Vec::new();
    std::io::Read::read_to_end(&mut flate2::read::DeflateDecoder::new(file), &mut raw).ok()?;
    let saved: Snapshot<T> = serde_json::from_slice(&raw).ok()?;
    (saved.server == server && saved.v == v).then_some(saved)
}

pub(super) fn saved_pages(cache: Cache) -> HashMap<String, Box<RawValue>> {
    let mut pages: Vec<_> = cache.into_iter().collect();
    pages.sort_unstable_by_key(|(key, (loaded, _))| {
        let first = matches!(key.as_str(), "home" | "lib" | "lists");
        (!first, std::cmp::Reverse(*loaded))
    });
    let pages = pages.into_iter().filter_map(|(key, (_, page))| {
        macro_rules! write {
            ($t:ty) => {
                Some(serde_json::value::to_raw_value(page.downcast_ref::<$t>()?))
            };
        }
        let page = stored!(key, write)?.expect("a page has a JSON form");
        Some((key, page))
    });
    pages.take(SAVED_PAGES).collect()
}

pub(super) fn load_pages(server: &str) -> Option<Cache> {
    let saved = read_snapshot::<HashMap<String, Box<RawValue>>>("data", server, 0)?;
    let now = Instant::now();
    let pages = saved.data.into_iter().filter_map(|(key, raw)| {
        macro_rules! read {
            ($t:ty) => {
                Some(Arc::new(serde_json::from_str::<$t>(raw.get()).ok()?) as AnyData)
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
        }
        Some((key, (now, page)))
    });
    Some(crate::api::POOL.sync_scope(Default::default(), || pages.collect()))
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
            let list = async |sort| anyhow::Ok(s.albums(sort, &[], 0, 12, false).await?.0);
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
            let (playlists, seen) = tokio::try_join!(s.playlists(), s.stars())?;
            let old = old.as_ref().and_then(|old| old.downcast_ref::<Lib>());
            let mut lib = match old {
                Some(old) if !seen.is_empty() && old.seen == seen => old.clone(),
                _ => {
                    let (artists, albums, mut songs) = s.starred().await?;
                    songs.sort_by(|a, b| b.starred_at.cmp(&a.starred_at));
                    Lib {
                        artists,
                        albums,
                        songs: Arc::new(songs),
                        ..Default::default()
                    }
                }
            };
            (lib.playlists, lib.seen) = (playlists, seen);
            Arc::new(lib)
        }
        "album" => Arc::new(s.album(arg).await?),
        "artist" => {
            let (artist, mut albums) = s.artist(arg).await?;
            sort_releases(&mut albums);
            Arc::new((artist, albums))
        }
        "top" => Arc::new(s.top_songs(arg, artist.as_deref()).await?),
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
        "albums" => Arc::new(s.albums(sort("newest"), &[], offset, PAGE, true).await?),
        "artists" => {
            let n = if s.server.native { PAGE } else { usize::MAX };
            Arc::new(s.artists(offset, n).await?)
        }
        "songs" => Arc::new(s.songs(sort("name"), offset, Some(PAGE)).await?),
        "genre" => Arc::new(
            s.albums("newest", &[("genre", arg)], offset, PAGE, true)
                .await?,
        ),
        "genres" => Arc::new(s.genres().await?),
        "folders" => Arc::new(s.indexes().await?),
        "radio" => Arc::new(s.radios().await?),
        "folder" => Arc::new(s.directory(arg).await?),
        "lyrics" => Arc::new(s.lyrics(arg).await?),
        "song" => Arc::new(s.song(arg).await?),
        "search" => Arc::new(s.search(arg, 20).await?),
        "words" => {
            let old = old.and_then(|old| old.downcast::<(Arc<Trio>, String)>().ok());
            let (data, head) =
                Arc::unwrap_or_clone(old.context("The library index did not load.")?);
            let (path, query) = (crate::api::cache_dir("lyrics"), crate::api::fold(arg));
            let words: Vec<String> = query.split(' ').map(String::from).collect();
            let find = move || -> anyhow::Result<LyricHits> {
                use std::io::{BufRead, Read, Seek, SeekFrom};
                let has = |text: &str| words.iter().filter(|w| text.contains(w.as_str())).count();
                let file = std::fs::File::open(&path).context("The lyrics are not ready.")?;
                let mut file = std::io::BufReader::new(file);
                let (mut buf, mut at) = (Vec::new(), 0);
                let mut hits = HashMap::new();
                while file.read_until(b'\n', &mut buf)? > 0 {
                    let start = at;
                    at += buf.len() as u64;
                    let mut parts = buf.splitn(3, |&b| b == b'\t');
                    match (start, parts.next(), parts.next()) {
                        (0, ..) => anyhow::ensure!(
                            buf.strip_suffix(b"\n").unwrap_or(&buf) == head.as_bytes(),
                            "The lyrics are not ready."
                        ),
                        (_, Some(id), Some(text)) => {
                            let text = std::str::from_utf8(text)?;
                            if has(text) == words.len() {
                                let id = std::str::from_utf8(id)?.to_owned();
                                hits.insert(id, (text.contains(&query), start, buf.len()));
                            }
                        }
                        _ => anyhow::bail!("A bad lyrics file"),
                    }
                    buf.clear();
                }
                let found = data.2.iter().filter(|s| hits.contains_key(&*s.id));
                let mut found: Vec<Song> = found.cloned().collect();
                found.sort_by_key(|s| (!hits[&*s.id].0, std::cmp::Reverse(s.play_count)));
                found.truncate(50);
                let mut shown = Vec::new();
                for song in &found {
                    let (_, start, len) = hits[&*song.id];
                    file.seek(SeekFrom::Start(start))?;
                    buf.resize(len, 0);
                    file.read_exact(&mut buf)?;
                    let text = std::str::from_utf8(&buf)?.trim_end();
                    let lines = text.splitn(3, '\t').nth(2).context("A bad lyrics file")?;
                    let lines = lines.split('\x1f').map(|line| line.split_once('\x1e'));
                    let lines: Vec<_> = lines.map(Option::unwrap_or_default).collect();
                    let spans =
                        (1..=2).flat_map(|n| lines.windows(n).enumerate().map(move |w| (n, w)));
                    let join = |w: &[(&str, &str)], gap| {
                        w.iter().map(|l| l.1).collect::<Vec<_>>().join(gap)
                    };
                    let score = |n: usize, w: &[(&str, &str)]| {
                        let text = crate::api::fold(&join(w, " "));
                        (text.contains(&query), has(&text), 2 - n)
                    };
                    let best = spans.rev().max_by_key(|&(n, (_, w))| score(n, w));
                    let (first, best) = best.map(|(_, w)| w).unwrap_or_default();
                    let fold = |n: usize| lines.get(n).map(|l| crate::api::fold(l.1));
                    let nth = (0..first).filter(|&n| fold(n) == fold(first)).count();
                    let text = join(best, " / ");
                    let ms = best.first().and_then(|l| l.0.parse::<f32>().ok());
                    let line: Vec<&str> = text.split(' ').collect();
                    let folds: Vec<String> = line.iter().map(|w| crate::api::fold(w)).collect();
                    let joined = |r: std::ops::RangeInclusive<usize>| {
                        let folds = folds[r].iter().filter(|f| !f.is_empty());
                        folds.map(String::as_str).collect::<Vec<_>>().join(" ")
                    };
                    let mut marks = vec![false; line.len()];
                    for start in 0..line.len() {
                        let end = (start..line.len()).find(|&j| joined(start..=j).contains(&query));
                        if let Some(end) = end.filter(|&j| !joined(start + 1..=j).contains(&query))
                        {
                            marks[start..=end].fill(true);
                        }
                    }
                    if !marks.contains(&true) {
                        let starts = |f: &String| words.iter().any(|w| f.starts_with(w.as_str()));
                        marks = folds.iter().map(|f| !f.is_empty() && starts(f)).collect();
                    }
                    let marked = line.into_iter().map(String::from).zip(marks).collect();
                    shown.push((ms.map(|ms| ms / 1000.0), nth, marked));
                }
                Ok(("Lyrics".to_string(), found, shown))
            };
            Arc::new(off(find).await?)
        }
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
        LyricHits, (name, songs, _) => (songs, name);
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
        let page = self.page(key)?;
        let songs = &page.downcast_ref::<AlbumPage>()?.1;
        let build = || {
            let starts = (1..songs.len()).filter(|&i| songs[i - 1].disc != songs[i].disc);
            let discs = std::iter::once(0).chain(starts).enumerate();
            let mut headers: Vec<_> = discs.map(|(n, first)| (first + n, first)).collect();
            if headers.len() == 1 {
                headers.clear();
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
        let (songs, name) = song_list(self.page(key)?)?;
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

    pub(super) fn next_offset(&self, key: &str) -> Option<usize> {
        let page = &self.cache.get(key)?.1;
        pager!(page, p => (p.0.len() < p.1).then_some(p.0.len()))
    }

    pub(super) fn edit<T: Shared>(&mut self, key: &str, edit: impl FnOnce(&mut T)) {
        self.sidebar.borrow_mut().take_if(|_| key == "lib");
        if self.playlist_view.route == key {
            self.playlist_view.page = 0;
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
            _ if key.starts_with("words:") => {
                let data = self.catalog.as_ref().map(|c| c.data.clone());
                data.zip(self.lyrics_head())
                    .map(|page| Arc::new(page) as AnyData)
            }
            _ => None,
        };
        let name = |id| Some(self.find_artist(id)?.name.clone());
        let artist = key.strip_prefix("top:").filter(|_| !native).and_then(name);
        let (wanted, key, sent) = (key.to_string(), key.to_string(), Instant::now());
        let load = move |s| fetch(s, wanted, offset, old, artist);
        self.ask(load, move |a, page| match page {
            Err(e) if is_expired(&e) => a.renew_session(key, sent),
            page => a.page_loaded(key, offset, page.map_err(|e| e.to_string())),
        })
    }

    pub(super) fn request_all(&mut self, keys: impl IntoIterator<Item = String>) -> Task<Message> {
        Task::batch(keys.into_iter().filter_map(|key| self.request(&key, 0)))
    }

    pub(super) fn page_loaded(&mut self, key: String, offset: usize, page: PageResult) -> Effect {
        self.pending.remove(&format!("{key}#{offset}"));
        if self.data::<Vec<u32>>(&key).is_some() {
            return None;
        }
        if key.starts_with("search:") {
            let shown = self.route == key || self.finder_keys().any(|finder| finder == key);
            if self.catalog.is_some() || !shown && page.is_err() {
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
        let error = match page {
            Ok(page) => return self.store_page(key, offset, page),
            Err(error) => error,
        };
        if let Some(seed) = self.seeds.remove(&key)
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
        self.last_warning = None;
        self.stale.remove(&key);
        if let Some((playlist, songs)) = page.downcast_ref::<PlaylistPage>()
            && let Some(changed) = self.asked.remove(&key).flatten()
        {
            let lists = self.cache.entry("lists".into());
            let (_, lists) = lists.or_insert_with(|| (Instant::now(), Arc::new(Lists::new())));
            let ids = songs.iter().map(|s| s.id.clone()).collect();
            unique::<Lists>(lists).insert(playlist.id.clone(), (changed, ids));
        }
        let known = |id| Some(self.find_artist(id)?.music_brainz_id.clone());
        let music_brainz_id = key.strip_prefix("artist:").and_then(known);
        let seeded = self.seeds.remove(&key).is_some();
        let estimated = !self.session.as_ref().is_some_and(|s| s.server.native);
        let old = self.cache.get_mut(&key).map(|(_, page)| page);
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
        let banner = self.banner_of(&key).and_then(|key| self.request(&key, 0));
        let shown = key == self.key_of(&self.route) || (self.route == "home" && key == "lib");
        self.covers.wait |= offset == 0 && !seeded && shown && missing;
        batch![index, pages, banner, self.disc_load()]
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
        keep.extend(self.finder_keys());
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

    pub(super) fn save_snapshot<T: serde::Serialize>(
        &self,
        name: &'static str,
        v: u32,
        scan: String,
        data: impl FnOnce() -> T + Send + 'static,
    ) -> Effect {
        use flate2::{Compression, write::DeflateEncoder};
        let server = self.session.as_ref()?.server.id.clone();
        let n = SAVES.fetch_add(1, Relaxed);
        let save = move || {
            let deflate = DeflateEncoder::new(Vec::new(), Compression::default());
            let mut writer = std::io::BufWriter::with_capacity(64 * 1024, deflate);
            let data = data();
            let snapshot = Snapshot {
                server,
                v,
                scan,
                data,
            };
            serde_json::to_writer(&mut writer, &snapshot)?;
            drop(snapshot);
            let bytes = writer.into_inner()?.finish()?;
            if name == "index" {
                crate::api::trim();
            }
            let write = || config::write(&crate::api::cache_dir(name), &bytes, false);
            let file = match name {
                "index" => 1,
                "data" => 2,
                _ => 3,
            };
            anyhow::Ok(save_newest(file, n, write)?)
        };
        Some(blocking("Could not save the cache. ", save))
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

    pub(super) fn finder_keys(&self) -> impl Iterator<Item = String> {
        let finders = self.song_finder.iter().chain(&self.quick_text);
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
        let find = find.filter(|_| self.search_tab == 5);
        keys.extend(find.map(|find| format!("words:{find}")));
        keys
    }

    pub(super) fn banner_of(&self, route: &str) -> Option<String> {
        let (artist, _) = self.data::<ArtistPage>(route)?;
        self.cfg.settings.banners.then(|| artist.banner_key())
    }

    pub fn retry(&mut self) -> Effect {
        let key = self.key_of(&self.route);
        self.cache.remove(&key);
        self.request(&key, 0)
    }

    pub(super) fn playlist_rows(&self, key: &str) -> Option<&Arc<Vec<u32>>> {
        let rows = self.playlist_view.rows.as_ref();
        rows.filter(|_| self.playlist_view.route == key)
    }

    pub(super) fn update_playlist_view(&mut self) {
        let page = self.cache.get(&self.route);
        let page = page.map_or(0, |(_, page)| Arc::as_ptr(page).cast::<()>() as usize);
        let view = &self.playlist_view;
        let same_route = view.route == self.route;
        let same_order = view.find == self.playlist_search && view.sort == self.playlist_sort;
        if same_route && same_order && view.page == page {
            return;
        }
        let playlist = self.route.starts_with("playlist:");
        if same_route && (!same_order || playlist) && self.selected(&self.route) {
            self.deselect();
        }
        let rows = playlist.then(|| self.sort_playlist()).flatten();
        self.playlist_view = PlaylistView {
            route: self.route.clone(),
            find: self.playlist_search.clone(),
            sort: self.playlist_sort,
            page,
            rows: rows.map(Arc::new),
        };
    }

    fn sort_playlist(&self) -> Option<Vec<u32>> {
        let query = self.playlist_search.as_deref().unwrap_or("").to_lowercase();
        if query.is_empty() && self.playlist_sort == 0 {
            return None;
        }
        let songs = &self.data::<PlaylistPage>(&self.route)?.1;
        let song = |i: u32| &songs[i as usize];
        let texts = |i| [&*song(i).title, &song(i).artist, &song(i).album];
        let mut rows = range(songs.len());
        rows.retain(|&i| texts(i).iter().any(|text| contains(text, &query)));
        match usize::from(self.playlist_sort & 15) {
            n @ 1..=3 => rows.sort_by_cached_key(|&i| texts(i)[n - 1].to_lowercase()),
            4 => rows.sort_by_key(|&i| &song(i).created),
            5 => rows.sort_by_key(|&i| song(i).year),
            6 => rows.sort_by_key(|&i| (song(i).duration * 1000.0) as u32),
            _ => {}
        }
        if self.playlist_sort & 16 != 0 {
            rows.reverse();
        }
        Some(rows)
    }
}
