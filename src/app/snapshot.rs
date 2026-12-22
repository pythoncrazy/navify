use serde_json::value::RawValue;

use super::*;
use crate::api::Data;

const SAVED_PAGES: usize = 40;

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
    pages.sort_unstable_by_key(|(key, cached)| {
        let first = matches!(key.as_str(), "home" | "lib" | "lists");
        (!first, std::cmp::Reverse(cached.at))
    });
    let pages = pages.into_iter().filter_map(|(key, cached)| {
        macro_rules! write {
            ($t:ty) => {
                Some(serde_json::value::to_raw_value(
                    cached.page.downcast_ref::<$t>()?,
                ))
            };
        }
        let page = stored!(key, write)?.expect("a page has a JSON form");
        Some((key, page))
    });
    pages.take(SAVED_PAGES).collect()
}

pub(super) fn load_pages(server: &str) -> Option<Cache> {
    let saved = read_snapshot::<HashMap<String, Box<RawValue>>>("data", server, 1)?;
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
        Some((key, CachedPage::new(page, true)))
    });
    Some(crate::api::POOL.sync_scope(Default::default(), || pages.collect()))
}

impl App {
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
            let snapshot = Snapshot {
                server,
                v,
                scan,
                data: data(),
            };
            serde_json::to_writer(&mut writer, &snapshot)?;
            drop(snapshot);
            let bytes = writer.into_inner()?.finish()?;
            if name == "index" {
                crate::api::trim();
            }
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
        let done = |bytes| Message::Loaded("disk".into(), 0, Ok(Arc::new(bytes)));
        Task::perform(off(scan), done)
    }
}
