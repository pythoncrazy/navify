use anyhow::Context;

use super::*;

pub const PAGE: usize = 100;
pub(super) const STALE: Duration = Duration::from_secs(300);
pub(super) const KEEP: usize = 64;
const HOME_ROW: usize = 12;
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
    pub(crate) seeds: HashMap<String, AnyData>,
    pub(crate) pending: HashSet<String>,
    pub(super) words: Option<Arc<str>>,
    pub(super) asked: HashMap<String, String>,
    pub(super) outdated: HashSet<String>,
}

impl Pages {
    pub(crate) fn get(&self, key: &str) -> Option<&AnyData> {
        Some(&self.cache.get(key)?.page)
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

async fn load_home(s: &Session, old: Option<&Home>) -> anyhow::Result<Home> {
    let list = async |sort| anyhow::Ok(s.albums(sort, &[], 0, HOME_ROW, false).await?.0);
    let indexed = async |i: usize, sort| match old {
        Some(home) => Ok(home[i].clone()),
        None => list(sort).await,
    };
    let (recent, frequent) = (list("recent"), list("frequent"));
    let (newest, random) = (indexed(1, "newest"), indexed(3, "random"));
    let lists = tokio::try_join!(recent, newest, frequent, random)?;
    Ok(Home::from(lists))
}

async fn load_lib(s: &Session, old: Option<&Lib>) -> anyhow::Result<Lib> {
    let (playlists, seen) = tokio::try_join!(s.playlists(), s.stars())?;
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
    Ok(lib)
}

async fn fetch(
    s: Session,
    key: String,
    offset: usize,
    known: Option<AnyData>,
    artist: Option<Arc<str>>,
) -> anyhow::Result<AnyData> {
    let (kind, arg) = key.split_once(':').unwrap_or((&key, ""));
    let sort = |default: &'static str| if arg.is_empty() { default } else { arg };
    Ok(match kind {
        "home" => Arc::new(load_home(&s, known.as_ref().and_then(|k| k.downcast_ref())).await?),
        "lib" => Arc::new(load_lib(&s, known.as_ref().and_then(|k| k.downcast_ref())).await?),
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
                let _ = s.cover(&url, LARGE).await;
            }
            Arc::new(url)
        }
        "playlist" => Arc::new(s.playlist(arg).await?),
        "albums" => Arc::new(s.albums(sort("newest"), &[], offset, PAGE, true).await?),
        "artists" => {
            let n = either(s.server.native, PAGE, usize::MAX);
            Arc::new(s.artists(offset, n).await?)
        }
        "songs" => Arc::new(s.songs(sort("name"), offset, Some(PAGE)).await?),
        "genre" => {
            let genre = [("genre", arg)];
            Arc::new(s.albums("newest", &genre, offset, PAGE, true).await?)
        }
        "genres" => Arc::new(s.genres().await?),
        "folders" => Arc::new(s.indexes().await?),
        "radio" => Arc::new(s.radios().await?),
        "folder" => Arc::new(s.directory(arg).await?),
        "lyrics" => Arc::new(s.lyrics(arg).await?),
        "song" => Arc::new(s.song(arg).await?),
        "search" => Arc::new(s.search(arg, SEARCH_HITS).await?),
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
        self.pages.get(key).or_else(|| self.pages.seeds.get(key))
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
        let page = self.pages.get(key)?;
        pager!(page, p => (p.0.len() < p.1).then_some(p.0.len()))
    }

    pub(super) fn edit<T: Shared>(&mut self, key: &str, edit: impl FnOnce(&mut T)) {
        self.sidebar.borrow_mut().take_if(|_| key == "lib");
        self.keep_picked(
            |a, sel| a.key_of(sel) == key,
            |a| {
                if a.playlist_view.route == key {
                    a.playlist_view.page = 0;
                }
                if let Some(cached) = a.pages.cache.get_mut(key)
                    && cached.page.is::<T>()
                {
                    edit(unique(&mut cached.page));
                }
                a.update_playlist_view();
            },
        );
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
            self.pages.seeds.remove(key);
            self.pages.put(key.into(), page);
            return None;
        }
        if key == "home"
            && let Some(wanted) = &mut self.home_wait
        {
            *wanted = true;
            return None;
        }
        let native = self.session.as_ref().map(|s| s.server.native)?;
        if !self.pages.pending.insert(format!("{key}#{offset}")) {
            return None;
        }
        if let Some(query) = key.strip_prefix("words:") {
            self.pages.stop_words();
            let pending: Arc<str> = format!("{key}#{offset}").into();
            let active = Arc::downgrade(&pending);
            self.pages.words = Some(pending);
            let current = active.clone();
            let data = self
                .catalog
                .as_ref()
                .map(|c| c.data.clone())
                .zip(self.lyrics_head());
            let query = crate::api::fold(query);
            let key = key.to_owned();
            let load = move || {
                let (data, head) = data.context("The library index did not load.")?;
                search_lyrics(&data, &head, &query, || active.strong_count() != 0)
            };
            return self.ask(
                move |_| off(load),
                move |a, page| {
                    if current.strong_count() == 0 {
                        return None;
                    }
                    a.pages.words = None;
                    let page = page.map(|hits| Arc::new(hits) as AnyData);
                    a.page_loaded(key, offset, page.map_err(|e| e.to_string()))
                },
            );
        }
        if offset == 0
            && let Some(id) = key.strip_prefix("playlist:")
            && let Some(p) = self.playlist(id)
        {
            self.pages.asked.insert(key.into(), p.changed.clone());
        }
        let known = self.known_data(key);
        let name = |id| Some(self.find_artist(id)?.name.clone());
        let artist = key.strip_prefix("top:").filter(|_| !native).and_then(name);
        let (wanted, key, sent) = (key.to_string(), key.to_string(), Instant::now());
        let load = move |s| fetch(s, wanted, offset, known, artist);
        self.ask(load, move |a, page| match page {
            Err(e) if is_expired(&e) => a.renew_session(key, sent),
            page => a.page_loaded(key, offset, page.map_err(|e| e.to_string())),
        })
    }

    pub(super) fn known_data(&self, key: &str) -> Option<AnyData> {
        match key {
            "lib" => self.pages.get(key).cloned(),
            "home" => self.catalog.as_ref().map(|c| {
                let top = |key| {
                    let order = c.order(key).expect("album order");
                    let albums = order.iter().map(|&i| &c.data.1[i as usize]);
                    albums.take(HOME_ROW).cloned().collect::<Vec<_>>()
                };
                Arc::new([vec![], top("albums:newest"), vec![], top("albums:random")]) as AnyData
            }),
            _ => None,
        }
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
        if let Some(seed) = self.pages.seeds.remove(&key)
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
        if self.pages.cache.contains_key(&key) || key != self.key_of(&self.route) && key != dialog {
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
        let seeded = self.pages.seeds.remove(&key).is_some();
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
        let shown = key == self.key_of(&self.route) || (self.route == "home" && key == "lib");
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
        let key = self.key_of(&self.route);
        let (offset, view) = self.scroll();
        let near = |rows: &usize| offset + view * 3.0 >= crate::pages::rows_end(self, *rows);
        let next = self.next_offset(&key).filter(near);
        let more = next.and_then(|rows| self.request(&key, rows));
        let discs = self.request_all(crate::pages::disc_keys(self));
        Task::batch(more.into_iter().chain([discs]))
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
