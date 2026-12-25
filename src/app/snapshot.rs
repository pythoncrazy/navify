use std::io::Read;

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
            "top" => $m!(Vec<Song>),
            "info" => $m!(Info),
            "lists" => $m!(Lists),
            "lyrics" => $m!(Vec<crate::api::Lyrics>),
            "folders" => $m!(Vec<Artist>, v => v),
            "folder" => $m!((String, Vec<Song>), p => p.1),
            "radio" => $m!(Vec<Song>, v => v),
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
    let raw = std::fs::read(crate::api::cache_dir(name)).ok()?;
    let mut json = Vec::new();
    flate2::read::DeflateDecoder::new(raw.as_slice())
        .read_to_end(&mut json)
        .ok()?;
    drop(raw);
    let saved: Snapshot<T> = serde_json::from_slice(&json).ok()?;
    (saved.server == server && saved.v == v).then_some(saved)
}

struct BinOut(Vec<u8>);

impl BinOut {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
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
    fn len(&mut self, n: usize) {
        self.u32(u32::try_from(n).expect("length fits in u32"));
    }
    fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn str(&mut self, s: &str) {
        self.len(s.len());
        self.0.extend_from_slice(s.as_bytes());
    }
    fn strs(&mut self, items: &[String]) {
        self.len(items.len());
        items.iter().for_each(|s| self.str(s));
    }
}

struct BinIn<'a>(&'a [u8]);

impl<'a> BinIn<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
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
        Some(f32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn str(&mut self) -> Option<&'a str> {
        let len = self.u32()? as usize;
        std::str::from_utf8(self.take(len)?).ok()
    }
    fn strs(&mut self) -> Option<Vec<String>> {
        self.list(|r| Some(r.str()?.into()))
    }
    fn list<T>(&mut self, mut read: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        let n = self.u32()? as usize;
        if n > self.0.len() {
            return None;
        }
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(read(self)?);
        }
        Some(out)
    }
}

fn intern<K: Eq + std::hash::Hash + Copy>(
    map: &mut hashbrown::HashMap<K, u32>,
    tab: &mut Vec<K>,
    key: K,
) -> u32 {
    *map.entry(key).or_insert_with(|| {
        let id = u32::try_from(tab.len()).expect("table fits in u32");
        tab.push(key);
        id
    })
}

pub(super) fn encode_index<'a>(
    server: &str,
    v: u32,
    scan: &str,
    (artists, albums, songs): &'a Trio,
) -> Vec<u8> {
    let (mut sm, mut st) = (hashbrown::HashMap::<&'a str, u32>::new(), Vec::new());
    let (mut lm, mut lt) = (hashbrown::HashMap::<&'a [Artist], u32>::new(), Vec::new());
    let mut put_s = |out: &mut BinOut, items: &[&'a str]| {
        items
            .iter()
            .for_each(|&s| out.u32(intern(&mut sm, &mut st, s)));
    };
    let mut body = BinOut(Vec::with_capacity((songs.len() + albums.len()) * 64));
    let write_artist =
        |out: &mut BinOut, put_s: &mut dyn FnMut(&mut BinOut, &[&'a str]), a: &'a Artist| {
            put_s(out, &[&a.id, &a.name, &a.cover]);
            out.u32s(&[a.album_count, a.song_count, a.play_count]);
            out.u8(u8::from(a.starred));
            out.str(&a.music_brainz_id);
        };
    body.len(artists.len());
    artists
        .iter()
        .for_each(|a| write_artist(&mut body, &mut put_s, a));
    body.len(albums.len());
    for a in albums {
        body.u8(u8::from(a.starred) | (u8::from(a.compilation) << 1));
        put_s(
            &mut body,
            &[
                &a.id,
                &a.name,
                &a.artist,
                &a.artist_id,
                &a.cover,
                &a.release_date,
                &a.created,
                &a.genre,
            ],
        );
        body.u32s(&[a.year, a.song_count, a.play_count]);
        body.f32(a.duration);
        body.strs(&a.release_types);
        body.len(a.genres.len());
        a.genres.iter().for_each(|g| body.str(&g.name));
        body.strs(&a.labels);
        body.u32(intern(&mut lm, &mut lt, &a.artists));
        body.u32(intern(&mut lm, &mut lt, &a.album_artists));
    }
    body.len(songs.len());
    for s in songs {
        let rgs = [
            s.rg.track_gain,
            s.rg.album_gain,
            s.rg.track_peak,
            s.rg.album_peak,
        ];
        let rg_mask = rgs
            .iter()
            .enumerate()
            .fold(0u8, |m, (i, v)| m | (u8::from(v.is_some()) << i));
        body.u8(u8::from(s.starred)
            | (u8::from(s.is_dir) << 1)
            | (u8::from(s.explicit) << 2)
            | (rg_mask << 3));
        body.str(&s.id);
        body.str(&s.title);
        put_s(
            &mut body,
            &[
                &s.album,
                &s.album_id,
                &s.artist,
                &s.artist_id,
                &s.genre,
                &s.suffix,
                &s.cover,
            ],
        );
        body.u32s(&[
            s.track,
            s.disc,
            s.year,
            s.sampling_rate,
            s.bit_rate,
            s.play_count,
        ]);
        body.f32(s.duration);
        body.u8(s.user_rating);
        [&*s.starred_at, &*s.created, &*s.url]
            .into_iter()
            .for_each(|t| body.str(t));
        body.u32(intern(&mut lm, &mut lt, &s.artists));
        rgs.into_iter().flatten().for_each(|v| body.f32(v));
    }
    let mut lists = BinOut(Vec::new());
    lists.len(lt.len());
    for list in lt {
        lists.len(list.len());
        list.iter()
            .for_each(|a| write_artist(&mut lists, &mut put_s, a));
    }
    let mut out = BinOut(Vec::with_capacity(
        lists.0.len() + body.0.len() + st.len() * 16,
    ));
    out.u32(v);
    out.str(server);
    out.str(scan);
    out.len(st.len());
    st.into_iter().for_each(|s| out.str(s));
    out.0.extend_from_slice(&lists.0);
    out.0.extend_from_slice(&body.0);
    out.0
}

pub(super) fn decode_index(raw: &[u8], server: &str, v: u32) -> Option<Snapshot<Trio>> {
    let mut r = BinIn(raw);
    if r.u32()? != v || r.str()? != server {
        return None;
    }
    let scan = r.str()?.to_string();
    let strs: Vec<Arc<str>> = r.list(|r| Some(r.str()?.into()))?;
    let get_str = |r: &mut BinIn| Some(strs.get(r.u32()? as usize)?.clone());
    let read_artist = |r: &mut BinIn| {
        Some(Artist {
            id: get_str(r)?,
            name: get_str(r)?,
            cover: get_str(r)?,
            album_count: r.u32()?,
            song_count: r.u32()?,
            play_count: r.u32()?,
            starred: r.u8()? != 0,
            music_brainz_id: r.str()?.into(),
        })
    };
    let lists: Vec<Arc<[Artist]>> = r.list(|r| Some(r.list(read_artist)?.into()))?;
    let get_list = |r: &mut BinIn| Some(lists.get(r.u32()? as usize)?.clone());
    let artists = r.list(read_artist)?;
    let albums = r.list(|r| {
        let flags = r.u8()?;
        Some(Album {
            id: get_str(r)?,
            name: get_str(r)?,
            artist: get_str(r)?,
            artist_id: get_str(r)?,
            cover: get_str(r)?,
            release_date: get_str(r)?,
            created: get_str(r)?,
            genre: get_str(r)?,
            year: r.u32()?,
            song_count: r.u32()?,
            play_count: r.u32()?,
            duration: r.f32()?,
            starred: flags & 1 != 0,
            compilation: flags & 2 != 0,
            release_types: r.strs()?,
            genres: r.list(|r| {
                Some(Genre {
                    name: r.str()?.into(),
                })
            })?,
            labels: r.strs()?,
            artists: get_list(r)?,
            album_artists: get_list(r)?,
        })
    })?;
    let songs = r.list(|r| {
        let flags = r.u8()?;
        let opt = |r: &mut BinIn, bit: u8| match flags & (1 << bit) != 0 {
            true => Some(Some(r.f32()?)),
            false => Some(None),
        };
        Some(Song {
            id: r.str()?.into(),
            title: r.str()?.into(),
            album: get_str(r)?,
            album_id: get_str(r)?,
            artist: get_str(r)?,
            artist_id: get_str(r)?,
            genre: get_str(r)?,
            suffix: get_str(r)?,
            cover: get_str(r)?,
            track: r.u32()?,
            disc: r.u32()?,
            year: r.u32()?,
            sampling_rate: r.u32()?,
            bit_rate: r.u32()?,
            play_count: r.u32()?,
            duration: r.f32()?,
            user_rating: r.u8()?,
            starred: flags & 1 != 0,
            is_dir: flags & 2 != 0,
            explicit: flags & 4 != 0,
            starred_at: r.str()?.into(),
            created: r.str()?.into(),
            url: r.str()?.into(),
            artists: get_list(r)?,
            rg: Rg {
                track_gain: opt(r, 3)?,
                album_gain: opt(r, 4)?,
                track_peak: opt(r, 5)?,
                album_peak: opt(r, 6)?,
            },
        })
    })?;
    r.0.is_empty().then_some(Snapshot {
        server: server.into(),
        v,
        scan,
        data: (artists, albums, songs),
    })
}

pub(super) fn read_index(server: &str, v: u32) -> Option<(Snapshot<Trio>, bool)> {
    let raw = std::fs::read(crate::api::cache_dir("index")).ok()?;
    let (body, binary) = match raw.strip_prefix(INDEX_MAGIC) {
        Some(rest) => (rest, true),
        None => (raw.as_slice(), false),
    };
    let mut inflated = Vec::new();
    flate2::read::DeflateDecoder::new(body)
        .read_to_end(&mut inflated)
        .ok()?;
    drop(raw);
    if binary {
        return Some((decode_index(&inflated, server, v)?, false));
    }
    let saved: Snapshot<Trio> = crate::api::POOL.sync_scope(Default::default(), || {
        serde_json::from_slice(&inflated).ok()
    })?;
    (saved.server == server && saved.v == v).then_some((saved, true))
}

pub(super) fn saved_pages(cache: Cache) -> HashMap<String, Box<RawValue>> {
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
    let saved = read_snapshot::<HashMap<String, Box<RawValue>>>("data", server, 1)?;
    let pages = saved.data.into_iter().filter_map(|(key, raw)| {
        macro_rules! read {
            ($t:ty $(, $p:ident => $rows:expr)?) => {{
                let page = serde_json::from_str::<$t>(raw.get()).ok()?;
                $(let mut $p = page;
                ($rows).shrink_to_fit();
                let page = $p;)?
                Some(Arc::new(page) as AnyData)
            }};
        }
        let page = stored!(key, read)?;
        drop(raw);
        Some((key, CachedPage::new(page, true)))
    });
    Some(crate::api::POOL.sync_scope(Default::default(), || pages.collect()))
}

impl App {
    pub(super) fn save_index(&self, v: u32, scan: String, data: Arc<Trio>) -> Effect {
        use flate2::{Compression, write::DeflateEncoder};
        use std::io::Write;
        let server = self.session.as_ref()?.server.id.clone();
        let n = SAVES.fetch_add(1, Relaxed);
        let save = move || {
            let raw = encode_index(&server, v, &scan, &data);
            drop(data);
            let mut out = Vec::with_capacity(raw.len() / 3 + 16);
            out.extend_from_slice(INDEX_MAGIC);
            let mut enc = DeflateEncoder::new(out, Compression::fast());
            enc.write_all(&raw)?;
            drop(raw);
            let bytes = enc.finish()?;
            crate::api::trim();
            let write = || config::write(&crate::api::cache_dir("index"), &bytes, false);
            anyhow::Ok(save_newest("index", n, write)?)
        };
        Some(blocking("Could not save the cache. ", save))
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
            let mut writer = std::io::BufWriter::with_capacity(64 << 10, deflate);
            let snapshot = Snapshot {
                server,
                v,
                scan,
                data: data(),
            };
            serde_json::to_writer(&mut writer, &snapshot)?;
            drop(snapshot);
            let bytes = writer.into_inner()?.finish()?;
            let write = || config::write(&crate::api::cache_dir(name), &bytes, false);
            anyhow::Ok(save_newest(name, n, write)?)
        };
        Some(blocking("Could not save the cache. ", save))
    }

    pub(super) fn cache_size(&self, cover_limit: Option<u64>) -> Task<Message> {
        let dir = crate::api::cache_dir("");
        let scan = move || {
            let (files, covers) = (crate::api::cache_files(&dir), dir.join("covers"));
            let total = files.iter().map(|(_, _, size)| size).sum::<u64>();
            let covers = files.into_iter().filter(|file| file.0.starts_with(&covers));
            total - cover_limit.map_or(0, |limit| crate::api::prune(covers.collect(), limit))
        };
        let done = |bytes| task(move |a| a.page_loaded("disk".into(), 0, Ok(Arc::new(bytes))));
        Task::perform(off(scan), done)
    }
}
