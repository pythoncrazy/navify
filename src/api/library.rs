use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Result, ensure};
use iced::futures::future::try_join_all;
use serde_json::{Value, json};

use super::json::{StreamRow, parse, with_native};
use super::{Album, Artist, Genre, Info, Lyrics, POPULAR, Playlist, Session, Song, Trio, pooled};

type Paged<T> = Result<(Vec<T>, usize)>;

fn sort_fields(sort: &str) -> [&'static str; 3] {
    match sort {
        "recent" => ["recent", "play_date", "play_date"],
        "newest" => ["newest", "recently_added", "created_at"],
        "frequent" => ["frequent", "play_count", "play_count"],
        "random" => ["random", "random", "random"],
        "name" => ["alphabeticalByName", "name", "title"],
        "artist" => ["alphabeticalByArtist", "album_artist", "artist"],
        "album" => ["alphabeticalByName", "name", "album"],
        "starred" => ["starred", "starred_at", "starred_at"],
        "year" => ["byYear", "max_year", "year"],
        "genre" => ["byGenre", "genre", "genre"],
        "rating" => ["highest", "rating", "rating"],
        _ => unreachable!("unknown sort {sort}"),
    }
}

pub(super) async fn collect<T, F: Future<Output = Paged<T>>>(
    start: usize,
    limit: Option<usize>,
    (mut step, mut max_step): (usize, usize),
    speculate: bool,
    load: impl Fn(usize, usize) -> F,
    id: fn(&T) -> &str,
) -> Paged<T> {
    let (mut rows, mut seen, mut server_total, mut batch) = (Vec::new(), HashSet::new(), 0, 1);
    let bounded = limit.is_some();
    let total = 'done: loop {
        let (at, wanted) = (start + rows.len(), limit.map_or(step, |l| l - rows.len()));
        let run = match !bounded {
            true if server_total > at => (server_total - at).div_ceil(wanted).min(4),
            true => batch,
            false => 1,
        };
        let pages = try_join_all((0..run).map(|i| load(at + i * wanted, wanted))).await?;
        batch = if speculate { 4 } else { 1 };
        for (mut page, total) in pages {
            let (at, counted) = (start + rows.len(), total > 0);
            if counted {
                server_total = total;
            }
            let Some(first) = page.first() else {
                let ok = bounded || at >= server_total;
                ensure!(ok, "The server did not return all the rows.");
                break 'done at;
            };
            let count = page.len();
            let done = counted && (bounded || at + count >= total) || bounded && count >= wanted;
            if !rows.is_empty() || !done {
                let new = seen.insert(id(first).to_owned());
                if !new {
                    if bounded && !counted {
                        break 'done at;
                    }
                    anyhow::bail!("The server repeated a page.");
                }
            }
            if bounded {
                page.truncate(wanted);
            }
            rows.extend(page);
            if done {
                let more = start + rows.len() + 1;
                break 'done if counted { total } else { more };
            }
            if count != wanted {
                (max_step, batch) = (count.min(max_step), 1);
                break;
            }
        }
        step = max_step.min(step * 2);
    };
    if !bounded && rows.capacity() - rows.len() >= 64 {
        rows.shrink_to_fit();
    }
    Ok((rows, total))
}

impl Session {
    async fn nd_list<T: StreamRow>(
        &self,
        kind: &str,
        sort: &str,
        (start, count): (usize, usize),
        extra: &[(&str, &str)],
    ) -> Paged<T> {
        let [_, album, song] = sort_fields(sort);
        let asc = matches!(sort, "name" | "artist" | "album" | "genre" | "year");
        let mut q = json!({
            "_sort": if kind == "song" { song } else { album },
            "_order": if asc { "ASC" } else { "DESC" },
            "_start": start, "_end": start + count,
        });
        match (sort, kind) {
            ("random", _) => {
                static SEED: LazyLock<u64> = LazyLock::new(|| fastrand::u64(..));
                q["seed"] = SEED.to_string().into();
            }
            ("starred", _) => q["starred"] = true.into(),
            ("rating", _) => q["has_rating"] = true.into(),
            ("recent" | "frequent", "album") => q["recently_played"] = true.into(),
            _ => {}
        }
        extra.iter().for_each(|&(k, v)| q[k] = v.into());
        self.nd(kind, q).await
    }

    async fn trio(&self, method: &str, query: impl Into<Value>, p: &str) -> Result<Trio> {
        let (mut meta, songs) = self.list(method, query, p).await?;
        with_native(self.server.native, || {
            Ok((
                parse(meta["artist"].take())?,
                parse(meta["album"].take())?,
                songs,
            ))
        })
    }

    pub async fn albums(
        &self,
        sort: &str,
        filter: &[(&str, &str)],
        start: usize,
        count: usize,
        fill: bool,
    ) -> Paged<Album> {
        if self.server.native {
            return self.nd_list("album", sort, (start, count), filter).await;
        }
        let by_genre = filter.iter().any(|(key, _)| *key == "genre");
        let [list_type, ..] = sort_fields(if by_genre { "genre" } else { sort });
        let by_year = list_type == "byYear";
        let load = |start, count| async move {
            let mut q = json!({"type": list_type, "size": count, "offset": start,
                "fromYear": by_year.then_some(0), "toYear": by_year.then_some(9999)});
            filter.iter().for_each(|&(k, v)| q[k] = v.into());
            Ok((self.vec("getAlbumList2", q, "albumList2/album").await?, 0))
        };
        if !fill || list_type == "random" {
            let (albums, _) = load(start, count).await?;
            let total = start + albums.len() + usize::from(albums.len() == count);
            return Ok((albums, total));
        }
        collect(start, Some(count), (500, 500), false, load, |a| &a.id).await
    }

    pub async fn album(&self, id: &str) -> Result<(Album, Vec<Song>)> {
        let (a, mut songs) = self.pair("getAlbum", id, "album/song").await?;
        songs.sort_by_key(|s: &Song| (s.disc, s.track));
        Ok((a, songs))
    }

    pub async fn artists(&self, start: usize, count: usize) -> Paged<Artist> {
        if self.server.native {
            let role = [("role", "albumartist")];
            return self.nd_list("artist", "name", (start, count), &role).await;
        }
        let all = self.grouped_list("getArtists", "artists/index").await?;
        let total = all.len();
        Ok((all.into_iter().skip(start).take(count).collect(), total))
    }

    pub async fn artist(&self, id: &str) -> Result<(Artist, Vec<Album>)> {
        let (mut a, v): (Artist, Vec<_>) = self.pair("getArtist", id, "artist/album").await?;
        a.song_count = v.iter().map(|a: &Album| a.song_count).sum();
        Ok((a, v))
    }

    pub async fn appears(&self, id: &str) -> Result<Vec<Album>> {
        if !self.server.native {
            return Ok(Vec::new());
        }
        let query = json!({"role_artist_id": id, "_sort": "max_year", "_order": "DESC"});
        let (mut albums, _) = self.nd::<Album>("album", query).await?;
        albums.retain(|a| !a.by(id));
        Ok(albums)
    }

    pub async fn top_songs(&self, id: &str, name: Option<&str>) -> Result<Vec<Song>> {
        if self.server.native {
            let by = [("artists_id", id)];
            return Ok(self.nd_list("song", "frequent", (0, POPULAR), &by).await?.0);
        }
        let query = match name.filter(|n| !n.is_empty()) {
            _ if self.server.supports("topSongsByArtistId") => json!({"id": id, "count": POPULAR}),
            Some(name) => json!({"artist": name, "count": POPULAR}),
            None => json!({"artist": self.artist(id).await?.0.name, "count": POPULAR}),
        };
        self.vec("getTopSongs", query, "topSongs/song").await
    }

    pub async fn artist_info(&self, id: &str) -> Result<Info> {
        let q = json!({"id": id, "count": 20});
        let mut info: Info = self.get("getArtistInfo2", q, "/artistInfo2").await?;
        if self.server.native || info.similar.iter().any(|a| a.album_count > 0) {
            info.similar.retain(|a| a.album_count > 0);
        }
        Ok(info)
    }

    pub async fn playlists(&self) -> Result<Vec<Playlist>> {
        if self.server.native {
            let q = json!({"_sort": "name", "_order": "ASC"});
            return Ok(self.nd("playlist", q).await?.0);
        }
        self.vec("getPlaylists", (), "playlists/playlist").await
    }

    pub async fn playlist(&self, id: &str) -> Result<(Playlist, Vec<Song>)> {
        pooled(self.pair("getPlaylist", id, "playlist/entry")).await
    }

    pub(super) async fn search_songs(&self, start: usize, count: usize) -> Paged<Song> {
        let q = json!({"query": "", "songCount": count, "songOffset": start, "artistCount": 0, "albumCount": 0});
        Ok((self.vec("search3", q, "searchResult3/song").await?, 0))
    }

    pub async fn all_songs(&self, sort: &str) -> Result<Vec<Song>> {
        Ok(pooled(self.songs(sort, 0, None)).await?.0)
    }

    pub async fn songs(&self, sort: &str, start: usize, limit: Option<usize>) -> Paged<Song> {
        if sort == "starred" && !self.server.native {
            let all = self.starred().await?.2;
            let (total, count) = (all.len(), limit.unwrap_or(usize::MAX));
            return Ok((all.into_iter().skip(start).take(count).collect(), total));
        }
        let load = |at, n| async move {
            if !self.server.native {
                return self.search_songs(at, n).await;
            }
            let (mut page, mut total) = self.nd_list::<Song>("song", sort, (at, n), &[]).await?;
            if matches!(sort, "recent" | "frequent")
                && let Some(played) = page.iter().position(|s| s.play_count == 0)
            {
                page.truncate(played);
                total = at + played;
            }
            Ok((page, total))
        };
        collect(start, limit, (5000, 5000), false, load, |s| &s.id).await
    }

    pub async fn top(&self) -> Result<(Vec<Artist>, Vec<Song>)> {
        if !self.server.native {
            return Ok(Default::default());
        }
        let artists = self.nd_list::<Artist>("artist", "frequent", (0, 10), &[]);
        let songs = self.songs("frequent", 0, Some(4));
        let ((mut artists, _), (songs, _)) = tokio::try_join!(artists, songs)?;
        artists.retain(|a| a.play_count > 0);
        Ok((artists, songs))
    }

    pub async fn search(&self, text: &str, n: usize) -> Result<Trio> {
        let q = json!({"query": text, "artistCount": n, "albumCount": n, "songCount": n});
        self.trio("search3", q, "searchResult3/song").await
    }

    pub async fn starred(&self) -> Result<Trio> {
        pooled(self.trio("getStarred2", (), "starred2/song")).await
    }

    pub async fn stars(&self) -> Result<Vec<(usize, Box<str>)>> {
        if !self.server.native {
            return Ok(Vec::new());
        }
        let newest = async |kind| {
            let (rows, total) = self.nd_list::<Value>(kind, "starred", (0, 1), &[]).await?;
            let at = rows.first().and_then(|row| row["starredAt"].as_str());
            Ok::<_, anyhow::Error>((total, at.unwrap_or_default().into()))
        };
        let mut seen = try_join_all(["song", "album", "artist"].map(newest)).await?;
        let day = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() / 86400;
        seen.push((day as usize, "".into()));
        Ok(seen)
    }

    pub async fn genres(&self) -> Result<Vec<Genre>> {
        let mut genres: Vec<Genre> = self.get("getGenres", (), "/genres/genre").await?;
        genres.sort_by_cached_key(|g| g.name.to_lowercase());
        Ok(genres)
    }

    pub async fn extensions(&self) -> Result<Vec<String>> {
        let path = "/openSubsonicExtensions";
        let all: Vec<Value> = self.get("getOpenSubsonicExtensions", (), path).await?;
        let names = all.iter().filter_map(|e| e["name"].as_str());
        Ok(names.map(str::to_string).collect())
    }

    pub async fn lyrics(&self, id: &str) -> Result<Vec<Lyrics>> {
        self.lyrics_of(id, None, None).await
    }

    pub async fn lyrics_of(
        &self,
        id: &str,
        artist: Option<&str>,
        title: Option<&str>,
    ) -> Result<Vec<Lyrics>> {
        if self.server.supports("songLyrics") {
            let path = "/lyricsList/structuredLyrics";
            return self.get("getLyricsBySongId", json!({"id": id}), path).await;
        }
        let (artist, title) = match (artist, title) {
            (Some(a), Some(t)) if !t.is_empty() => (a.to_owned(), t.to_owned()),
            _ => {
                let s = self.song(id).await?;
                (
                    s["artist"].as_str().unwrap_or_default().to_owned(),
                    s["title"].as_str().unwrap_or_default().to_owned(),
                )
            }
        };
        if artist.is_empty() && title.is_empty() {
            return Ok(Vec::new());
        }
        let q = json!({
            "artist": (!artist.is_empty()).then_some(artist),
            "title": (!title.is_empty()).then_some(title),
        });
        let text: String = self.get("getLyrics", q, "/lyrics/value").await?;
        let lines: Vec<_> = text
            .lines()
            .map(|l| (None, l.trim_end().to_owned()))
            .collect();
        if lines.iter().all(|(_, l)| l.is_empty()) {
            return Ok(Vec::new());
        }
        Ok(vec![Lyrics {
            synced: false,
            offset: 0,
            lines,
        }])
    }

    pub async fn radios(&self) -> Result<Vec<Song>> {
        let p = "internetRadioStations/internetRadioStation";
        self.vec("getInternetRadioStations", (), p).await
    }

    pub async fn song(&self, id: &str) -> Result<Value> {
        self.get("getSong", json!({"id": id}), "/song").await
    }

    pub async fn indexes(&self) -> Result<Vec<Artist>> {
        pooled(self.grouped_list("getIndexes", "indexes/index")).await
    }

    pub async fn directory(&self, id: &str) -> Result<(String, Vec<Song>)> {
        let q = json!({"id": id});
        let (mut folder, songs) =
            pooled(self.list("getMusicDirectory", q, "directory/child")).await?;
        Ok((parse(folder["name"].take())?, songs))
    }

    pub async fn similar_songs(&self, id: &str, count: usize) -> Result<Vec<Song>> {
        let q = json!({"id": id, "count": count});
        self.vec("getSimilarSongs2", q, "similarSongs2/song").await
    }
}
