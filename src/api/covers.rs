use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Result, anyhow, ensure};
use bytes::Bytes;
use reqwest::{Url, header};
use serde_json::{Value, json};
use tokio::fs;

use super::{Session, net_err, off, send};

impl Session {
    pub fn cover_file(&self, key: &str, size: u32) -> PathBuf {
        let name = cover_id(key).replace([':', '/', '\\', '#'], "_");
        cache_dir("covers")
            .join(&self.server.id)
            .join(format!("{name}-{size}"))
    }

    pub async fn cover(&self, key: &str, size: u32) -> Result<Bytes> {
        let file = self.cover_file(key, size);
        if let Ok(saved) = fs::read(&file).await
            && !saved.is_empty()
        {
            return Ok(saved.into());
        }
        let id = cover_id(key);
        let url = if id.starts_with("https://") {
            id.to_string()
        } else {
            let id = id.split('#').next();
            self.url("getCoverArt", &json!({"id": id, "size": size}))
        };
        let response = send(self.http.get(url)).await?;
        let status = response.status().as_u16();
        ensure!(
            status < 300,
            "The server returned HTTP {status} for cover art."
        );
        let kind = response.headers().get(header::CONTENT_TYPE);
        let kind = kind.and_then(|k| k.to_str().ok()).unwrap_or_default();
        let text = ["json", "xml", "text"].iter().any(|t| kind.contains(t));
        ensure!(!text, "The server did not return a cover image.");
        let cover = response.bytes().await.map_err(net_err)?;
        ensure!(
            !cover.is_empty(),
            "The server returned an empty cover image."
        );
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
        let response = send(self.http.get(url)).await;
        let response = response.map_err(|e| anyhow!("TheAudioDB: {e}"))?;
        let status = response.status().as_u16();
        ensure!(status < 300, "TheAudioDB returned HTTP {status}.");
        let body = response.bytes().await;
        let body = body.map_err(|e| anyhow!("TheAudioDB: {}", net_err(e)))?;
        let body: Value = serde_json::from_slice(&body)?;
        let wanted = Some(artist.to_lowercase());
        let found = body["artists"].as_array().into_iter().flatten().find(|a| {
            let name = a["strArtist"].as_str().map(str::to_lowercase);
            music_brainz_id.is_some() || name == wanted
        });
        let banner = found.and_then(|a| a["strArtistFanart"].as_str());
        Ok(banner.unwrap_or_default().into())
    }
}

pub fn cache_dir(kind: &str) -> PathBuf {
    crate::config::dir("cache").join("navify").join(kind)
}

pub fn cache_files(dir: &Path) -> Vec<(PathBuf, SystemTime, u64)> {
    let (mut files, mut dirs) = (Vec::new(), vec![dir.to_path_buf()]);
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let (path, Ok(meta)) = (entry.path(), entry.metadata()) else {
                continue;
            };
            if meta.is_dir() {
                dirs.push(path);
            } else {
                let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                files.push((path, modified, meta.len()));
            }
        }
    }
    files
}

pub fn prune(dir: &Path, max_bytes: u64) {
    let mut files = cache_files(dir);
    files.sort_by_key(|&(_, modified, _)| modified);
    let hour_ago = SystemTime::now() - Duration::from_secs(3600);
    let mut total: u64 = files.iter().map(|(_, _, size)| size).sum();
    for (path, modified, size) in files {
        let remove = match path.extension() == Some("tmp".as_ref()) {
            true => modified < hour_ago,
            false => total > max_bytes,
        };
        if remove && std::fs::remove_file(&path).is_ok() {
            total -= size;
        }
    }
}

fn cover_id(key: &str) -> &str {
    if let Some(start) = key.find("https://") {
        return &key[start..];
    }
    let banner = key.strip_prefix('b').and_then(|rest| rest.split_once(':'));
    let banner = banner.filter(|(aspect, _)| aspect.parse::<f32>().is_ok());
    let id = banner.map_or(key, |(_, id)| id);
    let id = id.strip_prefix("w:").unwrap_or(id);
    id.strip_prefix("o:").unwrap_or(id)
}
