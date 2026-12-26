use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Result, ensure};
use bytes::Bytes;
use reqwest::{Url, header};
use serde_json::{Value, json};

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
        let read = file.clone();
        if let Ok(saved) = off(move || std::fs::read(&read)).await
            && !saved.is_empty()
        {
            return Ok(saved.into());
        }
        let id = cover_id(key);
        let query = json!({"id": id.split('#').next(), "size": size});
        let url = match id.starts_with("https://") {
            true => id.to_string(),
            false => self.api_url("getCoverArt", &query)?.into(),
        };
        let response = send(self.http.get(url)).await?;
        let status = response.status().as_u16();
        let ok = status < 300;
        ensure!(ok, "The server returned HTTP {status} for cover art.");
        let kind = response.headers().get(header::CONTENT_TYPE);
        let kind = kind.and_then(|k| k.to_str().ok()).unwrap_or_default();
        let text = ["json", "xml", "text"].iter().any(|t| kind.contains(t));
        ensure!(!text, "The server did not return a cover image.");
        let cover = response.bytes().await.map_err(net_err)?;
        let empty = cover.is_empty();
        ensure!(!empty, "The server returned an empty cover image.");
        let copy = cover.clone();
        let _ = off(move || crate::config::write(&file, &copy, false)).await;
        Ok(cover)
    }

    pub async fn banner(&self, artist: &str) -> Result<String> {
        let mb = artist.strip_prefix("mb:");
        let (ep, k, v) = mb.map_or(("search", "s", artist), |id| ("artist-mb", "i", id));
        let url = format!("https://www.theaudiodb.com/api/v1/json/123/{ep}.php");
        let url = Url::parse_with_params(&url, [(k, v)])?;
        let response = send(self.http.get(url)).await?.error_for_status()?;
        let body: Value = response.json().await?;
        let wanted = Some(artist.to_lowercase());
        let mut list = body["artists"].as_array().into_iter().flatten();
        let found =
            list.find(|a| mb.is_some() || a["strArtist"].as_str().map(str::to_lowercase) == wanted);
        let banner = found.and_then(|a| a["strArtistFanart"].as_str());
        Ok(banner.unwrap_or_default().into())
    }
}

pub fn cache_dir(kind: &str) -> PathBuf {
    crate::config::dir("cache").join("navify").join(kind)
}

pub fn cache_files(dir: &Path) -> Vec<(PathBuf, SystemTime, u64)> {
    fn walk(dir: &Path, out: &mut Vec<(PathBuf, SystemTime, u64)>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            match (entry.path(), entry.metadata()) {
                (p, Ok(m)) if m.is_dir() => walk(&p, out),
                (p, Ok(m)) => out.push((p, m.modified().unwrap_or(UNIX_EPOCH), m.len())),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, &mut out);
    out
}

pub const THUMB: u32 = 192;

pub fn prune(mut files: Vec<(PathBuf, SystemTime, u64)>, max_bytes: u64) -> u64 {
    let pixels = |path: &Path| path.file_name()?.to_str()?.rsplit_once('-')?.1.parse().ok();
    let tmp = |path: &Path| path.extension() == Some("tmp".as_ref());
    files.retain(|(path, ..)| tmp(path) || pixels(path).is_some());
    files.sort_by_cached_key(|f| (pixels(&f.0) == Some(THUMB), f.1));
    let hour_ago = SystemTime::now()
        .checked_sub(Duration::from_secs(3600))
        .unwrap_or(UNIX_EPOCH);
    let all: u64 = files.iter().map(|(_, _, size)| size).sum();
    let mut total = all;
    for (path, modified, size) in files {
        let remove = tmp(&path) && modified < hour_ago || !tmp(&path) && total > max_bytes;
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
    let id = cover_id(key);
    if id.len() > 160 {
        return format!("h_{:x}-{size}", md5::compute(id));
    }
    let bad = |c: char| {
        c.is_control()
            || matches!(
                c,
                ':' | '/' | '\\' | '#' | '?' | '*' | '"' | '<' | '>' | '|'
            )
    };
    format!("{}-{size}", id.replace(bad, "_"))
}

fn cover_id(key: &str) -> &str {
    if let Some(start) = key.find("https://") {
        return &key[start..];
    }
    let id = crop(key).map_or(key, |(_, id)| id);
    let id = id.strip_prefix("w:").unwrap_or(id);
    id.strip_prefix("o:").unwrap_or(id)
}
