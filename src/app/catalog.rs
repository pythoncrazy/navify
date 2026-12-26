use std::cmp::Reverse;

use icu_normalizer::DecomposingNormalizerBorrowed;

use super::*;

const INDEX_VERSION: u32 = 7;
pub(super) const SCAN_RETRY: Duration = Duration::from_secs(15);
const ARTICLES: [&[u8]; 11] = [
    b"the", b"el", b"la", b"los", b"las", b"le", b"les", b"os", b"as", b"o", b"a",
];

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

impl Lib {
    pub(super) fn ids(&self, kind: usize) -> HashSet<Id> {
        match kind {
            ARTIST => self.artists.iter().map(|a| a.id.clone()).collect(),
            ALBUM => self.albums.iter().map(|a| a.id.clone()).collect(),
            _ => self.songs.iter().map(|s| s.id.clone()).collect(),
        }
    }
}

#[derive(Default)]
pub(crate) struct Catalog {
    pub(crate) data: Arc<Trio>,
    pub(super) marks: String,
    search_text: RefCell<Option<(Instant, crate::api::Hay)>>,
    artists_by_id: Vec<u32>,
    albums_by_id: Vec<u32>,
    pub(super) songs_by_id: Arc<Vec<u32>>,
    songs_by_album: Vec<u32>,
    pub(crate) max_duration: f32,
    pub(crate) max_plays: u32,
    orders: RefCell<HashMap<String, Arc<Vec<u32>>>>,
    pub(super) likes: Option<[HashSet<Id>; 3]>,
}

impl Catalog {
    pub(super) fn new(marks: String, mut data: Trio) -> Self {
        let (artists, albums, songs) = &data;
        let n = songs.len();
        let by_album = || by_key(songs, range(n), |s| (&s.album_id, s.disc, s.track));
        let by_id = || by_key(songs, range(n), |s| &s.id);
        let rest = || {
            let a = by_key(artists, range(artists.len()), |a| &a.id);
            let b = by_key(albums, range(albums.len()), |a| &a.id);
            let (d, p) = songs.iter().fold((0.0f32, 0u32), |(d, p), s| {
                (d.max(s.duration), p.max(s.play_count))
            });
            (a, b, d, p)
        };
        let (songs_by_id, songs_by_album, (artists_by_id, albums_by_id, max_duration, max_plays)) =
            if n >= 1000 {
                std::thread::scope(|s| {
                    let (al, id, r) = (s.spawn(by_album), s.spawn(by_id), rest());
                    let (id, al) = (id.join().expect("song id"), al.join().expect("song album"));
                    (id, al, r)
                })
            } else {
                (by_id(), by_album(), rest())
            };
        let mut prev: Option<(Arc<str>, Option<Arc<str>>)> = None;
        for &i in &songs_by_album {
            let song = &mut data.2[i as usize];
            if song.cover.contains('#') {
                continue;
            }
            if prev.as_ref().is_none_or(|(id, _)| *id != song.cover) {
                let found = find_id(&data.1, &albums_by_id, &song.cover, |a| &a.id);
                let found = found.filter(|a| a.cover.contains('#'));
                prev = Some((song.cover.clone(), found.map(|a| a.cover.clone())));
            }
            if let Some((_, Some(cover))) = &prev {
                song.cover.clone_from(cover);
            }
        }
        let mut c = Self::default();
        (c.marks, c.data, c.max_duration, c.max_plays) =
            (marks, Arc::new(data), max_duration, max_plays);
        (c.artists_by_id, c.albums_by_id) = (artists_by_id, albums_by_id);
        (c.songs_by_id, c.songs_by_album) = (Arc::new(songs_by_id), songs_by_album);
        c
    }

    pub(super) fn order(&self, key: &str) -> Option<Arc<Vec<u32>>> {
        if let Some(order) = self.orders.borrow().get(key) {
            return Some(order.clone());
        }
        use std::hash::{BuildHasher, RandomState};
        static SEED: LazyLock<RandomState> = LazyLock::new(Default::default);
        let (artists, albums, songs) = &*self.data;
        let by = |key| Vec::clone(&self.order(key).expect("catalog order"));
        let order = Arc::new(match key {
            "songs:name" => by_text_at(range(songs.len()), |i| (&songs[i].title, false)),
            "songs:album" => by_text_at(self.songs_by_album.clone(), |i| (&songs[i].album, true)),
            "songs:artist" => by_text_at(by("songs:album"), |i| (&songs[i].artist, true)),
            "songs:year" => by_key(songs, by("songs:album"), |s| s.year),
            "songs:newest" => by_key(songs, range(songs.len()), |s| Reverse(&s.created)),
            "songs:random" => by_key(songs, range(songs.len()), |s| SEED.hash_one(&s.id)),
            "albums:newest" => by_key(albums, range(albums.len()), |a| Reverse(&a.created)),
            "albums:name" => by_text_at(range(albums.len()), |i| (&albums[i].name, true)),
            "albums:artist" => {
                let by_artist = by_text_at(by("albums:name"), |i| (&albums[i].artist, true));
                by_key(albums, by_artist, |a| a.compilation)
            }
            "albums:year" => by_key(albums, by("albums:name"), |a| a.year),
            "albums:random" => by_key(albums, range(albums.len()), |a| SEED.hash_one(&a.id)),
            "artists" => by_text_at(range(artists.len()), |i| (&artists[i].name, true)),
            _ => return None,
        });
        self.orders.borrow_mut().insert(key.into(), order.clone());
        Some(order)
    }

    pub(super) fn song(&self, id: &str) -> Option<&Song> {
        find_id(&self.data.2, &self.songs_by_id, id, |s| &s.id)
    }

    pub(super) fn album(&self, id: &str) -> Option<&Album> {
        find_id(&self.data.1, &self.albums_by_id, id, |a| &a.id)
    }

    pub(super) fn artist(&self, id: &str) -> Option<&Artist> {
        find_id(&self.data.0, &self.artists_by_id, id, |a| &a.id)
    }

    pub(super) fn home(&self) -> [Vec<Album>; 2] {
        ["albums:newest", "albums:random"].map(|key| {
            let order = self.order(key).expect("album order");
            let album = |&i: &u32| self.data.1[i as usize].clone();
            order.iter().take(HOME_ROW).map(album).collect()
        })
    }

    fn releases(&self, artist: &str) -> Vec<Album> {
        let albums = self.data.1.iter().filter(|a| a.by(artist));
        let mut albums: Vec<_> = albums.cloned().collect();
        sort_releases(&mut albums);
        albums
    }

    pub(super) fn trim_search(&self, now: Instant) -> bool {
        let mut slot = self.search_text.borrow_mut();
        let stale = slot
            .as_ref()
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) >= STALE);
        if stale {
            *slot = None;
        }
        stale
    }
}

pub(crate) fn range(n: usize) -> Vec<u32> {
    (0..u32::try_from(n).expect("row count")).collect()
}

fn by_key<'a, T, K: Ord>(rows: &'a [T], mut order: Vec<u32>, key: impl Fn(&'a T) -> K) -> Vec<u32> {
    order.sort_by_cached_key(|&i| key(&rows[i as usize]));
    order
}

pub(crate) fn by_text_at<'a>(
    mut order: Vec<u32>,
    field: impl Fn(usize) -> (&'a str, bool),
) -> Vec<u32> {
    let mut text = Vec::with_capacity(order.len().saturating_mul(16).min(1 << 20));
    let mut keyed = Vec::with_capacity(order.len());
    let mut prev: Option<(*const u8, usize, bool, u32, u32)> = None;
    let mut seen: hashbrown::HashMap<(*const u8, usize), (u32, u32)> = hashbrown::HashMap::new();
    let is_art = |w: &[u8]| ARTICLES.iter().any(|a| a.eq_ignore_ascii_case(w));
    for &i in &order {
        let (field, articles) = field(i as usize);
        let key = (field.as_ptr(), field.len());
        let hit = prev
            .filter(|&(p, l, a, ..)| (p, l, a) == (key.0, key.1, articles))
            .map(|(.., s, e)| (s, e))
            .or_else(|| articles.then(|| seen.get(&key).copied()).flatten());
        if let Some((s, e)) = hit {
            prev = Some((key.0, key.1, articles, s, e));
            keyed.push((i, s, e));
            continue;
        }
        let start = text.len();
        if field.is_ascii() {
            let b = field.as_bytes();
            let sp = articles.then(|| memchr::memchr(b' ', b)).flatten();
            let cut = sp.filter(|&p| is_art(&b[..p])).map_or(0, |p| p + 1);
            text.extend(b[cut..].iter().map(u8::to_ascii_lowercase));
        } else {
            let chars = DecomposingNormalizerBorrowed::new_nfd().normalize_iter(field.chars());
            let chars = chars.filter(|c| !('\u{300}'..='\u{36f}').contains(c));
            for c in chars.flat_map(char::to_lowercase) {
                let mut utf8 = [0; 4];
                let plain = match c {
                    _ if "‘’‛′".contains(c) => "'",
                    _ if "＂〃ˮײ᳓″‶˶ʺ“”˝‟".contains(c) => "\"",
                    _ if "‐–—−―".contains(c) => "-",
                    _ => crate::api::latin(c).unwrap_or_else(|| c.encode_utf8(&mut utf8)),
                };
                text.extend(plain.bytes());
            }
            if articles
                && let Some(p) = memchr::memchr(b' ', &text[start..])
                && is_art(&text[start..start + p])
            {
                text.drain(start..=start + p);
            }
        }
        let (s, e) = (row32(start), row32(text.len()));
        prev = Some((key.0, key.1, articles, s, e));
        if articles {
            seen.insert(key, (s, e));
        }
        keyed.push((i, s, e));
    }
    keyed.sort_by(|a, b| match (a.1, a.2) == (b.1, b.2) {
        true => std::cmp::Ordering::Equal,
        false => text[a.1 as usize..a.2 as usize].cmp(&text[b.1 as usize..b.2 as usize]),
    });
    order.clear();
    order.extend(keyed.into_iter().map(|(i, _, _)| i));
    order
}

fn find_at<T>(rows: &[T], order: &[u32], id: &str, key: impl Fn(&T) -> &str) -> Option<usize> {
    let at = order.binary_search_by(|&i| key(&rows[i as usize]).cmp(id));
    Some(order[at.ok()?] as usize)
}

fn find_id<'a, T>(
    rows: &'a [T],
    order: &[u32],
    id: &str,
    key: impl Fn(&T) -> &str,
) -> Option<&'a T> {
    Some(&rows[find_at(rows, order, id, key)?])
}

pub(super) fn sort_releases(albums: &mut [Album]) {
    fn date<'a>(a: &'a Album, buf: &'a mut [u8; 10]) -> &'a [u8] {
        let (mut i, mut n) = (10, a.year);
        while n > 0 || 10 - i < 4 {
            i -= 1;
            buf[i] = b'0' + (n % 10) as u8;
            n /= 10;
        }
        a.release_date.as_bytes().max(&buf[i..])
    }
    albums.sort_by(|a, b| date(b, &mut [0; 10]).cmp(date(a, &mut [0; 10])));
}

pub(crate) fn same_genre(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(b)
    } else {
        a.to_lowercase() == b.to_lowercase()
    }
}

pub(crate) fn contains(text: &str, lower: &str) -> bool {
    if lower.is_empty() {
        return true;
    }
    if !text.is_ascii() || lower.len() > 32 {
        return text.to_lowercase().contains(lower);
    }
    let mut parts = text.as_bytes().windows(lower.len());
    parts.any(|part| part.eq_ignore_ascii_case(lower.as_bytes()))
}

fn page_albums(page: &AnyData) -> impl Iterator<Item = &Album> {
    let list = (|| -> Option<&[Album]> {
        list_in! { page;
            Page<Album>, (a, _) => a; Trio, (_, a, _) => a; ArtistPage, (_, a) => a;
            Vec<Album>, a => a; Lib, l => &l.albums;
            AlbumPage, (a, _) => std::slice::from_ref(a);
        }
    })();
    let home = page.downcast_ref::<Home>().into_iter().flatten();
    list.into_iter().chain(home.map(Vec::as_slice)).flatten()
}

impl App {
    pub(super) fn find_songs<'a>(&'a self, ids: &'a [Id]) -> Vec<Option<&'a Song>> {
        let c = self.catalog.as_ref();
        let mut out: Vec<_> = ids.iter().map(|id| c?.song(id)).collect();
        let missing = ids.iter().zip(&out);
        let wanted = missing.filter_map(|(id, h)| h.is_none().then_some(id));
        let wanted: HashSet<_> = wanted.collect();
        if wanted.is_empty() {
            return out;
        }
        let pages = self.pages.all().filter_map(song_list);
        let liked = self.data::<Lib>("lib").map_or(&[][..], |l| &l.songs[..]);
        let songs = pages.flat_map(|(s, _)| s).chain(self.queue.iter());
        let songs = songs.chain(&self.recent).chain(liked);
        let mut songs = songs.filter(|s| wanted.contains(&s.id));
        let mut found = HashMap::with_capacity(wanted.len());
        while found.len() < wanted.len()
            && let Some(song) = songs.next()
        {
            found.entry(&song.id).or_insert(song);
        }
        for (id, hit) in ids.iter().zip(&mut out) {
            *hit = hit.or_else(|| found.get(id).copied());
        }
        out
    }

    pub(super) fn find_album(&self, id: &str) -> Option<&Album> {
        let mut albums = self.pages.all().flat_map(page_albums);
        let cat = self.catalog.as_ref().and_then(|c| c.album(id));
        cat.or_else(|| albums.find(|a| *a.id == *id))
    }

    pub fn find_artist(&self, id: &str) -> Option<&Artist> {
        if let Some(artist) = self.catalog.as_ref().and_then(|c| c.artist(id)) {
            return Some(artist);
        }
        fn list(page: &AnyData) -> Option<&[Artist]> {
            list_in! { page;
                Lib, l => &l.artists; Page<Artist>, (a, _) => a; Trio, (a, _, _) => a;
                ArtistPage, (a, _) => std::slice::from_ref(a); Vec<Artist>, a => a;
                (Vec<Artist>, Vec<Song>), (a, _) => a; Info, i => &i.similar;
            }
        }
        let artists = self.pages.all().filter_map(list).flatten();
        let mut same = artists.filter(|a| *a.id == *id);
        let complete = same.clone().find(|a| !a.music_brainz_id.is_empty());
        complete.or_else(|| same.next())
    }

    pub(crate) fn artist_name(&self, id: &str) -> Option<Arc<str>> {
        if let Some(a) = self.find_artist(id)
            && !a.name.is_empty()
        {
            return Some(a.name.clone());
        }
        let by_id = |a: &Artist| (*a.id == *id && !a.name.is_empty()).then(|| a.name.clone());
        let in_album = |a: &Album| {
            let hit = a.album_artists.iter().chain(&*a.artists).find_map(by_id);
            hit.or_else(|| (*a.artist_id == *id && !a.artist.is_empty()).then(|| a.artist.clone()))
        };
        let in_song = |s: &Song| {
            let hit = s.artists.iter().find_map(by_id);
            hit.or_else(|| (*s.artist_id == *id && !s.artist.is_empty()).then(|| s.artist.clone()))
        };
        let direct = self.queue.iter().chain(&self.recent).find_map(in_song);
        direct.or_else(|| {
            self.pages.all().find_map(|page| {
                let hit = page_albums(page).find_map(in_album);
                hit.or_else(|| song_list(page)?.0.iter().find_map(in_song))
            })
        })
    }

    pub(super) fn load_index(&mut self) -> Effect {
        let s = self.session.as_ref().filter(|s| s.server.native)?;
        let server = s.server.id.clone();
        let read = move || {
            let (scan, data) =
                decode_index(&inflate("index", INDEX_MAGIC)?, &server, INDEX_VERSION)?;
            crate::api::trim();
            Some(Catalog::new(scan, data))
        };
        self.perform(off(read), |a, loaded| {
            let pages = loaded.map(|c| a.set_catalog(c));
            batch![pages, a.check_index()]
        })
    }

    pub(super) fn check_index(&mut self) -> Effect {
        self.native().then_some(())?;
        self.index_due = Some(Instant::now() + STALE);
        let old = self.catalog.as_ref().filter(|c| !c.marks.is_empty());
        let old = old.map(|c| (c.marks.clone(), c.data.clone(), c.songs_by_id.clone()));
        let fresh = old.is_none();
        let had_rating = self.edits.items.keys().any(|(k, _)| *k == RATINGS);
        let rating_seq = self.edits.rating_seq;
        let check = move |s: Session| async move {
            let Some(scan) = s.scanned().await? else {
                return Ok((true, None));
            };
            let old_marks = old.as_ref().map_or("", |(m, ..)| m.as_str());
            let mut parts = old_marks.split('\n').skip(1);
            let (old_play, old_rating) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            let data = crate::api::opt(fresh.then(|| s.everything()));
            let played = s.newer("play_date", "playDate", old_play, fresh);
            let rated = s.newer("rated_at", "ratedAt", old_rating, fresh);
            let (data, (play, played), (rating, rated)) = tokio::try_join!(data, played, rated)?;
            let marks = format!("{scan}\n{play}\n{rating}");
            if data.is_none()
                && let Some((old_marks, orig, by_id)) = old
            {
                if old_marks == marks {
                    return Ok((false, None));
                }
                if old_marks.split('\n').next() == Some(scan.as_str()) {
                    let patch = move || {
                        let (mut data, mut patched) = ((*orig).clone(), Vec::new());
                        for row in played.iter().chain(&rated) {
                            let hit = row["id"]
                                .as_str()
                                .and_then(|id| find_at(&data.2, &by_id, id, |s| &s.id));
                            if let Some(i) = hit {
                                let s = &mut data.2[i];
                                s.play_count = row["playCount"].as_u64().unwrap_or(0) as u32;
                                s.user_rating = row["rating"].as_u64().unwrap_or(0) as u8;
                                patched.push(s.id.clone());
                            }
                        }
                        let max_plays = data.2.iter().map(|s| s.play_count).max().unwrap_or(0);
                        (marks, data, orig, patched, max_plays)
                    };
                    return Ok((false, Some(Err(off(patch).await))));
                }
            }
            let data = match data {
                Some(data) => data,
                None => s.everything().await?,
            };
            Ok((
                false,
                Some(Ok(off(move || Catalog::new(marks, data)).await)),
            ))
        };
        let sent = Instant::now();
        self.ask(check, move |a, result| match result {
            Ok((true, _)) => {
                let due = Instant::now() + SCAN_RETRY;
                a.index_due = Some(due);
                a.perform(tokio::time::sleep(SCAN_RETRY), move |a, ()| {
                    (a.index_due == Some(due))
                        .then(|| a.check_index())
                        .flatten()
                })
            }
            Ok((false, update)) => {
                let pages = update.and_then(|update| {
                    let sync = !had_rating && a.edits.rating_seq == rating_seq;
                    let swap = match update {
                        Ok(c) => {
                            if sync {
                                a.edits.ratings.clear();
                            }
                            a.set_catalog(c)
                        }
                        Err((marks, data, orig, patched, max_plays)) => {
                            if sync {
                                patched.iter().for_each(|id| _ = a.edits.ratings.remove(id));
                            }
                            a.swap_catalog(|old| {
                                if let Some(mut c) = old.filter(|c| Arc::ptr_eq(&c.data, &orig)) {
                                    (c.marks, c.data, c.max_plays) =
                                        (marks, Arc::new(data), max_plays);
                                    return c;
                                }
                                Catalog::new(marks, data)
                            })
                        }
                    };
                    let c = a.catalog.as_ref().expect("new catalog");
                    let save = a.save_index(INDEX_VERSION, c.marks.clone(), c.data.clone());
                    batch![swap, save]
                });
                let lyrics = a.cfg.settings.lyrics_search.then(|| a.load_lyrics());
                batch![pages, a.prefetch(), lyrics.flatten()]
            }
            Err(e) if is_expired(&e) => {
                a.index_due = Some(Instant::now());
                a.renew_session("lib".into(), sent)
            }
            Err(e) => {
                if error_kind(&e) == Some(std::io::ErrorKind::NotConnected) {
                    a.index_due = Some(Instant::now());
                }
                Some(a.toast(&format!("Could not load the library index. {e}")))
            }
        })
    }

    fn swap_catalog(&mut self, build: impl FnOnce(Option<Catalog>) -> Catalog) -> Task<Message> {
        self.keep_picked(
            |_, _| true,
            |a| {
                let c = build(a.catalog.take());
                a.edits
                    .plays
                    .retain(|id, &mut n| c.song(id).is_some_and(|s| n > s.play_count));
                a.catalog = Some(c);
                a.refresh_pages(true)
            },
        )
    }

    pub(super) fn set_catalog(&mut self, catalog: Catalog) -> Task<Message> {
        self.swap_catalog(|_| catalog)
    }

    pub(super) fn refresh_pages(&mut self, new_catalog: bool) -> Task<Message> {
        let page = self.pages.get("lib").cloned();
        let lib = page.as_deref().and_then(|page| page.downcast_ref::<Lib>());
        if let (Some(lib), Some(catalog)) = (lib, &mut self.catalog) {
            catalog.likes = Some([ARTIST, ALBUM, SONG].map(|kind| lib.ids(kind)));
        }
        if new_catalog && self.data::<Home>("home").is_some() {
            let lists = self.catalog.as_ref().expect("new catalog").home();
            self.edit::<Home>("home", |home| [home[1], home[3]] = lists);
        }
        let shown = self.key_of(&self.route);
        self.pages.cache.retain(|key, cached| {
            if self.edits.playlists.contains_key(key) {
                return true;
            }
            let Some(id) = key.strip_prefix("playlist:") else {
                let (kind, sort) = key.split_once(':').unwrap_or((key, ""));
                let indexed = match kind {
                    "songs" | "albums" => !matches!(sort, "recent" | "frequent" | "rating"),
                    "search" => !sort.is_empty(),
                    "artists" | "genres" | "genre" | "artist" | "top" | "appears" | "playlist" => {
                        true
                    }
                    _ => false,
                };
                cached.stale |= new_catalog && matches!(kind, "folders" | "folder");
                return !new_catalog || !indexed;
            };
            let Some((old, _)) = cached.page.downcast_ref::<PlaylistPage>() else {
                return false;
            };
            let new = lib.and_then(|l| l.playlists.iter().find(|p| *p.id == *id));
            let dirty = new_catalog || new != Some(old) || old.changed.is_empty();
            cached.stale |= dirty || !old.rules.is_null();
            new_catalog || new.is_some_and(|p| p.changed == old.changed || *key == shown)
        });
        let artist = shown.strip_prefix("artist:");
        let parts = artist.map(|id| ["top", "appears"].map(|kind| format!("{kind}:{id}")));
        let skip = self.search.tab == LYRICS_TAB && shown.starts_with("search:");
        let keys = (!skip)
            .then_some(shown)
            .into_iter()
            .chain(parts.into_iter().flatten());
        let keys: Vec<_> = keys.chain(self.finder_keys()).collect();
        self.request_all(keys)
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
        let (_, albums, songs) = &*catalog.data;
        let (kind, arg) = key.split_once(':').unwrap_or((key, ""));
        let has_artist =
            |s: &&Song| *s.artist_id == *arg || s.artists.iter().any(|a| *a.id == *arg);
        Some(match kind {
            "search" => {
                let mut slot = catalog.search_text.borrow_mut();
                let (at, text) =
                    slot.get_or_insert_with(|| (Instant::now(), crate::api::hay(&catalog.data)));
                *at = Instant::now();
                Arc::new(crate::api::find(&catalog.data, text, arg, SEARCH_HITS))
            }
            "playlist" => {
                let playlist = self.playlist(arg).filter(|p| p.rules.is_null())?;
                let (changed, ids) = self.data::<Lists>("lists")?.get(arg)?;
                (!changed.is_empty() && *changed == playlist.changed).then_some(())?;
                let songs = ids.iter().map(|id| catalog.song(id).cloned());
                Arc::new((playlist.clone(), songs.collect::<Option<Vec<Song>>>()?))
            }
            "genres" => {
                use crate::api::Genre;
                let names = albums.iter().rev().flat_map(Album::genre_names);
                let names = names.filter(|n| !n.is_empty());
                let names: BTreeMap<_, _> = names.map(|n| (n.to_lowercase(), n)).collect();
                let genres = names.into_values().map(|n| Genre { name: n.into() });
                Arc::new(genres.collect::<Vec<_>>())
            }
            "genre" => {
                let order = catalog.order("albums:newest")?;
                let ok = |&i: &u32| albums[i as usize].genre_names().any(|n| same_genre(n, arg));
                Arc::new(order.iter().copied().filter(ok).collect::<Vec<_>>())
            }
            "artist" => {
                let (mut artist, albums) = (catalog.artist(arg)?.clone(), catalog.releases(arg));
                artist.song_count = albums.iter().map(|a| a.song_count).sum();
                Arc::new((artist, albums))
            }
            "top" => {
                let own = albums.iter().filter(|a| a.by(arg));
                let own: HashSet<&str> = own.map(|a| &*a.id).collect();
                let by = |s: &Song| has_artist(&s) || own.contains(&*s.album_id);
                let ranks = (0..songs.len()).filter(|&i| by(&songs[i])).map(|i| (i, 0));
                let top = crate::api::top(songs, crate::api::POPULAR, ranks, |s| s.play_count);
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
        (!self.pages.get(key).is_some_and(|p| !p.is::<String>())).then_some(())?;
        Some(match kind {
            "album" => {
                let songs = self.catalog.iter().flat_map(|c| {
                    let song = |&i: &u32| &c.data.2[i as usize];
                    let start = c
                        .songs_by_album
                        .partition_point(|i| &*song(i).album_id < id);
                    c.songs_by_album[start..].iter().map(song)
                });
                let songs = songs.take_while(|s| *s.album_id == *id).cloned();
                Arc::new((self.find_album(id)?.clone(), songs.collect::<Vec<_>>()))
            }
            "artist" => {
                let albums = self.catalog.iter().flat_map(|c| c.releases(id));
                Arc::new((self.find_artist(id)?.clone(), albums.collect::<Vec<_>>()))
            }
            "playlist" => Arc::new((self.playlist(id)?.clone(), Vec::<Song>::new())),
            _ => return None,
        })
    }
}
