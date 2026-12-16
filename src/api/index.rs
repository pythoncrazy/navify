use std::collections::HashSet;
use std::ops::RangeInclusive;

use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};

use super::json::{parse, take};
use super::library::all_songs_query;
use super::pool::POOL;
use super::{Album, Artist, Data, Session, Song, Trio};

impl Session {
    pub async fn scanned(&self) -> Result<Option<String>> {
        let status: Value = self.get("getScanStatus", (), "/scanStatus").await?;
        let last = status["lastScan"].as_str().unwrap_or_default();
        Ok((status["scanning"] != true).then(|| last.into()))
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
        POOL.scope(Default::default(), async {
            tokio::try_join!(artists, albums, songs)
        })
        .await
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
            let pages = iced::futures::future::try_join_all(pages).await?;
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
        let groups = match self.raw(method, Value::Null, ptr).await? {
            Value::Array(groups) => groups,
            Value::Null => return Ok(Vec::new()),
            _ => bail!("The server returned an unexpected response."),
        };
        let mut artists = Vec::new();
        for mut group in groups {
            artists.extend(parse::<Vec<Artist>>(take(&mut group, "artist"))?);
        }
        Ok(artists)
    }
}
