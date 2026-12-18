use std::collections::HashSet;
use std::ops::RangeInclusive;

use anyhow::{Result, ensure};
use iced::futures::future::try_join_all;
use serde::Deserialize;
use serde_json::{Value, json};

use super::library::all_songs_query;
use super::pool::POOL;
use super::{Album, Artist, Data, Session, Song, Trio};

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
        let step = if fresh { 1 } else { 20 };
        let mut rows = Vec::new();
        loop {
            let start = rows.len();
            let query =
                json!({"_sort": sort, "_order": "DESC", "_start": start, "_end": start + step});
            let (page, _) = self.nd::<Value>("song", query).await?;
            let newer = |row: &Value| row[field].as_str().is_some_and(|at| at > since);
            let full = page.len() == step && page.iter().all(newer);
            rows.extend(page.into_iter().take_while(newer));
            if fresh || !full {
                break;
            }
        }
        let mark = rows.first().and_then(|row| row[field].as_str());
        Ok((mark.unwrap_or(since).into(), rows))
    }

    pub async fn lyrics_page(
        &self,
        start: usize,
        count: usize,
    ) -> Result<(Vec<String>, usize, usize)> {
        let query = json!({"_sort": "id", "_order": "ASC", "_start": start, "_end": start + count});
        let (rows, total) = self.nd::<Value>("song", query).await?;
        let lines = rows.iter().filter_map(|row| {
            let all: Vec<Value> = serde_json::from_str(row["lyrics"].as_str()?).ok()?;
            let parts = all.iter().filter_map(|part| part["line"].as_array());
            let lines = parts.flatten().filter_map(|line| {
                let start = line["start"]
                    .as_u64()
                    .map_or(String::new(), |ms| ms.to_string());
                Some(
                    line["value"]
                        .as_str()?
                        .lines()
                        .map(move |text| (start.clone(), text)),
                )
            });
            let lines = lines.flatten().map(|(start, line)| {
                (
                    start,
                    line.replace(['\t', '\x1e', '\x1f'], " ").trim().to_owned(),
                )
            });
            let lines: Vec<_> = lines.filter(|(_, line)| !line.is_empty()).collect();
            let text = lines.iter().map(|(_, line)| line.as_str());
            let text = super::fold(&text.collect::<Vec<_>>().join(" "));
            let lines = lines
                .iter()
                .map(|(start, line)| format!("{start}\x1e{line}"));
            let id = row["id"].as_str()?;
            (!text.is_empty())
                .then(|| format!("{id}\t{text}\t{}", lines.collect::<Vec<_>>().join("\x1f")))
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
            let pages =
                (0..batch).map(|i| self.list::<T>(method, query(all.len() + i * size, size), path));
            let pages = try_join_all(pages).await?;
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
