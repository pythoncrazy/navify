use super::*;

pub const PAGE: usize = 100;
pub(super) const STALE: Duration = Duration::from_secs(300);
pub(super) const KEEP: usize = 64;
pub(super) const INDEX_VERSION: u32 = 5;
pub type Home = [Vec<Album>; 4];
pub(super) type Page<T> = (Vec<T>, usize);
pub type AnyData = Arc<dyn Any + Send + Sync>;
pub(crate) type DiscHeaders = (bool, Vec<(usize, usize)>);
pub(crate) type PageIndex<K, T> = RefCell<Option<(Weak<dyn Any + Send + Sync>, K, Arc<T>)>>;
pub(super) type Cache = HashMap<String, (Instant, AnyData)>;
pub(super) fn unique<T: Clone + Send + Sync + 'static>(v: &mut AnyData) -> &mut T {
    if Arc::get_mut(v).is_none() {
        *v = Arc::new(v.downcast_ref::<T>().expect("page type").clone());
    }
    Arc::get_mut(v)
        .and_then(|x| x.downcast_mut::<T>())
        .expect("unique page")
}

pub(super) fn merge<T: Clone + Send + Sync + 'static>(
    old: &mut AnyData,
    b: &Page<T>,
    off: usize,
    same: impl Fn((&T, &T)) -> bool,
) -> Option<AnyData> {
    let a = old.downcast_ref::<Page<T>>()?;
    let reuse = match off {
        0 => a.1 == b.1 && a.0.len() > b.0.len() && a.0.iter().zip(&b.0).all(same),
        _ => a.0.len() == off,
    };
    if !reuse {
        return None;
    }
    let a = unique::<Page<T>>(old);
    if off == 0 {
        a.0[..b.0.len()].clone_from_slice(&b.0);
    } else {
        a.0.extend_from_slice(&b.0);
    }
    a.1 = if b.0.is_empty() && off > 0 { off } else { b.1 };
    Some(old.clone())
}

macro_rules! pager {
    ($v:expr, $p:ident => $e:expr) => {
        ($v.downcast_ref::<Page<Album>>().and_then(|$p| $e))
            .or_else(|| $v.downcast_ref::<Page<Artist>>().and_then(|$p| $e))
            .or_else(|| $v.downcast_ref::<Page<Song>>().and_then(|$p| $e))
    };
}

macro_rules! stored {
    ($key:expr, $m:ident) => {
        match $key.split_once(':').map_or($key.as_str(), |p| p.0) {
            "home" => $m!(Home),
            "lib" => $m!(Lib),
            "album" => $m!((Album, Vec<Song>)),
            "playlist" => $m!((Playlist, Vec<Song>)),
            "artist" => $m!((Artist, Vec<Album>)),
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

pub(super) fn cached<T: serde::de::DeserializeOwned>(
    name: &str,
    server: &str,
) -> Option<Snapshot<T>> {
    use std::io::Read;
    let file = std::fs::File::open(crate::api::cache_dir(name)).ok()?;
    let mut raw = Vec::new();
    flate2::read::DeflateDecoder::new(file)
        .read_to_end(&mut raw)
        .ok()?;
    let s: Snapshot<T> = serde_json::from_slice(&raw).ok()?;
    (s.server == server).then_some(s)
}

pub(super) fn save_cache<T: serde::Serialize + Send + 'static>(
    name: &'static str,
    last: &'static Mutex<u64>,
    snapshot: Snapshot<T>,
) -> Task<Message> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let n = NEXT.fetch_add(1, Relaxed);
    blocking(
        "Could not save the cache. ",
        move || -> anyhow::Result<()> {
            use flate2::{Compression, write::DeflateEncoder};
            let mut z = DeflateEncoder::new(Vec::new(), Compression::default());
            let mut w = std::io::BufWriter::with_capacity(64 * 1024, &mut z);
            serde_json::to_writer(&mut w, &snapshot)?;
            drop(snapshot);
            std::io::Write::flush(&mut w)?;
            drop(w);
            let bytes = z.finish()?;
            if name == "index" {
                crate::api::trim();
            }
            let mut last = last.lock().expect("cache save lock");
            if n <= *last {
                return Ok(());
            }
            config::write(&crate::api::cache_dir(name), &bytes, false)?;
            *last = n;
            Ok(())
        },
    )
}

pub(super) struct Pages(Cache);
impl serde::Serialize for Pages {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut all: Vec<_> = self.0.iter().collect();
        all.sort_unstable_by_key(|(k, (t, _))| {
            (
                !matches!(k.as_str(), "home" | "lib" | "lists"),
                std::cmp::Reverse(*t),
            )
        });
        let mut map = s.serialize_map(None)?;
        let mut saved = 0;
        for (k, (_, d)) in all {
            macro_rules! ser {
                ($t:ty) => {
                    d.downcast_ref::<$t>().map(|v| map.serialize_entry(k, v))
                };
            }
            if let Some(result) = stored!(k, ser) {
                result?;
                saved += 1;
                if saved == 40 {
                    break;
                }
            }
        }
        map.end()
    }
}

pub(super) fn load_data(server: &str) -> Cache {
    type RawPages = HashMap<String, Box<serde_json::value::RawValue>>;
    let Some(pages) = cached::<RawPages>("data", server) else {
        return HashMap::new();
    };
    let now = Instant::now();
    let all = pages.data.into_iter().filter_map(|(k, v)| {
        macro_rules! de {
            ($t:ty) => {
                serde_json::from_str::<$t>(v.get())
                    .ok()
                    .map(|x| Arc::new(x) as AnyData)
            };
        }
        let mut d = stored!(k, de)?;
        drop(v);
        let page = Arc::get_mut(&mut d).expect("new cache entry");
        if let Some(lib) = page.downcast_mut::<Lib>() {
            Arc::make_mut(&mut lib.songs).shrink_to_fit();
        } else if let Some((_, songs)) = page.downcast_mut::<(Playlist, Vec<Song>)>() {
            songs.shrink_to_fit();
        } else if let Some((_, songs)) = page.downcast_mut::<(Album, Vec<Song>)>() {
            songs.shrink_to_fit();
        } else if let Some((_, albums)) = page.downcast_mut::<(Artist, Vec<Album>)>() {
            albums.shrink_to_fit();
            releases(albums);
        }
        Some((k, (now, d)))
    });
    crate::api::POOL.sync_scope(Default::default(), || all.collect())
}

pub(super) async fn fetch(
    s: Session,
    k: String,
    offset: usize,
    old: Option<AnyData>,
    name: Option<Arc<str>>,
) -> anyhow::Result<AnyData> {
    let (kind, arg) = k.split_once(':').unwrap_or((&k, ""));
    let or = |d: &'static str| if arg.is_empty() { d } else { arg };
    Ok(match kind {
        "home" => {
            let l = |t| s.album_page(t, &[], 0, 12, false);
            match old.as_ref().and_then(|o| o.downcast_ref::<Home>()) {
                Some([_, a, _, x]) => {
                    let (r, f) = tokio::try_join!(l("recent"), l("frequent"))?;
                    Arc::new([r.0, a.clone(), f.0, x.clone()]) as AnyData
                }
                None => {
                    let (r, a, f, x) =
                        tokio::try_join!(l("recent"), l("newest"), l("frequent"), l("random"))?;
                    Arc::new([r.0, a.0, f.0, x.0]) as AnyData
                }
            }
        }
        "lib" => {
            let seen = async {
                Ok(match s.server.native {
                    true => s.stars().await?,
                    false => vec![],
                })
            };
            let (playlists, seen) = tokio::try_join!(s.playlists(), seen)?;
            let old = old.as_ref().and_then(|o| o.downcast_ref::<Lib>());
            let (artists, albums, songs) = match old {
                Some(o) if !seen.is_empty() && o.seen == seen => {
                    (o.artists.clone(), o.albums.clone(), o.songs.clone())
                }
                _ => {
                    let (ar, al, mut songs) = s.starred().await?;
                    songs.sort_by(|a, b| b.starred_at.cmp(&a.starred_at));
                    (ar, al, Arc::new(songs))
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
            let (a, mut albums) = s.artist(arg).await?;
            releases(&mut albums);
            Arc::new((a, albums))
        }
        "top" => Arc::new(s.artist_top(arg, name.as_deref()).await?),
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
        "albums" => Arc::new(s.albums(or("newest"), &[], offset, PAGE).await?),
        "artists" => {
            let n = if s.server.native { PAGE } else { usize::MAX };
            Arc::new(s.artists(offset, n).await?)
        }
        "songs" => Arc::new(s.songs(or("name"), offset, PAGE).await?),
        "genre" => Arc::new(s.albums("newest", &[("genre", arg)], offset, PAGE).await?),
        "genres" => Arc::new(s.genres().await?),
        "folders" => Arc::new(s.indexes().await?),
        "radio" => Arc::new(s.radios().await?),
        "folder" => Arc::new(s.directory(arg).await?),
        "lyrics" => Arc::new(s.lyrics(arg).await?),
        "song" => Arc::new(s.song(arg).await?),
        "search" => Arc::new(s.search(arg, 20).await?),
        "profile" => Arc::new(s.top().await?),
        _ => anyhow::bail!("unknown key {k}"),
    })
}

pub(super) fn song_list(v: &AnyData) -> Option<(&[Song], &str)> {
    [
        v.downcast_ref::<(Album, Vec<Song>)>()
            .map(|(a, s)| (&s[..], a.name.as_ref())),
        v.downcast_ref::<(Playlist, Vec<Song>)>()
            .map(|(p, s)| (&s[..], p.name.as_str())),
        v.downcast_ref::<Page<Song>>()
            .map(|(s, _)| (&s[..], "Songs")),
        v.downcast_ref::<Trio>().map(|(_, _, s)| (&s[..], "Search")),
        v.downcast_ref::<(String, Vec<Song>)>()
            .map(|(n, s)| (&s[..], n.as_str())),
        v.downcast_ref::<Vec<Song>>().map(|s| (&s[..], "Popular")),
        v.downcast_ref::<(Vec<Artist>, Vec<Song>)>()
            .map(|(_, s)| (&s[..], "Top tracks")),
    ]
    .into_iter()
    .flatten()
    .next()
}

impl App {
    pub(crate) fn page(&self, key: &str) -> Option<&AnyData> {
        self.cache
            .get(key)
            .map(|x| &x.1)
            .or_else(|| self.seeds.get(key))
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
        let (args, value) = build();
        let index = Arc::new(value);
        *saved = Some((page, args, index.clone()));
        index
    }

    pub(crate) fn disc_headers(&self, key: &str) -> Option<Arc<DiscHeaders>> {
        if !key.starts_with("album:") {
            return None;
        }
        let page = self.page(key)?;
        let songs = &page.downcast_ref::<(Album, Vec<Song>)>()?.1;
        Some(Self::page_index(
            page,
            &self.headers,
            |_| true,
            || {
                let mut headers = Vec::new();
                let mut tagged = true;
                for (i, song) in songs.iter().enumerate() {
                    tagged &= song.track > 0;
                    if i > 0 && songs[i - 1].disc != song.disc {
                        if headers.is_empty() {
                            headers.push((0, 0));
                        }
                        headers.push((i + headers.len(), i));
                    }
                }
                ((), (tagged, headers))
            },
        ))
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
        let (s, name) = song_list(&self.cache.get(key)?.1)?;
        Some((Rows(s, self.pl_rows(key).map(|v| v.as_slice())), name))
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
        self.data::<Page<Song>>(key)
            .is_some_and(|p| p.0.len() < p.1)
    }

    pub(super) fn edit<T: Clone + Send + Sync + 'static>(
        &mut self,
        key: &str,
        f: impl FnOnce(&mut T),
    ) {
        if key == "lib" {
            self.sidebar.take();
        }
        if self.pl_view.0 == key {
            self.pl_view.3 = 0;
        }
        if let Some((_, v)) = self.cache.get_mut(key)
            && v.is::<T>()
        {
            f(unique::<T>(v));
        }
    }

    pub(crate) fn request(&mut self, key: &str, offset: usize) -> Task<Message> {
        let fresh = |(t, v): &(Instant, AnyData)| {
            t.elapsed() < STALE && (key.starts_with("banner:") || !v.is::<String>())
        };
        if offset == 0 && !self.stale.contains(key) && self.cache.get(key).is_some_and(fresh) {
            return Task::none();
        }
        if key == "lib" && self.writes > 0 {
            self.asked.insert(key.into(), None);
            return Task::none();
        }
        if let Some(edit) = self.dirty.get_mut(key) {
            edit.1 = true;
            return Task::none();
        }
        if offset == 0
            && indexed(key)
            && let Some(d) = self.local(key)
        {
            self.stale.remove(key);
            self.seeds.remove(key);
            self.cache.insert(key.into(), (Instant::now(), d));
            return Task::none();
        }
        if key == "home" && self.home_wait.is_some() {
            self.home_wait = Some(true);
            return Task::none();
        }
        let Some(s) = self.session.as_ref() else {
            return Task::none();
        };
        if !self.pending.insert(format!("{key}#{offset}")) {
            return Task::none();
        }
        if offset == 0
            && let Some(p) = key
                .strip_prefix("playlist:")
                .and_then(|id| self.playlist(id))
        {
            self.asked.insert(key.into(), Some(p.changed.clone()));
        }
        let old: Option<AnyData> = match key {
            "lib" => self.cache.get(key).map(|(_, v)| v.clone()),
            "home" => self.catalog.as_ref().map(|c| {
                let top = |key: &str| -> Vec<Album> {
                    c.order(key)
                        .expect("album order")
                        .iter()
                        .take(12)
                        .map(|&i| c.data.1[i as usize].clone())
                        .collect()
                };
                Arc::new([vec![], top("albums:newest"), vec![], top("albums:random")]) as AnyData
            }),
            _ => None,
        };
        let name = key
            .strip_prefix("top:")
            .filter(|_| !s.server.native)
            .and_then(|id| self.find_artist(id))
            .map(|a| a.name.clone());
        let (k, key) = (key.to_string(), key.to_string());
        let load = move |s| fetch(s, k, offset, old, name);
        self.ask(load, move |a, r| match r.as_ref().is_err_and(is_expired) {
            true => a.expired(key),
            false => a.handle(Message::Loaded(key, offset, r.map_err(|e| e.to_string()))),
        })
    }

    pub(super) fn save_data(&self) -> Task<Message> {
        let Some(s) = &self.session else {
            return Task::none();
        };
        static LAST: Mutex<u64> = Mutex::new(0);
        let data = Snapshot {
            server: s.server.id.clone(),
            v: 0,
            scan: String::new(),
            data: Pages(self.cache.clone()),
        };
        save_cache("data", &LAST, data)
    }

    pub(super) fn disk(&self, covers: Option<u64>) -> Task<Message> {
        let dir = crate::api::cache_dir("");
        let scan = move || {
            covers.inspect(|&c| crate::api::prune(&dir.join("covers"), c));
            let files = crate::api::cache_files(&dir);
            files.iter().map(|f| f.2).sum::<u64>()
        };
        Task::perform(off(scan), |n| {
            let n: AnyData = Arc::new(n);
            Message::Loaded("disk".into(), 0, Ok(n))
        })
    }

    pub fn disc_load(&mut self) -> Task<Message> {
        let keys = crate::pages::disc_keys(self);
        Task::batch(keys.iter().map(|k| self.request(k, 0)))
    }

    pub fn key_of(&self, route: &str) -> String {
        match (route.split_once(':'), self.current_song()) {
            (None, _) if matches!(route, "settings" | "login" | "search" | "genres") => {
                "genres".into()
            }
            (None, Some(s)) if route == "lyrics" && s.url.is_empty() => format!("lyrics:{}", s.id),
            (None, _) if matches!(route, "lyrics" | "liked") => "lib".into(),
            (Some(("discography", a)), _) => format!("artist:{}", a.split(':').next().unwrap_or(a)),
            _ => route.into(),
        }
    }

    pub(super) fn page_keys(&self) -> Vec<String> {
        let key = self.key_of(&self.route);
        let mut keys = vec![key];
        if keys[0] != "lib" {
            keys.push("lib".into());
        }
        if let Some(id) = self.route.strip_prefix("artist:") {
            keys.extend(["top", "info", "appears"].map(|k| format!("{k}:{id}")));
            if self.cfg.settings.banners
                && let Some(a) = self.find_artist(id)
            {
                keys.push(a.banner_key());
            }
        }
        keys
    }

    pub fn retry(&mut self) -> Task<Message> {
        let key = self.key_of(&self.route);
        self.cache.remove(&key);
        self.request(&key, 0)
    }
}
