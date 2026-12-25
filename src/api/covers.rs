use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail, ensure};
use bytes::Bytes;
use reqwest::{Url, header};
use serde_json::{Value, json};
use tokio::fs;

use super::{Session, net_err, off, send};

impl Session {
    pub fn cover_file(&self, key: &str, size: u32) -> PathBuf {
        cache_dir("covers")
            .join(&self.server.id)
            .join(cover_name(key, size))
    }

    pub async fn cover(&self, key: &str, size: u32) -> Result<Bytes> {
        type Loads = Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>;
        static LOADS: LazyLock<Loads> = LazyLock::new(Default::default);
        let file = self.cover_file(key, size);
        let load = {
            let mut loads = LOADS.lock().expect("cover loads");
            loads.retain(|_, load| Arc::strong_count(load) > 1);
            loads.entry(file.clone()).or_default().clone()
        };
        let _turn = load.lock().await;
        if let Some(saved) = fs::read(&file).await.ok().filter(|s| !s.is_empty()) {
            return Ok(saved.into());
        }
        let id = cover_id(key);
        let query = json!({"id": id.split('#').next(), "size": size});
        let url = match id.starts_with("https://") {
            true => id.to_string(),
            false => self.api_url("getCoverArt", &query).into(),
        };
        let response = send(self.http.get(url)).await?;
        let status = response.status().as_u16();
        if status >= 300 {
            bail!("The server returned HTTP {status} for cover art.");
        }
        let kind = response.headers().get(header::CONTENT_TYPE);
        let kind = kind.and_then(|k| k.to_str().ok()).unwrap_or_default();
        let text = ["json", "xml", "text"].iter().any(|t| kind.contains(t));
        ensure!(!text, "The server did not return a cover image.");
        let cover = response.bytes().await.map_err(net_err)?;
        if cover.is_empty() {
            bail!("The server returned an empty cover image.");
        }
        let copy = cover.clone();
        let _ = off(move || crate::config::write(&file, &copy, false)).await;
        Ok(cover)
    }

    pub async fn banner(&self, artist: &str) -> Result<String> {
        let base = "https://www.theaudiodb.com/api/v1/json/123";
        let music_brainz_id = artist.strip_prefix("mb:");
        let url = match music_brainz_id {
            Some(id) => Url::parse_with_params(&format!("{base}/artist-mb.php"), [("i", id)]),
            None => Url::parse_with_params(&format!("{base}/search.php"), [("s", artist)]),
        }?;
        let response = send(self.http.get(url)).await?.error_for_status()?;
        let body: Value = response.json().await?;
        let wanted = Some(artist.to_lowercase());
        let found = body["artists"].as_array().into_iter().flatten().find(|a| {
            music_brainz_id.is_some() || a["strArtist"].as_str().map(str::to_lowercase) == wanted
        });
        let banner = found.and_then(|a| a["strArtistFanart"].as_str());
        Ok(banner.unwrap_or_default().into())
    }
}

pub fn cache_dir(kind: &str) -> PathBuf {
    crate::config::dir("cache").join("navify").join(kind)
}

pub fn cache_files(dir: &Path) -> Vec<(PathBuf, SystemTime, u64)> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let files = entries.flat_map(|entry| match (entry.path(), entry.metadata()) {
        (path, Ok(meta)) if meta.is_dir() => cache_files(&path),
        (path, Ok(meta)) => vec![(path, meta.modified().unwrap_or(UNIX_EPOCH), meta.len())],
        _ => Vec::new(),
    });
    files.collect()
}

pub const THUMB: u32 = 192;

pub fn prune(mut files: Vec<(PathBuf, SystemTime, u64)>, max_bytes: u64) -> u64 {
    let pixels = |path: &Path| path.file_name()?.to_str()?.rsplit_once('-')?.1.parse().ok();
    let tmp = |path: &Path| path.extension() == Some("tmp".as_ref());
    files.retain(|(path, ..)| tmp(path) || pixels(path).is_some());
    files.sort_by_cached_key(|f| (pixels(&f.0) == Some(THUMB), f.1));
    let hour_ago = SystemTime::now() - Duration::from_secs(3600);
    let all: u64 = files.iter().map(|(_, _, size)| size).sum();
    let mut total = all;
    for (path, modified, size) in files {
        let remove = match tmp(&path) {
            true => modified < hour_ago,
            false => total > max_bytes,
        };
        if remove && std::fs::remove_file(&path).is_ok() {
            total -= size;
        }
    }
    all - total
}

pub fn crop(key: &str) -> Option<(f32, &str)> {
    let (tenths, id) = key.strip_prefix('b')?.split_once(':')?;
    let tenths: f32 = tenths.parse().ok()?;
    (tenths.is_finite() && tenths > 0.0).then_some((tenths, id))
}

pub(crate) fn cover_name(key: &str, size: u32) -> String {
    let name = cover_id(key).replace([':', '/', '\\', '#'], "_");
    format!("{name}-{size}")
}

fn cover_id(key: &str) -> &str {
    if let Some(start) = key.find("https://") {
        return &key[start..];
    }
    let id = crop(key).map_or(key, |(_, id)| id);
    let id = id.strip_prefix("w:").unwrap_or(id);
    id.strip_prefix("o:").unwrap_or(id)
}
