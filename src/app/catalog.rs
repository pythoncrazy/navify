use std::cmp::Reverse;

use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

use anyhow::Context;
use icu_normalizer::DecomposingNormalizerBorrowed;
use memchr::memmem::Finder;

use super::*;

const INDEX_VERSION: u32 = 6;
const LYRICS_VERSION: u32 = 5;
const LYRICS_PAGE: usize = 500;
const LYRIC_HITS: usize = 50;
const ARTICLES: &str = "the el la los las le les os as o a";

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
pub struct LyricsLoad {
    pub status: String,
    turn: u64,
    pub(super) head: String,
    pub(super) done: String,
}

pub(crate) struct Catalog {
    pub(crate) data: Arc<Trio>,
    pub(super) marks: String,
    search_text: crate::api::Hay,
    albums_by_id: Vec<u32>,
    songs_by_id: Vec<u32>,
    songs_by_album: Vec<u32>,
    orders: RefCell<HashMap<String, Arc<Vec<u32>>>>,
    pub(super) likes: Option<[HashSet<Id>; 3]>,
}

impl Catalog {
    pub(super) fn new(marks: String, data: Trio) -> Self {
        let (_, albums, songs) = &data;
        Self {
            marks,
            search_text: crate::api::hay(&data),
            albums_by_id: by_key(albums, range(albums.len()), |a| &a.id),
            songs_by_id: by_key(songs, range(songs.len()), |s| &s.id),
            songs_by_album: by_key(songs, range(songs.len()), |s| {
                (&s.album_id, s.disc, s.track)
            }),
            orders: Default::default(),
            likes: None,
            data: Arc::new(data),
        }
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
            "songs:name" => by_text(songs, range(songs.len()), |s| (&s.title, false)),
            "songs:album" => by_text(songs, self.songs_by_album.clone(), |s| (&s.album, true)),
            "songs:artist" => by_text(songs, by("songs:album"), |s| (&s.artist, true)),
            "songs:year" => by_key(songs, by("songs:album"), |s| s.year),
            "songs:newest" => by_key(songs, range(songs.len()), |s| Reverse(&s.created)),
            "songs:random" => by_key(songs, range(songs.len()), |s| SEED.hash_one(&s.id)),
            "albums:newest" => by_key(albums, range(albums.len()), |a| Reverse(&a.created)),
            "albums:name" => by_text(albums, range(albums.len()), |a| (&a.name, true)),
            "albums:artist" => {
                let by_artist = by_text(albums, by("albums:name"), |a| (&a.artist, true));
                by_key(albums, by_artist, |a| a.compilation)
            }
            "albums:year" => by_key(albums, by("albums:name"), |a| a.year),
            "albums:random" => by_key(albums, range(albums.len()), |a| SEED.hash_one(&a.id)),
            "artists" => by_text(artists, range(artists.len()), |a| (&a.name, true)),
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

    fn releases(&self, artist: &str) -> Vec<Album> {
        let albums = self.data.1.iter().filter(|a| a.by(artist));
        let mut albums: Vec<_> = albums.cloned().collect();
        sort_releases(&mut albums);
        albums
    }
}

pub(crate) fn range(n: usize) -> Vec<u32> {
    (0..u32::try_from(n).expect("row count")).collect()
}

fn by_key<'a, T, K: Ord>(rows: &'a [T], mut order: Vec<u32>, key: impl Fn(&'a T) -> K) -> Vec<u32> {
    order.sort_by_cached_key(|&i| key(&rows[i as usize]));
    order
}

pub(crate) fn by_text<'a, T>(
    rows: &'a [T],
    mut order: Vec<u32>,
    field: impl Fn(&'a T) -> (&'a str, bool),
) -> Vec<u32> {
    let mut text = Vec::new();
    let mut ends = Vec::with_capacity(rows.len() + 1);
    ends.push(0u32);
    let marks = '\u{300}'..='\u{36f}';
    for (field, articles) in rows.iter().map(field) {
        let start = text.len();
        if field.is_ascii() {
            text.extend(field.bytes().map(|byte| byte.to_ascii_lowercase()));
        } else {
            let chars = DecomposingNormalizerBorrowed::new_nfd().normalize_iter(field.chars());
            let chars = chars.filter(|c| !marks.contains(c));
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
        }
        if articles
            && let Some(space) = text[start..].iter().position(|&byte| byte == b' ')
            && let word = &text[start..start + space]
            && ARTICLES.split(' ').any(|a| a.as_bytes() == word)
        {
            text.drain(start..=start + space);
        }
        ends.push(u32::try_from(text.len()).expect("catalog key size"));
    }
    let key = |i: u32| &text[ends[i as usize] as usize..ends[i as usize + 1] as usize];
    order.sort_by(|&a, &b| key(a).cmp(key(b)));
    order
}

fn find_id<'a, T>(
    rows: &'a [T],
    order: &[u32],
    id: &str,
    key: impl Fn(&T) -> &str,
) -> Option<&'a T> {
    let at = order.binary_search_by(|&i| key(&rows[i as usize]).cmp(id));
    Some(&rows[order[at.ok()?] as usize])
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
    let mut parts = text.as_bytes().windows(lower.len());
    parts.any(|part| part.eq_ignore_ascii_case(lower.as_bytes()))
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

pub(super) fn search_lyrics(data: &Trio, head: &str, query: &str) -> anyhow::Result<LyricHits> {
    let words: Vec<&str> = query.split(' ').collect();
    let finders: Vec<_> = words.iter().map(Finder::new).collect();
    let phrase = Finder::new(query);
    let file = File::open(crate::api::cache_dir("lyrics"));
    let file = file.context("The lyrics are not ready.")?;
    let mut file = BufReader::with_capacity(1 << 16, file);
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
                if finders.iter().all(|word| word.find(text).is_some()) {
                    let id = std::str::from_utf8(id)?.to_owned();
                    hits.insert(id, (phrase.find(text).is_some(), start, buf.len()));
                }
            }
            _ => anyhow::bail!("A bad lyrics file"),
        }
        buf.clear();
    }
    let found = data.2.iter().filter(|s| hits.contains_key(&*s.id));
    let mut found: Vec<Song> = found.cloned().collect();
    found.sort_by_key(|s| (!hits[&*s.id].0, Reverse(s.play_count)));
    found.truncate(LYRIC_HITS);
    let mut shown = Vec::new();
    for song in &found {
        let (_, start, len) = hits[&*song.id];
        file.seek(SeekFrom::Start(start))?;
        buf.resize(len, 0);
        file.read_exact(&mut buf)?;
        let text = std::str::from_utf8(&buf)?.trim_end();
        let lines = text.splitn(3, '\t').nth(2).context("A bad lyrics file")?;
        shown.push(best_lyric(lines, query, &words));
    }
    Ok((found, shown))
}

fn best_lyric(lines: &str, query: &str, words: &[&str]) -> LyricHit {
    let lines = lines.split('\x1f').map(|line| line.split_once('\x1e'));
    let lines: Vec<_> = lines.map(Option::unwrap_or_default).collect();
    let spans = (1..=2).flat_map(|n| lines.windows(n).enumerate());
    let join = |span: &[(&str, &str)], gap| span.iter().map(|l| l.1).collect::<Vec<_>>().join(gap);
    let score = |span: &[(&str, &str)]| {
        let text = crate::api::fold(&join(span, " "));
        let has = words.iter().filter(|w| text.contains(*w)).count();
        (text.contains(query), has, 2 - span.len())
    };
    let best = spans.rev().max_by_key(|&(_, span)| score(span));
    let (first, best) = best.unwrap_or_default();
    let fold = |n: usize| lines.get(n).map(|l| crate::api::fold(l.1));
    let copy = (0..first).filter(|&n| fold(n) == fold(first)).count();
    let text = join(best, " / ");
    let ms = best.first().and_then(|l| l.0.parse::<f32>().ok());
    let line: Vec<&str> = text.split(' ').collect();
    let folds: Vec<String> = line.iter().map(|w| crate::api::fold(w)).collect();
    let joined = |r: std::ops::RangeInclusive<usize>| {
        let folds = folds[r].iter().filter(|f| !f.is_empty());
        folds.map(String::as_str).collect::<Vec<_>>().join(" ")
    };
    let mut marks = vec![false; line.len()];
    for i in 0..line.len() {
        let end = (i..line.len()).find(|&j| joined(i..=j).contains(query));
        if let Some(end) = end.filter(|&j| !joined(i + 1..=j).contains(query)) {
            marks[i..=end].fill(true);
        }
    }
    if !marks.contains(&true) {
        let starts = |f: &String| words.iter().any(|w| f.starts_with(w));
        marks = folds.iter().map(|f| !f.is_empty() && starts(f)).collect();
    }
    LyricHit {
        time: ms.map(|ms| ms / 1000.0),
        copy,
        words: line.into_iter().map(String::from).zip(marks).collect(),
    }
}

fn with_new_counts(data: &Trio, played: &[serde_json::Value], rated: &[serde_json::Value]) -> Trio {
    let rows = played.iter().chain(rated);
    let rows = rows.filter_map(|row| Some((row["id"].as_str()?, row)));
    let rows: HashMap<_, _> = rows.collect();
    let mut data = data.clone();
    let songs = data.2.iter_mut();
    for (row, song) in songs.filter_map(|s| Some((rows.get(&*s.id)?, s))) {
        song.play_count = row["playCount"].as_u64().unwrap_or_default() as u32;
        song.user_rating = row["rating"].as_u64().unwrap_or_default() as u8;
    }
    data
}

impl App {
    pub(super) fn find_songs<'a>(&'a self, ids: &'a [Id]) -> Vec<Option<&'a Song>> {
        let wanted: HashSet<&Id> = ids.iter().collect();
        let pages = self.cache.values().filter_map(|(_, page)| song_list(page));
        let liked = self.data::<Lib>("lib").map_or(&[][..], |l| &l.songs[..]);
        let songs = pages.flat_map(|(songs, _)| songs).chain(self.queue.iter());
        let songs = songs.chain(&self.recent).chain(liked);
        let mut songs = songs.filter(|s| wanted.contains(&s.id));
        let mut found = HashMap::with_capacity(wanted.len());
        while found.len() < wanted.len()
            && let Some(song) = songs.next()
        {
            found.entry(&song.id).or_insert(song);
        }
        let indexed = |id| self.catalog.as_ref()?.song(id);
        let song = |id: &'a Id| found.get(id).copied().or_else(|| indexed(id));
        ids.iter().map(song).collect()
    }

    pub(super) fn find_album(&self, id: &str) -> Option<&Album> {
        let mut cached = self.cache.values().flat_map(|(_, page)| {
            let home = page.downcast_ref::<Home>().into_iter().flatten();
            let lists = album_list(page).into_iter();
            lists.chain(home.map(Vec::as_slice)).flatten()
        });
        let album = cached.find(|a| *a.id == *id);
        album.or_else(|| self.catalog.as_ref()?.album(id))
    }

    pub fn find_artist(&self, id: &str) -> Option<&Artist> {
        let pages = self.cache.values().map(|(_, page)| page);
        let artists = pages.filter_map(artist_list).flatten();
        let mut same = artists.filter(|a| *a.id == *id);
        let complete = same.clone().find(|a| !a.music_brainz_id.is_empty());
        let artist = complete.or_else(|| same.next());
        artist.or_else(|| self.catalog.as_ref()?.data.0.iter().find(|a| *a.id == *id))
    }

    pub(super) fn load_index(&mut self) -> Effect {
        let s = self.session.as_ref().filter(|s| s.server.native)?;
        self.home_wait = Some(false);
        let server = s.server.id.clone();
        let read = move || {
            let read = || read_snapshot::<Trio>("index", &server, INDEX_VERSION);
            let mut index = crate::api::POOL.sync_scope(Default::default(), read)?;
            let (artists, albums, songs) = &mut index.data;
            artists.shrink_to_fit();
            albums.shrink_to_fit();
            songs.shrink_to_fit();
            crate::api::trim();
            Some(Catalog::new(index.scan, index.data))
        };
        let set = |a: &mut App, catalog: Option<Catalog>| {
            let pages = catalog.map(|catalog| a.set_catalog(catalog));
            let home = a.home_wait.take() == Some(true);
            let home = home.then(|| a.request("home", 0)).flatten();
            batch![pages, home, a.check_index()]
        };
        self.ask(|_| off(read), set)
    }

    pub(super) fn lyrics_head(&self) -> Option<String> {
        let s = self.session.as_ref().filter(|s| s.server.native)?;
        let scan = self.catalog.as_ref()?.marks.split('\n').next()?;
        Some(format!("{LYRICS_VERSION}\t{}\t{scan}", s.server.id))
    }

    pub(super) fn load_lyrics(&mut self) -> Effect {
        let head = self.lyrics_head();
        let head = head.filter(|_| self.cfg.settings.lyrics_search);
        if let Some(head) = &head
            && (*head == self.lyrics.head || *head == self.lyrics.done)
        {
            return None;
        }
        self.lyrics.turn += 1;
        (self.lyrics.head, self.lyrics.done) = (head.clone().unwrap_or_default(), String::new());
        let (path, turn) = (crate::api::cache_dir("lyrics"), self.lyrics.turn);
        let drop_parts = || {
            let dir = crate::api::cache_dir("");
            for file in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let name = file.file_name();
                if name.to_string_lossy().starts_with("lyrics.part") {
                    let _ = std::fs::remove_file(file.path());
                }
            }
        };
        if !self.cfg.settings.lyrics_search {
            self.lyrics.status.clear();
            let remove = move || (drop_parts(), std::fs::remove_file(path));
            return Some(Task::future(off(remove)).discard());
        }
        let Some(head) = head else {
            self.lyrics.status = "The lyrics load after the library index.".into();
            return None;
        };
        let read = move |_| {
            off(move || {
                drop_parts();
                let mut lines = BufReader::new(File::open(path).ok()?).lines();
                (lines.next()?.ok()? == head).then(|| lines.count())
            })
        };
        self.ask(read, move |a, songs| match songs {
            _ if turn != a.lyrics.turn => None,
            Some(songs) => a.lyrics_ready(songs),
            None => a.lyrics_step(turn, None, 0, 0),
        })
    }

    pub(super) fn lyrics_ready(&mut self, songs: usize) -> Effect {
        self.lyrics.status = format!("The lyrics of {songs} songs are ready.");
        self.lyrics.done = std::mem::take(&mut self.lyrics.head);
        let words = self.cache.keys().filter(|key| key.starts_with("words:"));
        self.stale.extend(words.cloned());
        Some(self.request_all(self.page_keys()))
    }

    fn lyrics_step(
        &mut self,
        turn: u64,
        out: Option<BufWriter<File>>,
        start: usize,
        songs: usize,
    ) -> Effect {
        if turn != self.lyrics.turn {
            return None;
        }
        let Some(head) = self.lyrics_head() else {
            self.lyrics.head.clear();
            return None;
        };
        let part = crate::api::cache_dir("lyrics").with_extension(format!("part{turn}"));
        let file = part.clone();
        let load = move |s: Session| async move {
            let (lines, rows, total) = s.lyrics_page(start, LYRICS_PAGE).await?;
            let write = move || {
                let mut out = match out {
                    Some(out) => out,
                    None => {
                        std::fs::create_dir_all(file.parent().expect("a cache folder"))?;
                        let mut out = BufWriter::new(File::create(file)?);
                        writeln!(out, "{head}")?;
                        out
                    }
                };
                lines.iter().try_for_each(|line| writeln!(out, "{line}"))?;
                std::io::Result::Ok((out, rows, total, lines.len()))
            };
            anyhow::Ok(off(write).await?)
        };
        let sent = Instant::now();
        self.ask(load, move |a, result| {
            let remove = |part| Task::future(off(move || std::fs::remove_file(part))).discard();
            let (out, rows, total, found) = match result {
                _ if turn != a.lyrics.turn => return Some(remove(part)),
                Ok(step) => step,
                Err(e) => {
                    a.lyrics.status = format!("Could not load the lyrics. {e}");
                    a.lyrics.head.clear();
                    let renew = is_expired(&e).then(|| {
                        a.index_due = Some(Instant::now());
                        a.renew_session("lib".into(), sent)
                    });
                    return batch![remove(part), renew.flatten()];
                }
            };
            let (start, songs) = (start + rows, songs + found);
            if rows == LYRICS_PAGE {
                a.lyrics.status = format!("Loading the lyrics: {start} of {total} songs.");
                return a.lyrics_step(turn, Some(out), start, songs);
            }
            a.save_lyrics(turn, out, part, songs)
        })
    }

    fn save_lyrics(
        &mut self,
        turn: u64,
        out: BufWriter<File>,
        part: PathBuf,
        songs: usize,
    ) -> Effect {
        let path = crate::api::cache_dir("lyrics");
        let finish = move |_| {
            off(move || {
                out.into_inner()?.sync_all()?;
                crate::api::trim();
                std::fs::rename(part, path)
            })
        };
        self.ask(finish, move |a, done| match done {
            _ if turn != a.lyrics.turn => None,
            Ok(()) => a.lyrics_ready(songs),
            Err(e) => {
                a.lyrics.status = format!("Could not save the lyrics. {e}");
                a.lyrics.head.clear();
                None
            }
        })
    }

    pub(super) fn check_index(&mut self) -> Effect {
        self.session.as_ref().filter(|s| s.server.native)?;
        self.index_due = Some(Instant::now() + STALE);
        let old = self.catalog.as_ref().filter(|c| !c.marks.is_empty());
        let old = old.map(|c| (c.marks.clone(), c.data.clone()));
        let fresh = old.is_none();
        let check = move |s: Session| async move {
            let old_marks = old.as_ref().map_or("", |(marks, _)| marks.as_str());
            let mut old_marks = old_marks.split('\n');
            let mut next = || old_marks.next().unwrap_or_default();
            let (old_scan, old_play, old_rating) = (next(), next(), next());
            let data = iced::futures::future::OptionFuture::from(fresh.then(|| s.everything()));
            let data = async { data.await.transpose() };
            let played = s.newer("play_date", "playDate", old_play, fresh);
            let rated = s.newer("rated_at", "ratedAt", old_rating, fresh);
            let (scan, data, (play, played), (rating, rated)) =
                tokio::try_join!(s.scanned(), data, played, rated)?;
            let Some(scan) = scan else { return Ok(None) };
            let rescanned = scan != old_scan;
            let marks = format!("{scan}\n{play}\n{rating}");
            let data = match (data, old) {
                (Some(data), _) => data,
                (None, Some((old_marks, _))) if old_marks == marks => return Ok(None),
                (None, Some((_, data))) if !rescanned => with_new_counts(&data, &played, &rated),
                _ => s.everything().await?,
            };
            Ok(Some(off(move || Catalog::new(marks, data)).await))
        };
        let sent = Instant::now();
        self.ask(check, move |a, result| match result {
            Ok(catalog) => {
                let pages = catalog.and_then(|catalog: Catalog| {
                    let (marks, data) = (catalog.marks.clone(), catalog.data.clone());
                    let save = a.save_snapshot("index", INDEX_VERSION, marks, || data);
                    batch![a.set_catalog(catalog), save]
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

    pub(super) fn set_catalog(&mut self, catalog: Catalog) -> Task<Message> {
        let mut pages = Task::none();
        self.keep_picked(
            |_, _| true,
            |a| {
                a.catalog = Some(catalog);
                pages = a.refresh_pages(true);
            },
        );
        pages
    }

    pub(super) fn refresh_pages(&mut self, new_catalog: bool) -> Task<Message> {
        let page = self.cache.get("lib").map(|(_, page)| page.clone());
        let lib = page.as_ref().and_then(|page| page.downcast_ref::<Lib>());
        if let (Some(lib), Some(catalog)) = (lib, &mut self.catalog) {
            catalog.likes = Some([ARTIST, ALBUM, SONG].map(|kind| lib.ids(kind)));
        }
        if let Some(new) = new_catalog.then(|| self.known_data("home")).flatten() {
            let new = new.downcast_ref::<Home>().expect("home lists");
            let new = (new[1].clone(), new[3].clone());
            self.edit::<Home>("home", |home| (home[1], home[3]) = new);
        }
        let shown = self.key_of(&self.route);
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
            new_catalog || new.is_some_and(|p| p.changed == old.changed || *key == shown)
        });
        let artist = shown.strip_prefix("artist:");
        let parts = artist.map(|id| ["top", "appears"].map(|kind| format!("{kind}:{id}")));
        let keys = [shown.clone()]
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
        let (artists, albums, songs) = &*catalog.data;
        let (kind, arg) = key.split_once(':').unwrap_or((key, ""));
        let has_artist =
            |s: &&Song| *s.artist_id == *arg || s.artists.iter().any(|a| *a.id == *arg);
        Some(match kind {
            "search" => {
                let text = &catalog.search_text;
                Arc::new(crate::api::find(&catalog.data, text, arg, SEARCH_HITS))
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
                let names = albums.iter().rev().flat_map(Album::genre_names);
                let names: BTreeMap<_, _> = names.map(|name| (name.to_lowercase(), name)).collect();
                let names = names.into_values().filter(|name| !name.is_empty());
                let genres = names.map(|name| crate::api::Genre { name: name.into() });
                Arc::new(genres.collect::<Vec<_>>())
            }
            "genre" => {
                let arg = arg.to_lowercase();
                let has_genre = |&i: &u32| {
                    let mut names = albums[i as usize].genre_names();
                    names.any(|name| name.to_lowercase() == arg)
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
        if self.cache.get(key).is_some_and(|(_, v)| !v.is::<String>()) {
            return None;
        }
        Some(match kind {
            "album" => {
                let songs = self.catalog.iter().flat_map(|c| {
                    let song = |&i: &u32| &c.data.2[i as usize];
                    let order = &c.songs_by_album;
                    let start = order.partition_point(|i| &*song(i).album_id < id);
                    order[start..].iter().map(song)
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
