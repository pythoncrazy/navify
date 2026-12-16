use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Result, anyhow, ensure};
use bytes::Bytes;
use serde_json::{Value, json};
use tokio::fs;

use super::{Session, net_err, off};

impl Session {
    pub fn cover_file(&self, id: &str, size: u32) -> PathBuf {
        let id = cover_id(id);
        let name = format!("{}-{size}", id.replace([':', '/', '\\', '#'], "_"));
        cache_dir("covers").join(&self.server.id).join(name)
    }

    pub async fn cover(&self, id: &str, size: u32) -> Result<Bytes> {
        let file = self.cover_file(id, size);
        if let Ok(b) = fs::read(&file).await
            && !b.is_empty()
        {
            return Ok(b.into());
        }
        let id = cover_id(id);
        let url = match id.starts_with("https://") {
            true => id.to_string(),
            false => {
                let id = id.split('#').next();
                self.url("getCoverArt", &json!({"id": id, "size": size}))
            }
        };
        let res = self.http.get(url).send().await.map_err(net_err)?;
        let status = res.status().as_u16();
        let http = format!("The server returned HTTP {status} for cover art.");
        ensure!(status < 300, http);
        let kind = res.headers().get(reqwest::header::CONTENT_TYPE);
        let kind = kind.and_then(|k| k.to_str().ok()).unwrap_or_default();
        let text = ["json", "xml", "text"].iter().any(|t| kind.contains(t));
        ensure!(!text, "The server did not return a cover image.");
        let b = res.bytes().await.map_err(net_err)?;
        ensure!(!b.is_empty(), "The server returned an empty cover image.");
        let save = b.clone();
        let _ = off(move || crate::config::write(&file, &save, false)).await;
        Ok(b)
    }

    pub async fn banner(&self, q: &str) -> Result<String> {
        let base = "https://www.theaudiodb.com/api/v1/json/123";
        let (path, k, v) = match q.strip_prefix("mb:") {
            Some(m) => ("artist-mb", "i", m),
            None => ("search", "s", q),
        };
        let url = reqwest::Url::parse_with_params(&format!("{base}/{path}.php"), [(k, v)])?;
        let err = |e| anyhow!("TheAudioDB: {}", net_err(e));
        let res = self.http.get(url).send().await.map_err(err)?;
        let status = res.status().as_u16();
        ensure!(status < 300, "TheAudioDB returned HTTP {status}.");
        let v: Value = serde_json::from_slice(&res.bytes().await.map_err(err)?)?;
        let low = Some(q.to_lowercase());
        let same = |a: &&Value| a["strArtist"].as_str().map(str::to_lowercase) == low;
        let mut hit = v["artists"].as_array().into_iter().flatten();
        let hit = hit.find(|a| q.starts_with("mb:") || same(a));
        let art = hit.and_then(|a| a["strArtistFanart"].as_str());
        Ok(art.unwrap_or("").into())
    }
}

pub fn cache_dir(kind: &str) -> PathBuf {
    crate::config::dir("cache").join("navify").join(kind)
}

pub fn cache_files(dir: &Path) -> Vec<(PathBuf, SystemTime, u64)> {
    let (mut out, mut dirs) = (Vec::new(), vec![dir.to_path_buf()]);
    while let Some(d) = dirs.pop() {
        let entries = std::fs::read_dir(d).into_iter().flatten().flatten();
        for (p, m) in entries.filter_map(|e| Some((e.path(), e.metadata().ok()?))) {
            match m.is_dir() {
                true => dirs.push(p),
                false => out.push((p, m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len())),
            }
        }
    }
    out
}

pub fn prune(dir: &Path, cap: u64) {
    let mut files = cache_files(dir);
    files.sort_by_key(|f| f.1);
    let old = SystemTime::now() - Duration::from_secs(3600);
    let mut total: u64 = files.iter().map(|f| f.2).sum();
    for (p, time, size) in files {
        let tmp = p.extension() == Some("tmp".as_ref());
        if (if tmp { time < old } else { total > cap }) && std::fs::remove_file(&p).is_ok() {
            total -= size;
        }
    }
}

fn cover_id(id: &str) -> &str {
    if let Some(i) = id.find("https://") {
        return &id[i..];
    }
    let wide = id.strip_prefix('b').and_then(|r| r.split_once(':'));
    let wide = wide.filter(|(n, _)| n.parse::<f32>().is_ok());
    let id = wide.map_or(id, |w| w.1);
    ["w:", "o:"]
        .iter()
        .fold(id, |id, p| id.strip_prefix(p).unwrap_or(id))
}
