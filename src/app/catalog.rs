use std::cmp::Reverse;

use super::*;

const INDEX_VERSION: u32 = 5;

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
    search_text: crate::api::Hay,
    albums_by_id: Vec<u32>,
    songs_by_id: Vec<u32>,
    songs_by_album: Vec<u32>,
    orders: RefCell<HashMap<String, Arc<Vec<u32>>>>,
    pub(super) has_dirs: bool,
    pub(super) likes: Option<[HashSet<Id>; 3]>,
}

impl Catalog {
    pub(super) fn new(scan: String, data: Trio) -> Self {
        let (_, albums, songs) = &data;
        let mut albums_by_id = range(albums.len());
        albums_by_id.sort_unstable_by_key(|&i| (&albums[i as usize].id, i));
        let mut songs_by_id = range(songs.len());
        songs_by_id.sort_unstable_by_key(|&i| (&songs[i as usize].id, i));
        let mut songs_by_album = range(songs.len());
        songs_by_album.sort_unstable_by_key(|&i| {
            let s = &songs[i as usize];
            (&s.album_id, s.disc, s.track, i)
        });
        Self {
            scan,
            search_text: crate::api::hay(&data),
            albums_by_id,
            songs_by_id,
            songs_by_album,
            orders: Default::default(),
            has_dirs: songs.iter().any(|s| s.is_dir),
            likes: None,
            data: Arc::new(data),
        }
    }

    pub(super) fn order(&self, key: &str) -> Option<Arc<Vec<u32>>> {
        let cached = self.orders.borrow().get(key).cloned();
        if cached.is_some() {
            return cached;
        }
        let order = Arc::new(self.make_order(key)?);
        self.orders.borrow_mut().insert(key.into(), order.clone());
        Some(order)
    }

    fn make_order(&self, key: &str) -> Option<Vec<u32>> {
        use std::hash::BuildHasher;
        let (artists, albums, songs) = &*self.data;
        let (all_albums, all_songs) = (|| range(albums.len()), || range(songs.len()));
        let by = |key| Vec::clone(&self.order(key).expect("catalog order"));
        Some(match key {
            "songs:name" => by_text(songs, all_songs(), |s| &s.title, |_| ()),
            "songs:album" => by_text(songs, all_songs(), |s| &s.album, |s| (s.disc, s.track)),
            "songs:artist" => by_text(songs, by("songs:album"), |s| &s.artist, |_| ()),
            "songs:year" => by_key(songs, by("songs:album"), |s| s.year),
            "songs:newest" => by_key(songs, all_songs(), |s| Reverse(&s.created)),
            "songs:random" => at_random(all_songs(), |i| SEED.hash_one(&songs[i].id)),
            "albums:newest" => by_key(albums, all_albums(), |a| Reverse(&a.created)),
            "albums:name" => by_text(albums, all_albums(), |a| &a.name, |_| ()),
            "albums:artist" => by_text(albums, all_albums(), |a| &a.artist, |a| a.year),
            "albums:year" => by_key(albums, by("albums:name"), |a| a.year),
            "albums:random" => at_random(all_albums(), |i| SEED.hash_one(&albums[i].id)),
            "artists" => by_text(artists, range(artists.len()), |a| &a.name, |_| ()),
            _ => return None,
        })
    }

    pub(super) fn song(&self, id: &str) -> Option<&Song> {
        find_id(&self.data.2, &self.songs_by_id, id, |s| &s.id)
    }

    pub(super) fn album(&self, id: &str) -> Option<&Album> {
        find_id(&self.data.1, &self.albums_by_id, id, |a| &a.id)
    }

    fn album_songs(&self, id: &str) -> Vec<Song> {
        let song = |&i: &u32| &self.data.2[i as usize];
        let start = self
            .songs_by_album
            .partition_point(|i| &*song(i).album_id < id);
        let songs = self.songs_by_album[start..].iter().map(song);
        songs.take_while(|s| &*s.album_id == id).cloned().collect()
    }

    fn releases(&self, artist: &str) -> Vec<Album> {
        let albums = self.data.1.iter().filter(|a| a.by(artist));
        let mut albums: Vec<_> = albums.cloned().collect();
        albums.sort_by_key(|a| Reverse(a.year));
        sort_releases(&mut albums);
        albums
    }
}

pub(super) fn range(n: usize) -> Vec<u32> {
    (0..u32::try_from(n).expect("row count")).collect()
}

fn by_key<'a, T, K: Ord>(rows: &'a [T], mut order: Vec<u32>, key: impl Fn(&'a T) -> K) -> Vec<u32> {
    order.sort_by_key(|&i| key(&rows[i as usize]));
    order
}

fn at_random(mut order: Vec<u32>, hash: impl Fn(usize) -> u64) -> Vec<u32> {
    order.sort_by_cached_key(|&i| hash(i as usize));
    order
}

fn by_text<T, K: Ord>(
    rows: &[T],
    mut order: Vec<u32>,
    field: impl Fn(&T) -> &str,
    then: impl Fn(&T) -> K,
) -> Vec<u32> {
    let mut text = Vec::new();
    let mut ends = Vec::with_capacity(rows.len() + 1);
    ends.push(0u32);
    for field in rows.iter().map(field) {
        if field.is_ascii() {
            let start = text.len();
            text.extend_from_slice(field.as_bytes());
            text[start..].make_ascii_lowercase();
        } else {
            text.extend_from_slice(field.to_lowercase().as_bytes());
        }
        ends.push(u32::try_from(text.len()).expect("catalog key size"));
    }
    let key = |i: usize| {
        let text = &text[ends[i] as usize..ends[i + 1] as usize];
        (text, then(&rows[i]))
    };
    order.sort_by(|&a, &b| key(a as usize).cmp(&key(b as usize)));
    order
}

fn find_id<'a, T>(
    rows: &'a [T],
    order: &[u32],
    id: &str,
    key: impl Fn(&T) -> &str,
) -> Option<&'a T> {
    let end = order.partition_point(|&i| key(&rows[i as usize]) <= id);
    let row = &rows[order[..end].last().copied()? as usize];
    (key(row) == id).then_some(row)
}

pub(super) fn sort_releases(albums: &mut [Album]) {
    let date = |a: &Album| a.release_date.to_string().max(format!("{:04}", a.year));
    albums.sort_by_cached_key(|a| Reverse(date(a)));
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
        .any(|part| part.eq_ignore_ascii_case(lower.as_bytes()))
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
        let mut found: HashMap<&str, Option<&Song>> = ids.iter().map(|id| (&**id, None)).collect();
        let mut missing = found.len();
        let single = ids.first().filter(|_| missing == 1);
        let pages = self.cache.values().filter_map(|(_, page)| song_list(page));
        let liked = self.data::<Lib>("lib").into_iter();
        let mut songs = pages
            .flat_map(|(songs, _)| songs)
            .chain(self.queue.iter())
            .chain(&self.recent)
            .chain(liked.flat_map(|l| l.songs.iter()))
            .filter(|s| single.is_none_or(|id| **id == *s.id));
        while missing > 0
            && let Some(song) = songs.next()
        {
            if let Some(slot) = found.get_mut(&*song.id)
                && slot.is_none()
            {
                *slot = Some(song);
                missing -= 1;
            }
        }
        ids.iter()
            .map(move |id| found[&**id].or_else(|| self.catalog.as_ref()?.song(id)))
    }

    pub(super) fn find_album(&self, id: &str) -> Option<Album> {
        let mut cached = self.cache.values().flat_map(|(_, page)| {
            let home = page.downcast_ref::<Home>().into_iter().flatten();
            let lists = [
                page.downcast_ref::<Page<Album>>().map(|p| &p.0[..]),
                page.downcast_ref::<Trio>().map(|p| &p.1[..]),
                page.downcast_ref::<ArtistPage>().map(|p| &p.1[..]),
                page.downcast_ref::<Vec<Album>>().map(|p| &p[..]),
                page.downcast_ref::<Lib>().map(|l| &l.albums[..]),
                page.downcast_ref::<AlbumPage>()
                    .map(|p| std::slice::from_ref(&p.0)),
            ];
            let lists = lists.into_iter().flatten();
            lists.chain(home.map(Vec::as_slice)).flatten()
        });
        cached
            .find(|a| *a.id == *id)
            .or_else(|| self.catalog.as_ref()?.album(id))
            .cloned()
    }

    pub fn find_artist(&self, id: &str) -> Option<&Artist> {
        let cached = self.cache.values().flat_map(|(_, page)| {
            let lists = [
                page.downcast_ref::<Lib>().map(|l| &l.artists[..]),
                page.downcast_ref::<Page<Artist>>().map(|p| &p.0[..]),
                page.downcast_ref::<Trio>().map(|p| &p.0[..]),
                page.downcast_ref::<ArtistPage>()
                    .map(|p| std::slice::from_ref(&p.0)),
                page.downcast_ref::<(Vec<Artist>, Vec<Song>)>()
                    .map(|p| &p.0[..]),
                page.downcast_ref::<Vec<Artist>>().map(|p| &p[..]),
                page.downcast_ref::<Info>().map(|info| &info.similar[..]),
            ];
            lists.into_iter().flatten().flatten()
        });
        let mut same = cached.filter(|a| *a.id == *id);
        same.clone()
            .find(|a| !a.music_brainz_id.is_empty())
            .or_else(|| same.next())
            .or_else(|| self.catalog.as_ref()?.data.0.iter().find(|a| *a.id == *id))
    }

    pub(super) fn load_index(&mut self) -> Task<Message> {
        self.home_wait = None;
        let Some(s) = self.session.as_ref().filter(|s| s.server.native) else {
            return Task::none();
        };
        self.home_wait = Some(false);
        let server = s.server.id.clone();
        let read = move || {
            let read = || read_snapshot::<Trio>("index", &server);
            let mut index = crate::api::POOL.sync_scope(Default::default(), read)?;
            if index.v != INDEX_VERSION {
                return None;
            }
            let (artists, albums, songs) = &mut index.data;
            artists.shrink_to_fit();
            albums.shrink_to_fit();
            songs.shrink_to_fit();
            crate::api::trim();
            Some(Catalog::new(index.scan, index.data))
        };
        let set = |a: &mut App, catalog: Option<Catalog>| {
            let pages = catalog.map(|catalog| {
                a.catalog = Some(catalog);
                a.refresh_pages(true)
            });
            let home = (a.home_wait.take() == Some(true)).then(|| a.request("home", 0));
            Task::batch(pages.into_iter().chain(home).chain([a.check_index()]))
        };
        self.ask(|_| off(read), set)
    }

    pub(super) fn check_index(&mut self) -> Task<Message> {
        self.catalog_at = Some(Instant::now());
        let old = self.catalog.as_ref().map(|c| c.scan.clone());
        let old = old.filter(|scan| !scan.is_empty());
        let check = move |s: Session| async move {
            let data = async {
                match old {
                    Some(_) => Ok(None),
                    None => s.everything().await.map(Some),
                }
            };
            let (scan, data) = tokio::try_join!(s.scanned(), data)?;
            let Some(scan) = scan.filter(|scan| old.as_ref() != Some(scan)) else {
                return Ok(None);
            };
            let data = match data {
                Some(data) => data,
                None => s.everything().await?,
            };
            Ok(Some(off(move || Catalog::new(scan, data)).await))
        };
        let set = |a: &mut App, catalog: Option<Catalog>| {
            let pages = catalog.map(|catalog| {
                a.catalog = Some(catalog);
                [a.refresh_pages(true), a.save_index()]
            });
            Task::batch(pages.into_iter().flatten().chain([a.prefetch()]))
        };
        self.call(check, "Could not load the library index.", set)
    }

    fn save_index(&self) -> Task<Message> {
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
        write_snapshot("index", &LAST, index)
    }

    pub(super) fn refresh_pages(&mut self, new_catalog: bool) -> Task<Message> {
        let page = self.cache.get("lib").map(|(_, page)| page.clone());
        let lib = page.as_ref().and_then(|page| page.downcast_ref::<Lib>());
        if let (Some(l), Some(c)) = (lib, &mut self.catalog) {
            c.likes = Some([
                l.artists.iter().map(|x| x.id.clone()).collect(),
                l.albums.iter().map(|x| x.id.clone()).collect(),
                l.songs.iter().map(|x| x.id.clone()).collect(),
            ]);
        }
        self.cache.retain(|key, (_, page)| {
            if self.dirty.contains_key(key) {
                return true;
            }
            let Some(id) = key.strip_prefix("playlist:") else {
                return !new_catalog || !indexed(key);
            };
            let Some((old, _)) = page.downcast_ref::<PlaylistPage>() else {
                return false;
            };
            let new = lib.and_then(|l| l.playlists.iter().find(|p| *p.id == *id));
            if new_catalog || new != Some(old) || old.changed.is_empty() || !old.rules.is_null() {
                self.stale.insert(key.clone());
            }
            new_catalog || new.is_some_and(|p| p.changed == old.changed)
        });
        let key = self.key_of(&self.route);
        let artist = key.strip_prefix("artist:");
        let parts = artist.map(|id| ["top", "appears"].map(|kind| format!("{kind}:{id}")));
        let query = self.pl_more.as_deref().map(str::trim);
        let query = query.filter(|query| !query.is_empty());
        let query = query.map(|query| format!("search:{query}"));
        let keys = [key].into_iter().chain(parts.into_iter().flatten());
        Task::batch(keys.chain(query).map(|key| self.request(&key, 0)))
    }

    pub(super) fn local(&self, key: &str) -> Option<AnyData> {
        let catalog = self.catalog.as_ref()?;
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
        let has_artist =
            |s: &&Song| *s.artist_id == *arg || s.artists.iter().any(|a| *a.id == *arg);
        Some(match kind {
            "search" => {
                let text = &catalog.search_text;
                Arc::new(crate::api::find(&catalog.data, text, arg, 20))
            }
            "playlist" => {
                let playlist = self.playlist(arg).filter(|p| p.rules.is_null())?;
                let (changed, ids) = self.data::<Lists>("lists")?.get(arg)?;
                if changed.is_empty() || *changed != playlist.changed {
                    return None;
                }
                let songs = ids.iter().map(|id| catalog.song(id).cloned());
                Arc::new((playlist.clone(), songs.collect::<Option<Vec<Song>>>()?))
            }
            "genres" => {
                let names = albums.iter().flat_map(Album::genre_names);
                let names: HashSet<_> = names.filter(|name| !name.is_empty()).collect();
                let mut names: Vec<_> = names.into_iter().collect();
                names.sort_by_cached_key(|name| (name.to_lowercase(), *name));
                let genre = |name: &str| crate::api::Genre { name: name.into() };
                Arc::new(names.into_iter().map(genre).collect::<Vec<_>>())
            }
            "genre" => {
                let has_genre = |&i: &u32| {
                    let mut names = albums[i as usize].genre_names();
                    names.any(|name| name.eq_ignore_ascii_case(arg))
                };
                let order = catalog.order("albums:newest")?;
                Arc::new(order.iter().copied().filter(has_genre).collect::<Vec<_>>())
            }
            "artist" => {
                let mut artist = artists.iter().find(|a| *a.id == *arg)?.clone();
                let albums = catalog.releases(arg);
                artist.song_count = albums.iter().map(|a| a.song_count).sum();
                Arc::new((artist, albums))
            }
            "top" => {
                let ranks = songs.iter().map(|s| has_artist(&s).then_some(0));
                let top = crate::api::top(songs, 10, ranks, |s| s.play_count);
                Arc::new(top.map(|i| songs[i].clone()).collect::<Vec<_>>())
            }
            "appears" => {
                let songs = songs.iter().filter(has_artist);
                let ids: HashSet<&str> = songs.map(|s| &*s.album_id).collect();
                let on = |a: &&Album| ids.contains(&*a.id) && !a.by(arg);
                let mut albums: Vec<Album> = albums.iter().filter(on).cloned().collect();
                albums.sort_by_key(|a| Reverse(a.year));
                Arc::new(albums)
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
                let songs = catalog.map(|c| c.album_songs(id));
                Arc::new((self.find_album(id)?, songs.unwrap_or_default()))
            }
            "artist" => {
                let albums = catalog.map(|c| c.releases(id));
                Arc::new((self.find_artist(id)?.clone(), albums.unwrap_or_default()))
            }
            "playlist" => Arc::new((self.playlist(id)?.clone(), Vec::<Song>::new())),
            _ => return None,
        })
    }
}
