use std::io::{Read, Write};

use serde_json::value::{RawValue, to_raw_value};

use super::*;
use crate::api::{Data, Genre, Rg, empty_artists, empty_str};

const SAVED_PAGES: usize = 40;
pub(super) const INDEX_MAGIC: &[u8; 4] = b"NVX2";
const MAX_INFLATE: usize = 256 << 20;

macro_rules! stored {
    ($key:expr, $m:ident) => {
        match $key.split(':').next().unwrap_or_default() {
            "home" => $m!(Home),
            "lib" => $m!(Lib, l => Arc::make_mut(&mut l.songs)),
            "album" => $m!(AlbumPage, p => p.1),
            "playlist" => $m!(PlaylistPage, p => p.1),
            "artist" => $m!(ArtistPage, p => p.1),
            "top" | "radio" => $m!(Vec<Song>, v => v),
            "info" => $m!(Info),
            "lists" => $m!(Lists),
            "banner" => $m!(String),
            "lyrics" => $m!(Vec<crate::api::Lyrics>),
            "folders" => $m!(Vec<Artist>, v => v),
            "folder" => $m!((String, Vec<Song>), p => p.1),
            _ => None,
        }
    };
}

pub(super) fn inflate(name: &str, magic: &[u8]) -> Option<Vec<u8>> {
    let raw = std::fs::read(crate::api::cache_dir(name)).ok()?;
    let data = raw.strip_prefix(magic)?;
    let (exact, body) = match magic.is_empty() {
        true => (None, data),
        false => {
            let (len, rest) = data.split_at_checked(4)?;
            let len = u32::from_le_bytes(len.try_into().ok()?) as usize;
            (len <= MAX_INFLATE).then_some((Some(len), rest))?
        }
    };
    let hint = exact.unwrap_or_else(|| data.len().saturating_mul(3));
    let cap = hint
        .min(data.len().saturating_mul(16).max(4096))
        .min(MAX_INFLATE);
    let mut out = Vec::with_capacity(cap.saturating_add(1));
    let mut dec = flate2::read::DeflateDecoder::new(body).take(MAX_INFLATE as u64 + 1);
    dec.read_to_end(&mut out).ok()?;
    (out.len() <= MAX_INFLATE && exact.is_none_or(|n| n == out.len())).then_some(out)
}

pub(super) fn read_snapshot<T: Data>(name: &str, server: &str) -> Option<T> {
    let raw = inflate(name, &[])?;
    let (saved, data): (String, T) = serde_json::from_slice(&raw).ok()?;
    (saved == server).then_some(data)
}

#[derive(Default)]
struct Table<K>(hashbrown::HashMap<K, u32>, Vec<K>);

impl<K: Eq + std::hash::Hash + Copy> Table<K> {
    fn id(&mut self, key: K) -> u32 {
        *self.0.entry(key).or_insert_with(|| {
            let id = row32(self.1.len());
            self.1.push(key);
            id
        })
    }
}

fn bits(flags: &[bool]) -> u8 {
    flags.iter().rfold(0, |m, &b| (m << 1) | u8::from(b))
}

struct BinOut(Vec<u8>);

impl BinOut {
    fn u32(&mut self, mut v: u32) {
        while v >= 0x80 {
            self.0.push((v as u8) | 0x80);
            v >>= 7;
        }
        self.0.push(v as u8);
    }
    fn u32s(&mut self, items: &[u32]) {
        items.iter().for_each(|&v| self.u32(v));
    }
    fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn str(&mut self, s: impl AsRef<str>) {
        let s = s.as_ref();
        self.u32(row32(s.len()));
        self.0.extend_from_slice(s.as_bytes());
    }
    fn strs(&mut self, items: &[&str]) {
        items.iter().for_each(|s| self.str(s));
    }
    fn ids<'a>(&mut self, st: &mut Table<&'a str>, items: &[&'a str]) {
        items.iter().for_each(|&s| self.u32(st.id(s)));
    }
    fn list<'a, T>(&mut self, items: &'a [T], mut write: impl FnMut(&mut Self, &'a T)) {
        self.u32(row32(items.len()));
        items.iter().for_each(|item| write(self, item));
    }
    fn artist<'a>(&mut self, st: &mut Table<&'a str>, a: &'a Artist) {
        self.ids(st, &[&a.id, &a.name, &a.cover]);
        self.u32s(&[a.album_count, a.song_count, a.play_count]);
        self.0.push(u8::from(a.starred));
        self.str(&a.music_brainz_id);
    }
}

struct BinIn<'a>(&'a [u8]);

impl<'a> BinIn<'a> {
    fn u8(&mut self) -> Option<u8> {
        self.0.split_off_first().copied()
    }
    fn u32(&mut self) -> Option<u32> {
        let (mut out, mut shift) = (0u32, 0u32);
        loop {
            let b = self.u8()?;
            out |= u32::from(b & 0x7f).checked_shl(shift)?;
            if b & 0x80 == 0 {
                return Some(out);
            }
            shift += 7;
        }
    }
    fn f32(&mut self) -> Option<f32> {
        let v = f32::from_le_bytes(self.0.split_off(..4)?.try_into().ok()?);
        v.is_finite().then_some(v)
    }
    fn opt_f32(&mut self, on: bool) -> Option<Option<f32>> {
        if on { self.f32().map(Some) } else { Some(None) }
    }
    fn str(&mut self) -> Option<&'a str> {
        let n = self.u32()? as usize;
        std::str::from_utf8(self.0.split_off(..n)?).ok()
    }
    fn arc(&mut self) -> Option<Arc<str>> {
        let s = self.str()?;
        Some(if s.is_empty() { empty_str() } else { s.into() })
    }
    fn id<T: Clone>(&mut self, table: &[T]) -> Option<T> {
        table.get(self.u32()? as usize).cloned()
    }
    fn list<T>(&mut self, mut read: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        let n = self.u32()? as usize;
        (n <= self.0.len()).then_some(())?;
        let cap = (self.0.len() / size_of::<T>().max(1)).clamp(1, 1024);
        let mut out = Vec::with_capacity(n.min(cap));
        for _ in 0..n {
            out.push(read(self)?);
        }
        Some(out)
    }
    fn strs<S: From<&'a str>>(&mut self) -> Option<Vec<S>> {
        self.list(|r| Some(r.str()?.into()))
    }
}

fn write_index<'a>(
    server: &str,
    v: u32,
    scan: &str,
    (artists, albums, songs): &'a Trio,
    mut w: impl Write,
) -> std::io::Result<()> {
    let mut body = BinOut(Vec::with_capacity((songs.len() + albums.len()) * 64));
    {
        let (mut st, mut lt) = (Table::default(), Table::<&'a [Artist]>::default());
        body.list(artists, |b, a| b.artist(&mut st, a));
        body.list(albums, |b, a| {
            b.0.push(bits(&[a.starred, a.compilation]));
            b.ids(&mut st, &[&a.id, &a.name, &a.artist, &a.artist_id]);
            b.ids(&mut st, &[&a.cover, &a.release_date, &a.created, &a.genre]);
            b.u32s(&[a.year, a.song_count, a.play_count]);
            b.f32(a.duration);
            b.list(&a.release_types, BinOut::str);
            b.list(&a.genres, |b, g| b.str(&g.name));
            b.list(&a.labels, BinOut::str);
            b.u32s(&[lt.id(&a.artists), lt.id(&a.album_artists)]);
        });
        body.list(songs, |b, s| {
            let rgs = s.rg.get();
            let rg = bits(&rgs.map(|v| v.is_some())) << 3;
            b.0.push(bits(&[s.starred, s.is_dir, s.explicit]) | rg);
            b.strs(&[&s.id, &s.title]);
            b.ids(&mut st, &[&s.album, &s.album_id, &s.artist, &s.artist_id]);
            b.ids(&mut st, &[&s.genre, &s.suffix, &s.cover, &s.created]);
            b.u32s(&[s.track, s.disc, s.year]);
            b.u32s(&[s.sampling_rate, s.bit_rate, s.play_count]);
            b.f32(s.duration);
            b.0.push(s.user_rating);
            b.strs(&[&s.starred_at, &s.url]);
            b.u32(lt.id(&s.artists));
            rgs.into_iter().flatten().for_each(|v| b.f32(v));
        });
        let mut lists = BinOut(Vec::new());
        lists.list(&lt.1, |b, list| b.list(list, |b, a| b.artist(&mut st, a)));
        let mut head = BinOut(Vec::with_capacity(st.1.len() * 16));
        head.u32(v);
        head.strs(&[server, scan]);
        head.list(&st.1, BinOut::str);
        w.write_all(&head.0)?;
        w.write_all(&lists.0)?;
    }
    w.write_all(&body.0)
}

pub(super) fn decode_index(raw: &[u8], server: &str, v: u32) -> Option<(String, Trio)> {
    let mut r = BinIn(raw);
    (r.u32()? == v && r.str()? == server).then_some(())?;
    let scan = r.str()?.to_string();
    let strs: Vec<Arc<str>> = r.list(BinIn::arc)?;
    let artist = |r: &mut BinIn| {
        Some(Artist {
            id: r.id(&strs)?,
            name: r.id(&strs)?,
            cover: r.id(&strs)?,
            album_count: r.u32()?,
            song_count: r.u32()?,
            play_count: r.u32()?,
            starred: r.u8()? != 0,
            music_brainz_id: r.str()?.into(),
        })
    };
    let lists: Vec<Arc<[Artist]>> = r.list(|r| {
        let v = r.list(artist)?;
        Some(either(v.is_empty(), empty_artists(), v.into()))
    })?;
    let artists = r.list(artist)?;
    let genre = |r: &mut BinIn| {
        Some(Genre {
            name: r.str()?.into(),
        })
    };
    let albums = r.list(|r| {
        let f = r.u8()?;
        Some(Album {
            id: r.id(&strs)?,
            name: r.id(&strs)?,
            artist: r.id(&strs)?,
            artist_id: r.id(&strs)?,
            cover: r.id(&strs)?,
            release_date: r.id(&strs)?,
            created: r.id(&strs)?,
            genre: r.id(&strs)?,
            year: r.u32()?,
            song_count: r.u32()?,
            play_count: r.u32()?,
            duration: r.f32()?,
            starred: f & 1 != 0,
            compilation: f & 2 != 0,
            release_types: r.strs()?,
            genres: r.list(genre)?,
            labels: r.strs()?,
            artists: r.id(&lists)?,
            album_artists: r.id(&lists)?,
        })
    })?;
    let songs = r.list(|r| {
        let f = r.u8()?;
        Some(Song {
            id: r.arc()?,
            title: r.str()?.into(),
            album: r.id(&strs)?,
            album_id: r.id(&strs)?,
            artist: r.id(&strs)?,
            artist_id: r.id(&strs)?,
            genre: r.id(&strs)?,
            suffix: r.id(&strs)?,
            cover: r.id(&strs)?,
            created: r.id(&strs)?,
            track: r.u32()?,
            disc: r.u32()?,
            year: r.u32()?,
            sampling_rate: r.u32()?,
            bit_rate: r.u32()?,
            play_count: r.u32()?,
            duration: r.f32()?,
            user_rating: r.u8()?,
            starred: f & 1 != 0,
            is_dir: f & 2 != 0,
            explicit: f & 4 != 0,
            starred_at: r.arc()?,
            url: r.str()?.into(),
            artists: r.id(&lists)?,
            rg: Rg::new([
                r.opt_f32(f & 8 != 0)?,
                r.opt_f32(f & 16 != 0)?,
                r.opt_f32(f & 32 != 0)?,
                r.opt_f32(f & 64 != 0)?,
            ]),
        })
    })?;
    r.0.is_empty().then_some((scan, (artists, albums, songs)))
}

pub(super) fn saved_pages(cache: Cache) -> BTreeMap<String, Box<RawValue>> {
    let mut pages: Vec<_> = cache.into_iter().collect();
    pages.sort_unstable_by_key(|(key, cached)| {
        let first = matches!(key.as_str(), "home" | "lib" | "lists" | "folders");
        (!is_banner(key), !first, std::cmp::Reverse(cached.0))
    });
    let banners = pages.iter().filter(|(key, _)| is_banner(key)).count();
    let pages = pages.into_iter().filter_map(|(key, cached)| {
        macro_rules! write {
            ($t:ty $(, $p:ident => $rows:expr)?) => {
                Some(to_raw_value(cached.1.downcast_ref::<$t>()?))
            };
        }
        let raw = stored!(key, write)?.ok()?;
        Some((key, raw))
    });
    pages.take(banners + SAVED_PAGES).collect()
}

pub(super) fn decode_pages(saved: impl IntoIterator<Item = (String, Box<RawValue>)>) -> Cache {
    let pages = saved.into_iter().filter_map(|(key, raw)| {
        macro_rules! read {
            ($t:ty $(, $p:ident => $r:expr)?) => {{
                let page = serde_json::from_str::<$t>(raw.get()).ok()?;
                $(let mut $p = page; ($r).shrink_to_fit(); let page = $p;)?
                Some(Arc::new(page) as AnyData)
            }};
        }
        let page = stored!(key, read)?;
        Some((key, CachedPage::new(page, true)))
    });
    crate::api::POOL.sync_scope(Default::default(), || pages.collect())
}

pub(super) type RawPages = HashMap<String, Box<RawValue>>;

pub(super) fn load_pages(server: &str) -> Option<(Cache, Option<RawPages>)> {
    if let Some(mut boot) = read_snapshot::<RawPages>("boot", server) {
        if let Some(paths) = boot.remove("fonts")
            && let Ok(paths) = serde_json::from_str::<Vec<String>>(paths.get())
            && !paths.is_empty()
        {
            let mut fonts = font_system().write().expect("font system");
            let db = fonts.raw().db_mut();
            for path in paths {
                let _ = db.load_font_file(path);
            }
        }
        return Some((decode_pages(boot), None));
    }
    let mut saved = read_snapshot::<RawPages>("data", server)?;
    let head = ["home", "lib"]
        .into_iter()
        .filter_map(|k| saved.remove_entry(k));
    Some((decode_pages(head), Some(saved)))
}

pub(super) fn load_rest_pages(server: &str, skip_home: bool, skip_lib: bool) -> Cache {
    let Some(mut saved) = read_snapshot::<RawPages>("data", server) else {
        return Default::default();
    };
    if skip_home {
        saved.remove("home");
    }
    if skip_lib {
        saved.remove("lib");
    }
    decode_pages(saved)
}

type Enc = flate2::write::DeflateEncoder<Vec<u8>>;

impl App {
    fn save_cache(
        &self,
        name: &'static str,
        prefix: &'static [u8],
        body: impl FnOnce(String, &mut Enc) -> anyhow::Result<()> + Send + 'static,
    ) -> Effect {
        use flate2::Compression as C;
        let server = self.session.as_ref()?.server.id.clone();
        let (n, sized) = (SAVES.fetch_add(1, Relaxed), !prefix.is_empty());
        let level = either(sized, C::fast(), C::default());
        Some(blocking("Could not save the cache. ", move || {
            let mut header = prefix.to_vec();
            header.resize(prefix.len() + usize::from(sized) * 4, 0);
            let mut enc = Enc::new(header, level);
            body(server, &mut enc)?;
            let (raw_len, mut bytes) = (enc.total_in(), enc.finish()?);
            if raw_len > MAX_INFLATE as u64 {
                return Ok(());
            }
            if sized {
                let len = u32::try_from(raw_len)?.to_le_bytes();
                bytes[prefix.len()..prefix.len() + 4].copy_from_slice(&len);
            }
            let write = || config::write(&crate::api::cache_dir(name), &bytes, false);
            anyhow::Ok(save_newest(name, n, write)?)
        }))
    }

    pub(super) fn save_index(&self, v: u32, scan: String, data: Arc<Trio>) -> Effect {
        self.save_cache("index", INDEX_MAGIC, move |server, enc| {
            write_index(&server, v, &scan, &data, enc)?;
            drop(data);
            crate::api::trim();
            Ok(())
        })
    }

    pub(super) fn save_snapshot<T: serde::Serialize>(
        &self,
        name: &'static str,
        data: impl FnOnce() -> T + Send + 'static,
    ) -> Effect {
        self.save_cache(name, &[], move |server, enc| {
            let mut w = std::io::BufWriter::with_capacity(64 << 10, enc);
            Ok(serde_json::to_writer(&mut w, &(server, data()))?)
        })
    }

    pub(super) fn cache_size(&self, cover_limit: Option<u64>) -> Task<Message> {
        let dir = crate::api::cache_dir("");
        let scan = move || {
            if cover_limit.is_some() {
                let cfg = crate::config::dir("config").join("navify");
                crate::api::prune(crate::api::cache_files(&cfg), u64::MAX);
            }
            let (files, covers) = (crate::api::cache_files(&dir), dir.join("covers"));
            let total: u64 = files.iter().map(|(_, _, size)| size).sum();
            let covers = files.into_iter().filter(|f| f.0.starts_with(&covers));
            total - cover_limit.map_or(0, |limit| crate::api::prune(covers.collect(), limit))
        };
        let done = |bytes| task(move |a| a.page_loaded("disk".into(), 0, Ok(Arc::new(bytes))));
        Task::perform(off(scan), done)
    }
}
