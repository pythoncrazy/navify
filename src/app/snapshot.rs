use std::io::{Read, Write};

use serde_json::value::{RawValue, to_raw_value};

use super::*;
use crate::api::{Data, Genre, Rg};

const SAVED_PAGES: usize = 40;
const INDEX_MAGIC: &[u8; 4] = b"NVX1";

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
            "lyrics" => $m!(Vec<crate::api::Lyrics>),
            "folders" => $m!(Vec<Artist>, v => v),
            "folder" => $m!((String, Vec<Song>), p => p.1),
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

fn inflate(name: &str, magic: Option<&[u8]>) -> Option<(Vec<u8>, bool)> {
    let raw = std::fs::read(crate::api::cache_dir(name)).ok()?;
    let rest = magic.and_then(|m| raw.strip_prefix(m));
    let mut out = Vec::new();
    let mut dec = flate2::read::DeflateDecoder::new(rest.unwrap_or(&raw));
    dec.read_to_end(&mut out).ok()?;
    Some((out, rest.is_some()))
}

fn read_json<T: Data>(json: &[u8], server: &str, v: u32) -> Option<Snapshot<T>> {
    let saved: Snapshot<T> = serde_json::from_slice(json).ok()?;
    (saved.server == server && saved.v == v).then_some(saved)
}

pub(super) fn read_snapshot<T: Data>(name: &str, server: &str) -> Option<Snapshot<T>> {
    read_json(&inflate(name, None)?.0, server, 1)
}

#[derive(Default)]
struct Table<K>(hashbrown::HashMap<K, u32>, Vec<K>);

impl<K: Eq + std::hash::Hash + Copy> Table<K> {
    fn id(&mut self, key: K) -> u32 {
        *self.0.entry(key).or_insert_with(|| {
            let id = u32::try_from(self.1.len()).expect("table fits in u32");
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
        self.u32(u32::try_from(s.len()).expect("length fits in u32"));
        self.0.extend_from_slice(s.as_bytes());
    }
    fn strs(&mut self, items: &[&str]) {
        items.iter().for_each(|s| self.str(s));
    }
    fn ids<'a>(&mut self, st: &mut Table<&'a str>, items: &[&'a str]) {
        items.iter().for_each(|&s| self.u32(st.id(s)));
    }
    fn list<'a, T>(&mut self, items: &'a [T], mut write: impl FnMut(&mut Self, &'a T)) {
        self.u32(u32::try_from(items.len()).expect("length fits in u32"));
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
        Some(f32::from_le_bytes(self.0.split_off(..4)?.try_into().ok()?))
    }
    fn opt_f32(&mut self, on: bool) -> Option<Option<f32>> {
        if on { self.f32().map(Some) } else { Some(None) }
    }
    fn str(&mut self) -> Option<&'a str> {
        let n = self.u32()? as usize;
        std::str::from_utf8(self.0.split_off(..n)?).ok()
    }
    fn id<T: Clone>(&mut self, table: &[T]) -> Option<T> {
        table.get(self.u32()? as usize).cloned()
    }
    fn list<T>(&mut self, mut read: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        let n = self.u32()? as usize;
        (n <= self.0.len()).then_some(())?;
        (0..n).map(|_| read(self)).collect()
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
        let mut last = (std::ptr::null(), 0, 0);
        let mut lid = |k: &'a [Artist]| {
            if (k.as_ptr(), k.len()) != (last.0, last.1) {
                last = (k.as_ptr(), k.len(), lt.id(k));
            }
            last.2
        };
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
            b.u32s(&[lid(&a.artists), lid(&a.album_artists)]);
        });
        body.list(songs, |b, s| {
            let r = &s.rg;
            let rgs = [r.track_gain, r.album_gain, r.track_peak, r.album_peak];
            let rg = bits(&rgs.map(|v| v.is_some())) << 3;
            b.0.push(bits(&[s.starred, s.is_dir, s.explicit]) | rg);
            b.strs(&[&s.id, &s.title]);
            b.ids(&mut st, &[&s.album, &s.album_id, &s.artist, &s.artist_id]);
            b.ids(&mut st, &[&s.genre, &s.suffix, &s.cover]);
            b.u32s(&[s.track, s.disc, s.year]);
            b.u32s(&[s.sampling_rate, s.bit_rate, s.play_count]);
            b.f32(s.duration);
            b.0.push(s.user_rating);
            b.strs(&[&s.starred_at, &s.created, &s.url]);
            b.u32(lid(&s.artists));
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

#[cfg(test)]
pub(super) fn encode_index(server: &str, v: u32, scan: &str, data: &Trio) -> Vec<u8> {
    let mut out = Vec::new();
    write_index(server, v, scan, data, &mut out).expect("in-memory encode");
    out
}

pub(super) fn decode_index(raw: &[u8], server: &str, v: u32) -> Option<Snapshot<Trio>> {
    let mut r = BinIn(raw);
    (r.u32()? == v && r.str()? == server).then_some(())?;
    let scan = r.str()?.to_string();
    let strs: Vec<Arc<str>> = r.strs()?;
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
    let lists: Vec<Arc<[Artist]>> = r.list(|r| Some(r.list(artist)?.into()))?;
    let artists = r.list(artist)?;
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
            genres: r.list(|r| {
                Some(Genre {
                    name: r.str()?.into(),
                })
            })?,
            labels: r.strs()?,
            artists: r.id(&lists)?,
            album_artists: r.id(&lists)?,
        })
    })?;
    let songs = r.list(|r| {
        let f = r.u8()?;
        Some(Song {
            id: r.str()?.into(),
            title: r.str()?.into(),
            album: r.id(&strs)?,
            album_id: r.id(&strs)?,
            artist: r.id(&strs)?,
            artist_id: r.id(&strs)?,
            genre: r.id(&strs)?,
            suffix: r.id(&strs)?,
            cover: r.id(&strs)?,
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
            starred_at: r.str()?.into(),
            created: r.str()?.into(),
            url: r.str()?.into(),
            artists: r.id(&lists)?,
            rg: Rg {
                track_gain: r.opt_f32(f & 8 != 0)?,
                album_gain: r.opt_f32(f & 16 != 0)?,
                track_peak: r.opt_f32(f & 32 != 0)?,
                album_peak: r.opt_f32(f & 64 != 0)?,
            },
        })
    })?;
    let (server, data) = (server.into(), (artists, albums, songs));
    r.0.is_empty().then_some(Snapshot {
        server,
        v,
        scan,
        data,
    })
}

pub(super) fn read_index(server: &str, v: u32) -> Option<(Snapshot<Trio>, bool)> {
    let (raw, binary) = inflate("index", Some(INDEX_MAGIC))?;
    if binary {
        return Some((decode_index(&raw, server, v)?, false));
    }
    let read = || read_json(&raw, server, v);
    Some((crate::api::POOL.sync_scope(Default::default(), read)?, true))
}

pub(super) fn saved_pages(cache: Cache) -> BTreeMap<String, Box<RawValue>> {
    let mut pages: Vec<_> = cache.into_iter().collect();
    pages.sort_unstable_by_key(|(key, cached)| {
        let first = matches!(key.as_str(), "home" | "lib" | "lists" | "folders");
        (!first, std::cmp::Reverse(cached.at))
    });
    let pages = pages.into_iter().filter_map(|(key, cached)| {
        macro_rules! write {
            ($t:ty $(, $p:ident => $rows:expr)?) => {
                Some(to_raw_value(cached.page.downcast_ref::<$t>()?))
            };
        }
        let raw = stored!(key, write)?.expect("a page has a JSON form");
        Some((key, raw))
    });
    pages.take(SAVED_PAGES).collect()
}

pub(super) fn load_pages(server: &str) -> Option<Cache> {
    let saved = read_snapshot::<HashMap<String, Box<RawValue>>>("data", server)?;
    let pages = saved.data.into_iter().filter_map(|(key, raw)| {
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
    Some(crate::api::POOL.sync_scope(Default::default(), || pages.collect()))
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
        let n = SAVES.fetch_add(1, Relaxed);
        let level = either(prefix.is_empty(), C::default(), C::fast());
        let save = move || {
            let mut enc = Enc::new(prefix.to_vec(), level);
            body(server, &mut enc)?;
            let bytes = enc.finish()?;
            let path = crate::api::cache_dir(name);
            let write = || match std::fs::read(&path).ok().as_deref() == Some(bytes.as_slice()) {
                true => Ok(()),
                false => config::write(&path, &bytes, false),
            };
            anyhow::Ok(save_newest(name, n, write)?)
        };
        Some(blocking("Could not save the cache. ", save))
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
            let snap = Snapshot {
                server,
                v: 1,
                scan: String::new(),
                data: data(),
            };
            Ok(serde_json::to_writer(&mut w, &snap)?)
        })
    }

    pub(super) fn cache_size(&self, cover_limit: Option<u64>) -> Task<Message> {
        let dir = crate::api::cache_dir("");
        let scan = move || {
            let (files, covers) = (crate::api::cache_files(&dir), dir.join("covers"));
            let total: u64 = files.iter().map(|(_, _, size)| size).sum();
            let covers = files.into_iter().filter(|f| f.0.starts_with(&covers));
            total - cover_limit.map_or(0, |limit| crate::api::prune(covers.collect(), limit))
        };
        let done = |bytes| task(move |a| a.page_loaded("disk".into(), 0, Ok(Arc::new(bytes))));
        Task::perform(off(scan), done)
    }
}
