use super::*;

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Lib {
    pub playlists: Vec<Playlist>,
    pub artists: Vec<Artist>,
    pub albums: Vec<Album>,
    pub songs: Arc<Vec<Song>>,
    #[serde(skip)]
    pub duration: OnceLock<f32>,
    pub seen: Vec<(usize, Box<str>)>,
}

pub(crate) struct Catalog {
    pub(crate) data: Arc<Trio>,
    scan: String,
    hay: crate::api::Hay,
    album_ids: Vec<u32>,
    by_album: Vec<u32>,
    orders: RefCell<HashMap<String, Arc<Vec<u32>>>>,
    ids: Vec<u32>,
    pub(super) has_dirs: bool,
    pub(super) likes: Option<[HashSet<Id>; 3]>,
}

impl Catalog {
    pub(super) fn new(scan: String, data: Trio) -> Self {
        let hay = crate::api::hay(&data);
        let (albums, songs) = (&data.1, &data.2);
        let has_dirs = songs.iter().any(|s| s.is_dir);
        let mut ids = range(songs.len());
        ids.sort_unstable_by_key(|&i| (&songs[i as usize].id, i));
        let mut album_ids = range(albums.len());
        album_ids.sort_unstable_by_key(|&i| (&albums[i as usize].id, i));
        let mut by_album = range(songs.len());
        by_album.sort_unstable_by_key(|&i| {
            let s = &songs[i as usize];
            (&s.album_id, s.disc, s.track, i)
        });
        Self {
            data: Arc::new(data),
            scan,
            hay,
            album_ids,
            by_album,
            orders: Default::default(),
            ids,
            has_dirs,
            likes: None,
        }
    }

    pub(super) fn order(&self, key: &str) -> Option<Arc<Vec<u32>>> {
        let cached = self.orders.borrow().get(key).cloned();
        if cached.is_some() {
            return cached;
        }
        let v = Arc::new(self.make_order(key)?);
        self.orders.borrow_mut().insert(key.into(), v.clone());
        Some(v)
    }

    fn copy_order(&self, key: &str) -> Vec<u32> {
        self.order(key).expect("catalog order").as_ref().clone()
    }

    fn make_order(&self, key: &str) -> Option<Vec<u32>> {
        use std::cmp::Reverse;
        use std::hash::BuildHasher;
        let (artists, albums, songs) = (&self.data.0, &self.data.1, &self.data.2);
        Some(match key {
            "songs:name" => low_order(songs, range(songs.len()), |s| &s.title, |_| ()),
            "songs:album" => low_order(
                songs,
                range(songs.len()),
                |s| &s.album,
                |s| (s.disc, s.track),
            ),
            "songs:artist" => {
                low_order(songs, self.copy_order("songs:album"), |s| &s.artist, |_| ())
            }
            "songs:year" => ordered(songs, self.copy_order("songs:album"), |s| s.year),
            "songs:newest" => ordered(songs, range(songs.len()), |s| Reverse(&s.created)),
            "songs:random" => cached_order(songs, |s| SEED.hash_one(&s.id)),
            "albums:newest" => ordered(albums, range(albums.len()), |a| Reverse(&a.created)),
            "albums:name" => low_order(albums, range(albums.len()), |a| &a.name, |_| ()),
            "albums:artist" => low_order(albums, range(albums.len()), |a| &a.artist, |a| a.year),
            "albums:year" => ordered(albums, self.copy_order("albums:name"), |a| a.year),
            "albums:random" => cached_order(albums, |a| SEED.hash_one(&a.id)),
            "artists" => low_order(artists, range(artists.len()), |a| &a.name, |_| ()),
            _ => return None,
        })
    }

    pub(super) fn song(&self, id: &str) -> Option<&Song> {
        by_id(&self.data.2, &self.ids, id, |s| &s.id)
    }

    pub(super) fn album(&self, id: &str) -> Option<&Album> {
        by_id(&self.data.1, &self.album_ids, id, |a| &a.id)
    }

    fn releases(&self, id: &str) -> Vec<Album> {
        let mut v: Vec<_> = self.data.1.iter().filter(|a| a.by(id)).cloned().collect();
        v.sort_by_key(|a| std::cmp::Reverse(a.year));
        releases(&mut v);
        v
    }
}

pub(super) fn range(n: usize) -> Vec<u32> {
    (0..u32::try_from(n).expect("catalog size")).collect()
}

pub(super) fn ordered<'a, T, K: Ord>(
    rows: &'a [T],
    start: Vec<u32>,
    key: impl Fn(&'a T) -> K,
) -> Vec<u32> {
    let mut v = start;
    v.sort_by_key(|&i| key(&rows[i as usize]));
    v
}

pub(super) fn cached_order<T, K: Ord>(rows: &[T], key: impl Fn(&T) -> K) -> Vec<u32> {
    let mut v = range(rows.len());
    v.sort_by_cached_key(|&i| key(&rows[i as usize]));
    v
}

pub(super) fn low_order<T, E: Ord>(
    rows: &[T],
    start: Vec<u32>,
    field: impl Fn(&T) -> &str,
    extra: impl Fn(&T) -> E,
) -> Vec<u32> {
    let mut text = Vec::new();
    let mut ends = Vec::with_capacity(rows.len() + 1);
    ends.push(0u32);
    for x in rows {
        let s = field(x);
        if s.is_ascii() {
            let at = text.len();
            text.extend_from_slice(s.as_bytes());
            text[at..].make_ascii_lowercase();
        } else {
            text.extend_from_slice(s.to_lowercase().as_bytes());
        }
        ends.push(u32::try_from(text.len()).expect("catalog key size"));
    }
    let part = |i: u32| &text[ends[i as usize] as usize..ends[i as usize + 1] as usize];
    let mut v = start;
    v.sort_by(|&a, &b| {
        let (x, y) = (&rows[a as usize], &rows[b as usize]);
        (part(a), extra(x)).cmp(&(part(b), extra(y)))
    });
    v
}

pub(super) fn by_id<'a, T>(
    rows: &'a [T],
    ids: &[u32],
    id: &str,
    key: impl Fn(&T) -> &str,
) -> Option<&'a T> {
    let i = ids.partition_point(|&n| key(&rows[n as usize]) <= id);
    let row = &rows[*ids.get(i.checked_sub(1)?)? as usize];
    (key(row) == id).then_some(row)
}

pub(super) fn releases(albums: &mut [Album]) {
    albums.sort_by_cached_key(|a| {
        std::cmp::Reverse(a.release_date.to_string().max(format!("{:04}", a.year)))
    });
}

pub(crate) fn contains(text: &str, lower: &str) -> bool {
    if lower.is_empty() {
        return true;
    }
    if !text.is_ascii() || lower.len() > 32 {
        return text.to_lowercase().contains(lower);
    }
    text.as_bytes()
        .windows(lower.len())
        .any(|v| v.eq_ignore_ascii_case(lower.as_bytes()))
}

pub(super) fn indexed(key: &str) -> bool {
    let (kind, sort) = key.split_once(':').unwrap_or((key, ""));
    match kind {
        "songs" | "albums" => !matches!(sort, "recent" | "frequent" | "rating"),
        "artists" | "genres" | "genre" | "artist" | "top" | "appears" | "playlist" => true,
        "search" => !sort.is_empty(),
        _ => false,
    }
}

impl App {
    pub(super) fn find_songs<'a>(
        &'a self,
        ids: &'a [Id],
    ) -> impl Iterator<Item = Option<&'a Song>> + 'a {
        let mut by: HashMap<&str, Option<&Song>> =
            ids.iter().map(|id| (id.as_ref(), None)).collect();
        let lists = self
            .cache
            .values()
            .filter_map(|(_, v)| song_list(v))
            .flat_map(|(s, _)| s);
        let liked = self
            .data::<Lib>("lib")
            .into_iter()
            .flat_map(|l| l.songs.iter());
        let single = ids.first().filter(|_| by.len() == 1);
        let mut left = by.len();
        let all = lists
            .chain(self.queue.iter())
            .chain(&self.recent)
            .chain(liked);
        for s in all {
            if left == 0 {
                break;
            }
            if single.is_some_and(|id| id.as_ref() != s.id.as_ref()) {
                continue;
            }
            if let Some(slot) = by.get_mut(s.id.as_ref())
                && slot.is_none()
            {
                *slot = Some(s);
                left -= 1;
            }
        }
        ids.iter()
            .map(move |id| by[id.as_ref()].or_else(|| self.catalog.as_ref()?.song(id)))
    }

    pub(super) fn find_album(&self, id: &str) -> Option<Album> {
        let mut cached = self.cache.values().flat_map(|(_, v)| {
            let home = v.downcast_ref::<Home>().into_iter().flatten();
            let lists = [
                v.downcast_ref::<Page<Album>>().map(|p| &p.0[..]),
                v.downcast_ref::<Trio>().map(|r| &r.1[..]),
                v.downcast_ref::<(Artist, Vec<Album>)>().map(|x| &x.1[..]),
                v.downcast_ref::<Vec<Album>>().map(|x| &x[..]),
                v.downcast_ref::<Lib>().map(|l| &l.albums[..]),
                v.downcast_ref::<(Album, Vec<Song>)>()
                    .map(|x| std::slice::from_ref(&x.0)),
            ];
            lists
                .into_iter()
                .flatten()
                .chain(home.map(Vec::as_slice))
                .flatten()
        });
        cached
            .find(|a| a.id.as_ref() == id)
            .or_else(|| self.catalog.as_ref()?.album(id))
            .cloned()
    }

    pub fn find_artist(&self, id: &str) -> Option<&Artist> {
        let mut all = self.cache.values().flat_map(|(_, v)| {
            [
                v.downcast_ref::<Lib>().map(|l| &l.artists[..]),
                v.downcast_ref::<Page<Artist>>().map(|p| &p.0[..]),
                v.downcast_ref::<Trio>().map(|r| &r.0[..]),
                v.downcast_ref::<(Artist, Vec<Album>)>()
                    .map(|x| std::slice::from_ref(&x.0)),
                v.downcast_ref::<(Vec<Artist>, Vec<Song>)>()
                    .map(|x| &x.0[..]),
                v.downcast_ref::<Vec<Artist>>().map(|x| &x[..]),
                v.downcast_ref::<Info>().map(|x| &x.similar[..]),
            ]
            .into_iter()
            .flatten()
            .flatten()
        });
        all.clone()
            .find(|a| *a.id == *id && !a.music_brainz_id.is_empty())
            .or_else(|| all.find(|a| *a.id == *id))
            .or_else(|| self.catalog.as_ref()?.data.0.iter().find(|a| *a.id == *id))
    }

    pub(super) fn sync_index(&mut self) -> Task<Message> {
        self.home_wait = None;
        let Some(s) = self.session.as_ref().filter(|s| s.server.native) else {
            return Task::none();
        };
        self.home_wait = Some(false);
        let id = s.server.id.clone();
        let disk = move || {
            let mut i =
                crate::api::POOL.sync_scope(Default::default(), || cached::<Trio>("index", &id))?;
            if i.v != INDEX_VERSION {
                return None;
            }
            i.data.0.shrink_to_fit();
            i.data.1.shrink_to_fit();
            i.data.2.shrink_to_fit();
            crate::api::trim();
            Some(Catalog::new(i.scan, i.data))
        };
        self.ask(
            |_| off(disk),
            |a, data| {
                let set = data.map(|catalog| {
                    a.catalog = Some(catalog);
                    a.refresh_pages(true)
                });
                let home = (a.home_wait.take() == Some(true)).then(|| a.request("home", 0));
                Task::batch(set.into_iter().chain(home).chain([a.index_check()]))
            },
        )
    }

    pub(super) fn index_check(&mut self) -> Task<Message> {
        self.catalog_at = Some(Instant::now());
        let scan = self
            .catalog
            .as_ref()
            .map(|c| c.scan.clone())
            .unwrap_or_default();
        let check = move |s: Session| async move {
            let (now, t) = match scan.is_empty() {
                true => tokio::try_join!(s.scanned(), async { Ok(Some(s.everything().await?)) })?,
                false => (s.scanned().await?, None),
            };
            let Some(now) = now.filter(|now| scan.is_empty() || *now != scan) else {
                return Ok(None);
            };
            let t = match t {
                Some(t) => t,
                None => s.everything().await?,
            };
            Ok(Some(off(move || Catalog::new(now, t)).await))
        };
        let set = |a: &mut App, data: Option<Catalog>| {
            let set = data.map(|catalog| {
                a.catalog = Some(catalog);
                [a.refresh_pages(true), a.save_index()]
            });
            Task::batch(set.into_iter().flatten().chain([a.prefetch()]))
        };
        self.call(check, "Could not load the library index.", set)
    }

    pub(super) fn save_index(&self) -> Task<Message> {
        let (Some(s), Some(catalog)) = (&self.session, &self.catalog) else {
            return Task::none();
        };
        static LAST: Mutex<u64> = Mutex::new(0);
        let index = Snapshot {
            server: s.server.id.clone(),
            v: INDEX_VERSION,
            scan: catalog.scan.clone(),
            data: catalog.data.clone(),
        };
        save_cache("index", &LAST, index)
    }

    pub(super) fn refresh_pages(&mut self, replaced: bool) -> Task<Message> {
        let page = self.cache.get("lib").map(|(_, v)| v.clone());
        let lib = page.as_ref().and_then(|v| v.downcast_ref::<Lib>());
        if let (Some(l), Some(c)) = (lib, &mut self.catalog) {
            c.likes = Some([
                l.artists.iter().map(|x| x.id.clone()).collect(),
                l.albums.iter().map(|x| x.id.clone()).collect(),
                l.songs.iter().map(|x| x.id.clone()).collect(),
            ]);
        }
        self.cache.retain(|key, (_, data)| {
            if self.dirty.contains_key(key) {
                return true;
            }
            let Some(id) = key.strip_prefix("playlist:") else {
                return !replaced || !indexed(key);
            };
            let Some((old, _)) = data.downcast_ref::<(Playlist, Vec<Song>)>() else {
                return false;
            };
            let new = lib.and_then(|l| l.playlists.iter().find(|p| *p.id == *id));
            if replaced || new != Some(old) || old.changed.is_empty() || !old.rules.is_null() {
                self.stale.insert(key.clone());
            }
            replaced || new.is_some_and(|p| p.changed == old.changed)
        });
        let key = self.key_of(&self.route);
        let id = key.strip_prefix("artist:").map(String::from);
        let parts = id.map(|id| ["top", "appears"].map(|k| format!("{k}:{id}")));
        let finder = self
            .pl_more
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(|q| format!("search:{q}"));
        Task::batch(
            std::iter::once(key)
                .chain(parts.into_iter().flatten())
                .chain(finder)
                .map(|k| self.request(&k, 0)),
        )
    }

    pub(super) fn local(&self, key: &str) -> Option<AnyData> {
        let catalog = self.catalog.as_ref()?;
        if let Some(q) = key.strip_prefix("search:") {
            return Some(Arc::new(crate::api::find(
                &catalog.data,
                &catalog.hay,
                q,
                20,
            )));
        }
        if let Some(id) = key.strip_prefix("playlist:") {
            let p = self.playlist(id).filter(|p| p.rules.is_null())?;
            let ids = &self
                .data::<Lists>("lists")?
                .get(id)
                .filter(|l| !l.0.is_empty() && l.0 == p.changed)?
                .1;
            let v: Option<Vec<Song>> = ids.iter().map(|id| catalog.song(id).cloned()).collect();
            return Some(Arc::new((p.clone(), v?)));
        }
        let key = match key {
            "songs" | "songs:" => "songs:name",
            "albums" | "albums:" => "albums:newest",
            _ => key,
        };
        if let Some(order) = catalog.order(key) {
            return Some(order);
        }
        let (artists, albums, songs) = &*catalog.data;
        let (kind, arg) = key.split_once(':').unwrap_or((key, ""));
        let low = |s: &str| s.to_lowercase();
        Some(match (kind, arg) {
            ("genres", _) => {
                let all = albums.iter().flat_map(Album::genre_names);
                let distinct: HashSet<_> = all.filter(|g| !g.is_empty()).collect();
                let mut all: Vec<_> = distinct.into_iter().collect();
                all.sort_by_cached_key(|g| (low(g), *g));
                let all = all.into_iter().map(|g| crate::api::Genre {
                    name: g.to_string(),
                });
                Arc::new(all.collect::<Vec<_>>())
            }
            ("genre", g) => {
                let order = catalog.order("albums:newest").expect("album order");
                let ids = order.iter().copied().filter(|&i| {
                    albums[i as usize]
                        .genre_names()
                        .any(|n| n.eq_ignore_ascii_case(g))
                });
                Arc::new(ids.collect::<Vec<_>>())
            }
            ("artist" | "top" | "appears", id) => {
                let on = |s: &Song| *s.artist_id == *id || s.artists.iter().any(|a| *a.id == *id);
                match kind {
                    "artist" => {
                        let mut a = artists.iter().find(|a| *a.id == *id)?.clone();
                        let v = catalog.releases(id);
                        a.song_count = v.iter().map(|x| x.song_count).sum();
                        Arc::new((a, v))
                    }
                    "top" => {
                        let ranks = songs.iter().map(|s| on(s).then_some(0));
                        let best = crate::api::top(songs, 10, ranks, |s| s.play_count);
                        Arc::new(best.map(|i| songs[i].clone()).collect::<Vec<_>>())
                    }
                    _ => {
                        let ids: HashSet<&str> = songs
                            .iter()
                            .filter(|s| on(s))
                            .map(|s| &*s.album_id)
                            .collect();
                        let mut v: Vec<Album> = albums
                            .iter()
                            .filter(|a| ids.contains(&*a.id) && !a.by(id))
                            .cloned()
                            .collect();
                        v.sort_by_key(|a| std::cmp::Reverse(a.year));
                        Arc::new(v)
                    }
                }
            }
            _ => return None,
        })
    }

    pub(super) fn seed(&self, key: &str) -> Option<AnyData> {
        let (kind, id) = key.split_once(':')?;
        if self.cache.get(key).is_some_and(|(_, v)| !v.is::<String>()) {
            return None;
        }
        let catalog = self.catalog.as_ref();
        Some(match kind {
            "album" => {
                let album = self.find_album(id)?;
                let songs = catalog.map_or_else(Vec::new, |c| {
                    let song = |i: u32| &c.data.2[i as usize];
                    let start = c.by_album.partition_point(|&i| &*song(i).album_id < id);
                    c.by_album[start..]
                        .iter()
                        .map(|&i| song(i))
                        .take_while(|s| &*s.album_id == id)
                        .cloned()
                        .collect::<Vec<Song>>()
                });
                Arc::new((album, songs))
            }
            "artist" => Arc::new((
                self.find_artist(id)?.clone(),
                catalog.map_or_else(Vec::new, |c| c.releases(id)),
            )),
            "playlist" => Arc::new((self.playlist(id)?.clone(), Vec::<Song>::new())),
            _ => return None,
        })
    }
}
