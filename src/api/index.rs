use std::collections::HashSet;
use std::ops::RangeInclusive;

use anyhow::{Result, ensure};
use iced::futures::future::try_join_all;
use serde::Deserialize;
use serde_json::{Value, json};

use super::library::all_songs_query;
use super::pool::POOL;
use super::{Album, Artist, Data, Session, Song, Trio};

const NEWER_PAGE: usize = 20;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Group {
    artist: Vec<Artist>,
}

impl Session {
    pub async fn scanned(&self) -> Result<Option<String>> {
        let status: Value = self.get("getScanStatus", (), "/scanStatus").await?;
        let last = status["lastScan"].as_str().unwrap_or_default();
        Ok((status["scanning"] != true).then(|| last.into()))
    }

    pub async fn newer(
        &self,
        sort: &str,
        field: &str,
        since: &str,
        fresh: bool,
    ) -> Result<(String, Vec<Value>)> {
        let (mut rows, mut step, after) = (Vec::new(), 1, since.trim_end_matches('Z'));
        loop {
            let start = rows.len();
            let query =
                json!({"_sort": sort, "_order": "DESC", "_start": start, "_end": start + step});
            let (page, _) = self.nd::<Value>("song", query).await?;
            let newer = |row: &Value| {
                row[field]
                    .as_str()
                    .is_some_and(|at| at.trim_end_matches('Z') > after)
            };
            let full = page.len() == step && page.iter().all(newer);
            rows.extend(page.into_iter().take_while(newer));
            if fresh || !full {
                break;
            }
            step = NEWER_PAGE;
        }
        let mark = rows.first().and_then(|row| row[field].as_str());
        Ok((mark.unwrap_or(since).into(), rows))
    }

    pub async fn lyrics_page(&self, start: usize, n: usize) -> Result<(Vec<String>, usize, usize)> {
        const MARKS: [char; 7] = ['\t', '\x1c', '\x1d', '\x1e', '\x1f', '\u{85}', '\u{2029}'];
        let query = json!({"_sort": "id", "_order": "ASC", "_start": start, "_end": start + n});
        let (rows, total) = self.nd::<Value>("song", query).await?;
        let lines = rows.iter().filter_map(|row| {
            let all: Vec<Value> = serde_json::from_str(row["lyrics"].as_str()?).ok()?;
            let parts = all.iter().flat_map(|part| {
                let offset = part["offset"].as_i64().unwrap_or(0);
                let lines = part["line"].as_array().into_iter().flatten();
                lines.map(move |line| (offset, line))
            });
            let (mut words, mut lines) = (Vec::new(), Vec::new());
            for (offset, line) in parts {
                let start = line["start"].as_i64();
                let start = start.map(|ms| (ms - offset).max(0).to_string());
                for text in line["value"].as_str().unwrap_or_default().lines() {
                    let text = text.replace(MARKS, " ").trim().to_owned();
                    if !text.is_empty() {
                        lines.push(format!("{}\x1e{text}", start.as_deref().unwrap_or("")));
                        words.push(text);
                    }
                }
            }
            let text = super::fold(&words.join(" "));
            let id = row["id"].as_str()?;
            (!text.is_empty()).then(|| format!("{id}\t{text}\t{}", lines.join("\x1f")))
        });
        Ok((lines.collect(), rows.len(), total))
    }

    pub async fn everything(&self) -> Result<Trio> {
        let albums = self.pages(
            "getAlbumList2",
            ["albumList2", "album"],
            500..=500,
            |start, size| json!({"type": "alphabeticalByName", "size": size, "offset": start}),
            |a: &Album| &a.id,
        );
        let songs = self.pages(
            "search3",
            ["searchResult3", "song"],
            1250..=5000,
            all_songs_query,
            |s: &Song| &s.id,
        );
        let artists = self.grouped_artists("getArtists", "/artists/index");
        let all = async { tokio::try_join!(artists, albums, songs) };
        POOL.scope(Default::default(), all).await
    }

    async fn pages<T: Data>(
        &self,
        method: &str,
        path: [&str; 2],
        sizes: RangeInclusive<usize>,
        query: impl Fn(usize, usize) -> Value,
        id: fn(&T) -> &str,
    ) -> Result<Vec<T>> {
        let (mut size, mut max_size) = sizes.into_inner();
        let mut all = Vec::new();
        let mut first_ids = HashSet::new();
        let mut batch = 1;
        loop {
            let page = |i: usize| self.list::<T>(method, query(all.len() + i * size, size), path);
            let pages = try_join_all((0..batch).map(page)).await?;
            batch = 4;
            for (_, rows) in pages {
                let Some(first) = rows.first() else {
                    all.shrink_to_fit();
                    return Ok(all);
                };
                let new = first_ids.insert(id(first).to_owned());
                ensure!(new, "The server repeated a page.");
                let count = rows.len();
                all.extend(rows);
                if count != size {
                    max_size = count.min(max_size);
                    batch = 1;
                    break;
                }
            }
            size = max_size.min(size * 2);
        }
    }

    pub(super) async fn grouped_artists(&self, method: &str, ptr: &str) -> Result<Vec<Artist>> {
        let groups: Vec<Group> = self.get(method, (), ptr).await?;
        Ok(groups.into_iter().flat_map(|group| group.artist).collect())
    }
}
