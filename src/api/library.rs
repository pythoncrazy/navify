use std::collections::HashSet;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::LazyLock;
use std::time::SystemTime;

use anyhow::{Result, ensure};
use serde_json::{Value, json};

use super::json::{parse, take};
use super::pool::POOL;
use super::{Album, Artist, Data, Genre, Info, Lyrics, Playlist, Session, Song, Trio};

type Paged<T> = Result<(Vec<T>, usize)>;
type Q<'a> = [(&'a str, &'a str)];

const SORTS: [[&str; 4]; 11] = [
    ["recent", "recent", "play_date", "play_date"],
    ["newest", "newest", "recently_added", "created_at"],
    ["frequent", "frequent", "play_count", "play_count"],
    ["random", "random", "random", "random"],
    ["name", "alphabeticalByName", "name", "title"],
    ["artist", "alphabeticalByArtist", "album_artist", "artist"],
    ["album", "alphabeticalByName", "name", "album"],
    ["starred", "starred", "starred_at", "starred_at"],
    ["year", "byYear", "max_year", "year"],
    ["genre", "byGenre", "genre", "genre"],
    ["rating", "highest", "rating", "rating"],
];

fn sort_row(sort: &str) -> &'static [&'static str; 4] {
    SORTS.iter().find(|r| r[0] == sort).expect("a known sort")
}

fn sorted(sort: &str, col: usize, off: usize, n: usize) -> Value {
    let asc = matches!(sort, "name" | "artist" | "album" | "genre" | "year");
    let order = if asc { "ASC" } else { "DESC" };
    let mut q =
        json!({"_sort": sort_row(sort)[col], "_order": order, "_start": off, "_end": off + n});
    if sort == "random" {
        static SEED: LazyLock<u64> = LazyLock::new(|| RandomState::new().hash_one(0));
        q["seed"] = SEED.to_string().into();
    }
    let only = match (sort, col) {
        ("starred", _) => "starred",
        ("rating", _) => "has_rating",
        ("recent" | "frequent", 2) => "recently_played",
        _ => return q,
    };
    q[only] = true.into();
    q
}

impl Session {
    async fn pages<T: Data>(
        &self,
        method: &str,
        fields: [&str; 2],
        mut n: usize,
        mut max: usize,
        q: impl Fn(usize, usize) -> Value,
        id: fn(&T) -> &str,
    ) -> Result<Vec<T>> {
        let page = async |off: usize, n: usize| {
            self.list::<T>(method, q(off, n), fields).await.map(|r| r.1)
        };
        let mut all = Vec::new();
        let mut starts = HashSet::new();
        let mut batch = 1;
        loop {
            let next = (0..batch).map(|i| page(all.len() + i * n, n));
            let next = iced::futures::future::try_join_all(next).await?;
            batch = 4;
            for rows in next {
                let Some(first) = rows.first() else {
                    all.shrink_to_fit();
                    return Ok(all);
                };
                ensure!(
                    starts.insert(id(first).to_owned()),
                    "The server repeated a page."
                );
                let len = rows.len();
                all.extend(rows);
                if len != n {
                    max = len.min(max);
                    batch = 1;
                    break;
                }
            }
            n = max.min(n * 2);
        }
    }

    async fn index(&self, method: &str, ptr: &str) -> Result<Vec<Artist>> {
        let v = self.raw(method, ().into(), ptr).await?;
        let groups = match v {
            Value::Array(a) => a,
            Value::Null => return Ok(Vec::new()),
            _ => anyhow::bail!("The server returned an unexpected response."),
        };
        let mut artists = Vec::new();
        for mut group in groups {
            artists.extend(parse::<Vec<Artist>>(take(&mut group, "artist"))?);
        }
        Ok(artists)
    }

    async fn trio(&self, method: &str, q: Value, kind: &str) -> Result<Trio> {
        let (mut v, songs) = self.list(method, q, [kind, "song"]).await?;
        Ok((
            parse(take(&mut v, "artist"))?,
            parse(take(&mut v, "album"))?,
            songs,
        ))
    }

    pub(crate) async fn album_page(
        &self,
        sort: &str,
        filter: &Q<'_>,
        off: usize,
        n: usize,
        fill: bool,
    ) -> Paged<Album> {
        if self.server.native {
            let mut q = sorted(sort, 2, off, n);
            filter.iter().for_each(|&(k, v)| q[k] = v.into());
            return self.nd("album", q).await;
        }
        let genre = filter.iter().any(|f| f.0 == "genre");
        let t = if genre { "byGenre" } else { sort_row(sort)[1] };
        let y = t == "byYear";
        let load = |at: usize, size: usize| async move {
            let mut q = json!({"type": t, "size": size, "offset": at,
                "fromYear": y.then_some(0), "toYear": y.then_some(9999)});
            filter.iter().for_each(|&(k, v)| q[k] = v.into());
            Ok((
                self.list::<Album>("getAlbumList2", q, ["albumList2", "album"])
                    .await?
                    .1,
                0,
            ))
        };
        if !fill || t == "random" {
            let (list, _) = load(off, n).await?;
            let total = off + list.len() + usize::from(list.len() == n);
            return Ok((list, total));
        }
        Self::collect(off, Some(n), load, |a| &a.id).await
    }

    pub async fn albums(&self, sort: &str, filter: &Q<'_>, off: usize, n: usize) -> Paged<Album> {
        self.album_page(sort, filter, off, n, true).await
    }

    pub async fn album(&self, id: &str) -> Result<(Album, Vec<Song>)> {
        let (album, mut songs) = self.detail("album", id, "song").await?;
        songs.sort_by_key(|s: &Song| (s.disc, s.track));
        Ok((album, songs))
    }

    pub async fn artists(&self, off: usize, n: usize) -> Paged<Artist> {
        if self.server.native {
            let mut q = sorted("name", 2, off, n);
            q["role"] = "albumartist".into();
            return self.nd("artist", q).await;
        }
        let all = self.index("getArtists", "/artists/index").await?;
        let total = all.len();
        Ok((all.into_iter().skip(off).take(n).collect(), total))
    }

    pub async fn artist(&self, id: &str) -> Result<(Artist, Vec<Album>)> {
        let (mut a, albums): (Artist, Vec<Album>) = self.detail("artist", id, "album").await?;
        a.song_count = albums.iter().map(|x| x.song_count).sum();
        Ok((a, albums))
    }

    pub async fn appears(&self, id: &str) -> Result<Vec<Album>> {
        if !self.server.native {
            return Ok(Vec::new());
        }
        let q = json!({"role_artist_id": id, "_sort": "max_year", "_order": "DESC"});
        let (v, _): (Vec<Album>, _) = self.nd("album", q).await?;
        Ok(v.into_iter().filter(|a| !a.by(id)).collect())
    }

    pub async fn top_songs(&self, id: &str) -> Result<Vec<Song>> {
        self.artist_top(id, None).await
    }

    pub(crate) async fn artist_top(&self, id: &str, name: Option<&str>) -> Result<Vec<Song>> {
        if self.server.native {
            let mut q = sorted("frequent", 3, 0, 10);
            q["artists_id"] = id.into();
            return Ok(self.nd("song", q).await?.0);
        }
        let by_id = self.server.ext.iter().any(|e| e == "topSongsByArtistId");
        let q = match (by_id, name.filter(|n| !n.is_empty())) {
            (true, _) => json!({"id": id, "count": 20}),
            (false, Some(name)) => json!({"artist": name, "count": 20}),
            (false, None) => json!({"artist": self.artist(id).await?.0.name, "count": 20}),
        };
        self.get("getTopSongs", q, "/topSongs/song").await
    }

    pub async fn artist_info(&self, id: &str) -> Result<Info> {
        let q = json!({"id": id, "count": 20});
        let mut i: Info = self.get("getArtistInfo2", q, "/artistInfo2").await?;
        i.similar.retain(|a| a.album_count > 0);
        Ok(i)
    }

    pub async fn playlists(&self) -> Result<Vec<Playlist>> {
        if self.server.native {
            let q = json!({"_sort": "name", "_order": "ASC"});
            return Ok(self.nd("playlist", q).await?.0);
        }
        self.get("getPlaylists", (), "/playlists/playlist").await
    }

    pub async fn playlist(&self, id: &str) -> Result<(Playlist, Vec<Song>)> {
        POOL.scope(Default::default(), self.detail("playlist", id, "entry"))
            .await
    }

    pub async fn songs(&self, sort: &str, off: usize, n: usize) -> Paged<Song> {
        self.collect_songs(sort, off, Some(n)).await
    }

    async fn collect<T, F: Future<Output = Paged<T>>>(
        off: usize,
        limit: Option<usize>,
        load: impl Fn(usize, usize) -> F,
        id: fn(&T) -> &str,
    ) -> Paged<T> {
        let mut rows = Vec::new();
        let mut starts = HashSet::new();
        let mut expected = 0;
        loop {
            let at = off + rows.len();
            let n = limit.map_or(5000, |n| n - rows.len());
            if n == 0 {
                return Ok((rows, at));
            }
            let (mut page, total) = load(at, n).await?;
            if total > 0 {
                expected = total;
            }
            let Some(first) = page.first() else {
                ensure!(
                    limit.is_some() || at >= expected,
                    "The server did not return all the rows."
                );
                return Ok((rows, at));
            };
            let done = total > 0 && at + page.len() >= total;
            let full = limit.is_some() && (total > 0 || page.len() >= n);
            if !rows.is_empty() || !(done || full) {
                ensure!(
                    starts.insert(id(first).to_owned()),
                    "The server repeated a page."
                );
            }
            if limit.is_some() {
                page.truncate(n);
            }
            let end = at + page.len();
            if rows.is_empty() {
                rows = page;
            } else {
                rows.extend(page);
            }
            if done || full {
                return Ok((rows, if total > 0 { total } else { end + 1 }));
            }
        }
    }

    async fn collect_songs(&self, sort: &str, off: usize, limit: Option<usize>) -> Paged<Song> {
        if sort == "starred" && !self.server.native {
            let all = self.starred().await?.2;
            let (total, n) = (all.len(), limit.unwrap_or(usize::MAX));
            return Ok((all.into_iter().skip(off).take(n).collect(), total));
        }
        let load = |at: usize, n: usize| async move {
            if !self.server.native {
                let q = json!({"query": "", "songCount": n, "songOffset": at,
                    "artistCount": 0, "albumCount": 0});
                return Ok((
                    self.list("search3", q, ["searchResult3", "song"]).await?.1,
                    0,
                ));
            }
            let (mut page, mut total) = self.nd::<Song>("song", sorted(sort, 3, at, n)).await?;
            if matches!(sort, "recent" | "frequent")
                && let Some(i) = page.iter().position(|s| s.play_count == 0)
            {
                page.truncate(i);
                total = at + i;
            }
            Ok((page, total))
        };
        Self::collect(off, limit, load, |s| &s.id).await
    }

    pub async fn all_songs(&self, sort: &str) -> Result<Vec<Song>> {
        POOL.scope(Default::default(), async {
            let mut songs = self.collect_songs(sort, 0, None).await?.0;
            songs.shrink_to_fit();
            Ok(songs)
        })
        .await
    }

    pub async fn top(&self) -> Result<(Vec<Artist>, Vec<Song>)> {
        if !self.server.native {
            return Ok(Default::default());
        }
        let q = json!({"_sort": "play_count", "_order": "DESC", "_start": 0, "_end": 10});
        let (a, s) =
            tokio::try_join!(self.nd::<Artist>("artist", q), self.songs("frequent", 0, 4))?;
        Ok((a.0.into_iter().filter(|a| a.play_count > 0).collect(), s.0))
    }

    pub async fn search(&self, query: &str, n: usize) -> Result<Trio> {
        let q = json!({"query": query, "artistCount": n, "albumCount": n, "songCount": n});
        self.trio("search3", q, "searchResult3").await
    }

    pub async fn scanned(&self) -> Result<Option<String>> {
        let v: Value = self.get("getScanStatus", (), "/scanStatus").await?;
        Ok((v["scanning"] != true).then(|| v["lastScan"].as_str().unwrap_or_default().into()))
    }

    pub async fn everything(&self) -> Result<Trio> {
        let albums = self.pages(
            "getAlbumList2",
            ["albumList2", "album"],
            500,
            500,
            |o, n| json!({"type": "alphabeticalByName", "size": n, "offset": o}),
            |a: &Album| &a.id,
        );
        let songs = self.pages(
            "search3",
            ["searchResult3", "song"],
            1250,
            5000,
            |o, n| json!({"query": "", "songCount": n, "songOffset": o, "artistCount": 0, "albumCount": 0}),
            |s: &Song| &s.id,
        );
        let artists = self.index("getArtists", "/artists/index");
        POOL.scope(Default::default(), async {
            tokio::try_join!(artists, albums, songs)
        })
        .await
    }

    pub async fn starred(&self) -> Result<Trio> {
        POOL.scope(
            Default::default(),
            self.trio("getStarred2", ().into(), "starred2"),
        )
        .await
    }

    pub async fn stars(&self) -> Result<Vec<(usize, Box<str>)>> {
        let q = json!({"starred": true, "_sort": "starred_at", "_order": "DESC", "_start": 0, "_end": 1});
        let q = &q;
        let one = |path| async move {
            let (rows, n) = self.nd::<Value>(path, q.clone()).await?;
            let at = rows
                .first()
                .and_then(|r| r["starredAt"].as_str())
                .unwrap_or_default();
            Ok::<_, anyhow::Error>((n, at.into()))
        };
        let (a, b, c) = tokio::try_join!(one("song"), one("album"), one("artist"))?;
        let day = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_secs()
            / 86400;
        Ok(vec![a, b, c, (day as usize, "".into())])
    }

    pub async fn genres(&self) -> Result<Vec<Genre>> {
        self.get("getGenres", (), "/genres/genre").await
    }

    pub async fn extensions(&self) -> Result<Vec<String>> {
        let ptr = "/openSubsonicExtensions";
        let ext: Vec<Value> = self.get("getOpenSubsonicExtensions", (), ptr).await?;
        let names = ext.iter().filter_map(|e| e["name"].as_str());
        Ok(names.map(str::to_string).collect())
    }

    pub async fn lyrics(&self, id: &str) -> Result<Vec<Lyrics>> {
        if !self.server.ext.iter().any(|e| e == "songLyrics") {
            return Ok(Vec::new());
        }
        let ptr = "/lyricsList/structuredLyrics";
        self.get("getLyricsBySongId", json!({"id": id}), ptr).await
    }

    pub async fn radios(&self) -> Result<Vec<Song>> {
        let ptr = "/internetRadioStations/internetRadioStation";
        self.get("getInternetRadioStations", (), ptr).await
    }

    pub async fn song(&self, id: &str) -> Result<Value> {
        self.get("getSong", json!({"id": id}), "/song").await
    }

    pub async fn indexes(&self) -> Result<Vec<Artist>> {
        self.index("getIndexes", "/indexes/index").await
    }

    pub async fn directory(&self, id: &str) -> Result<(String, Vec<Song>)> {
        let (d, children) = self
            .list(
                "getMusicDirectory",
                json!({"id": id}),
                ["directory", "child"],
            )
            .await?;
        Ok((d["name"].as_str().unwrap_or_default().to_owned(), children))
    }

    pub async fn similar_songs(&self, id: &str, n: usize) -> Result<Vec<Song>> {
        let q = json!({"id": id, "count": n});
        self.get("getSimilarSongs2", q, "/similarSongs2/song").await
    }
}
