use std::collections::HashSet;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Result, ensure};
use serde_json::{Value, json};

use super::json::{parse, take};
use super::pool::POOL;
use super::{Album, Artist, Genre, Info, Lyrics, Playlist, Session, Song, Trio};

const ALL_ROWS_PAGE: usize = 5000;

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

fn native_query(kind: &str, sort: &str, start: usize, count: usize) -> Value {
    let [_, album_field, song_field] = sort_fields(sort);
    let ascending = matches!(sort, "name" | "artist" | "album" | "genre" | "year");
    let mut query = json!({
        "_sort": if kind == "song" { song_field } else { album_field },
        "_order": if ascending { "ASC" } else { "DESC" },
        "_start": start,
        "_end": start + count,
    });
    if sort == "random" {
        static SEED: LazyLock<u64> = LazyLock::new(|| RandomState::new().hash_one(0));
        query["seed"] = SEED.to_string().into();
    }
    let only = match (sort, kind) {
        ("starred", _) => "starred",
        ("rating", _) => "has_rating",
        ("recent" | "frequent", "album") => "recently_played",
        _ => return query,
    };
    query[only] = true.into();
    query
}

pub(super) fn all_songs_query(start: usize, count: usize) -> Value {
    json!({"query": "", "songCount": count, "songOffset": start,
        "artistCount": 0, "albumCount": 0})
}

async fn collect<T, F: Future<Output = Paged<T>>>(
    start: usize,
    limit: Option<usize>,
    load: impl Fn(usize, usize) -> F,
    id: fn(&T) -> &str,
) -> Paged<T> {
    let mut rows = Vec::new();
    let mut first_ids = HashSet::new();
    let mut expected = 0;
    loop {
        let at = start + rows.len();
        let wanted = limit.map_or(ALL_ROWS_PAGE, |limit| limit - rows.len());
        if wanted == 0 {
            return Ok((rows, at));
        }
        let (mut page, total) = load(at, wanted).await?;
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
        let last = total > 0 && at + page.len() >= total;
        let full = limit.is_some() && (total > 0 || page.len() >= wanted);
        let done = last || full;
        if !rows.is_empty() || !done {
            let new = first_ids.insert(id(first).to_owned());
            ensure!(new, "The server repeated a page.");
        }
        if limit.is_some() {
            page.truncate(wanted);
        }
        let end = at + page.len();
        if rows.is_empty() {
            rows = page;
        } else {
            rows.extend(page);
        }
        if done {
            return Ok((rows, if total > 0 { total } else { end + 1 }));
        }
    }
}

impl Session {
    async fn trio(&self, method: &str, query: Value, kind: &str) -> Result<Trio> {
        let (mut meta, songs) = self.list(method, query, [kind, "song"]).await?;
        let artists = parse(take(&mut meta, "artist"))?;
        Ok((artists, parse(take(&mut meta, "album"))?, songs))
    }

    pub(crate) async fn album_page(
        &self,
        sort: &str,
        filter: &[(&str, &str)],
        start: usize,
        count: usize,
        fill: bool,
    ) -> Paged<Album> {
        let filtered = |mut query: Value| {
            filter.iter().for_each(|&(k, v)| query[k] = v.into());
            query
        };
        if self.server.native {
            let query = filtered(native_query("album", sort, start, count));
            return self.nd("album", query).await;
        }
        let by_genre = filter.iter().any(|(key, _)| *key == "genre");
        let [list_type, ..] = sort_fields(if by_genre { "genre" } else { sort });
        let by_year = list_type == "byYear";
        let load = |start: usize, count: usize| async move {
            let query = filtered(json!({"type": list_type, "size": count, "offset": start,
                "fromYear": by_year.then_some(0), "toYear": by_year.then_some(9999)}));
            let path = ["albumList2", "album"];
            let (_, albums) = self.list("getAlbumList2", query, path).await?;
            Ok((albums, 0))
        };
        if !fill || list_type == "random" {
            let (albums, _) = load(start, count).await?;
            let total = start + albums.len() + usize::from(albums.len() == count);
            return Ok((albums, total));
        }
        collect(start, Some(count), load, |a| &a.id).await
    }

    pub async fn albums(
        &self,
        sort: &str,
        filter: &[(&str, &str)],
        start: usize,
        count: usize,
    ) -> Paged<Album> {
        self.album_page(sort, filter, start, count, true).await
    }

    pub async fn album(&self, id: &str) -> Result<(Album, Vec<Song>)> {
        let found = self.detail("getAlbum", id, ["album", "song"]).await?;
        let (album, mut songs): (_, Vec<Song>) = found;
        songs.sort_by_key(|s| (s.disc, s.track));
        Ok((album, songs))
    }

    pub async fn artists(&self, start: usize, count: usize) -> Paged<Artist> {
        if self.server.native {
            let mut query = native_query("artist", "name", start, count);
            query["role"] = "albumartist".into();
            return self.nd("artist", query).await;
        }
        let path = "/artists/index";
        let all = self.grouped_artists("getArtists", path).await?;
        let total = all.len();
        Ok((all.into_iter().skip(start).take(count).collect(), total))
    }

    pub async fn artist(&self, id: &str) -> Result<(Artist, Vec<Album>)> {
        let found = self.detail("getArtist", id, ["artist", "album"]).await?;
        let (mut artist, albums): (Artist, Vec<Album>) = found;
        artist.song_count = albums.iter().map(|a| a.song_count).sum();
        Ok((artist, albums))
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

    pub async fn top_songs(&self, id: &str) -> Result<Vec<Song>> {
        self.artist_top(id, None).await
    }

    pub(crate) async fn artist_top(&self, id: &str, name: Option<&str>) -> Result<Vec<Song>> {
        if self.server.native {
            let mut query = native_query("song", "frequent", 0, 10);
            query["artists_id"] = id.into();
            return Ok(self.nd("song", query).await?.0);
        }
        let query = if self.server.supports("topSongsByArtistId") {
            json!({"id": id, "count": 20})
        } else if let Some(name) = name.filter(|n| !n.is_empty()) {
            json!({"artist": name, "count": 20})
        } else {
            json!({"artist": self.artist(id).await?.0.name, "count": 20})
        };
        self.get("getTopSongs", query, "/topSongs/song").await
    }

    pub async fn artist_info(&self, id: &str) -> Result<Info> {
        let query = json!({"id": id, "count": 20});
        let mut info: Info = self.get("getArtistInfo2", query, "/artistInfo2").await?;
        info.similar.retain(|a| a.album_count > 0);
        Ok(info)
    }

    pub async fn playlists(&self) -> Result<Vec<Playlist>> {
        if self.server.native {
            let query = json!({"_sort": "name", "_order": "ASC"});
            return Ok(self.nd("playlist", query).await?.0);
        }
        self.get("getPlaylists", (), "/playlists/playlist").await
    }

    pub async fn playlist(&self, id: &str) -> Result<(Playlist, Vec<Song>)> {
        let load = self.detail("getPlaylist", id, ["playlist", "entry"]);
        POOL.scope(Default::default(), load).await
    }

    pub async fn songs(&self, sort: &str, start: usize, count: usize) -> Paged<Song> {
        self.collect_songs(sort, start, Some(count)).await
    }

    pub async fn all_songs(&self, sort: &str) -> Result<Vec<Song>> {
        let load = self.collect_songs(sort, 0, None);
        let (mut songs, _) = POOL.scope(Default::default(), load).await?;
        songs.shrink_to_fit();
        Ok(songs)
    }

    async fn collect_songs(&self, sort: &str, start: usize, limit: Option<usize>) -> Paged<Song> {
        if sort == "starred" && !self.server.native {
            let (_, _, all) = self.starred().await?;
            let (total, count) = (all.len(), limit.unwrap_or(usize::MAX));
            return Ok((all.into_iter().skip(start).take(count).collect(), total));
        }
        let load = |start: usize, count: usize| async move {
            if !self.server.native {
                let query = all_songs_query(start, count);
                let path = ["searchResult3", "song"];
                return Ok((self.list("search3", query, path).await?.1, 0));
            }
            let query = native_query("song", sort, start, count);
            let (mut page, mut total) = self.nd::<Song>("song", query).await?;
            if matches!(sort, "recent" | "frequent")
                && let Some(played) = page.iter().position(|s| s.play_count == 0)
            {
                page.truncate(played);
                total = start + played;
            }
            Ok((page, total))
        };
        collect(start, limit, load, |s| &s.id).await
    }

    pub async fn top(&self) -> Result<(Vec<Artist>, Vec<Song>)> {
        if !self.server.native {
            return Ok(Default::default());
        }
        let artists = self.nd::<Artist>("artist", native_query("artist", "frequent", 0, 10));
        let songs = self.songs("frequent", 0, 4);
        let ((mut artists, _), (songs, _)) = tokio::try_join!(artists, songs)?;
        artists.retain(|a| a.play_count > 0);
        Ok((artists, songs))
    }

    pub async fn search(&self, text: &str, count: usize) -> Result<Trio> {
        let query = json!({"query": text, "artistCount": count, "albumCount": count,
            "songCount": count});
        self.trio("search3", query, "searchResult3").await
    }

    pub async fn starred(&self) -> Result<Trio> {
        let load = self.trio("getStarred2", Value::Null, "starred2");
        POOL.scope(Default::default(), load).await
    }

    pub async fn stars(&self) -> Result<Vec<(usize, Box<str>)>> {
        let newest = async |kind| {
            let query = native_query(kind, "starred", 0, 1);
            let (rows, total) = self.nd::<Value>(kind, query).await?;
            let at = rows.first().and_then(|row| row["starredAt"].as_str());
            Ok::<_, anyhow::Error>((total, at.unwrap_or_default().into()))
        };
        let (songs, albums, artists) =
            tokio::try_join!(newest("song"), newest("album"), newest("artist"))?;
        let day = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() / 86400;
        Ok(vec![songs, albums, artists, (day as usize, "".into())])
    }

    pub async fn genres(&self) -> Result<Vec<Genre>> {
        self.get("getGenres", (), "/genres/genre").await
    }

    pub async fn extensions(&self) -> Result<Vec<String>> {
        let path = "/openSubsonicExtensions";
        let all: Vec<Value> = self.get("getOpenSubsonicExtensions", (), path).await?;
        let names = all.iter().filter_map(|e| e["name"].as_str());
        Ok(names.map(str::to_string).collect())
    }

    pub async fn lyrics(&self, id: &str) -> Result<Vec<Lyrics>> {
        if !self.server.supports("songLyrics") {
            return Ok(Vec::new());
        }
        let path = "/lyricsList/structuredLyrics";
        self.get("getLyricsBySongId", json!({"id": id}), path).await
    }

    pub async fn radios(&self) -> Result<Vec<Song>> {
        let path = "/internetRadioStations/internetRadioStation";
        self.get("getInternetRadioStations", (), path).await
    }

    pub async fn song(&self, id: &str) -> Result<Value> {
        self.get("getSong", json!({"id": id}), "/song").await
    }

    pub async fn indexes(&self) -> Result<Vec<Artist>> {
        self.grouped_artists("getIndexes", "/indexes/index").await
    }

    pub async fn directory(&self, id: &str) -> Result<(String, Vec<Song>)> {
        let path = ["directory", "child"];
        let load = self.list("getMusicDirectory", json!({"id": id}), path);
        let (folder, songs) = load.await?;
        let name = folder["name"].as_str().unwrap_or_default();
        Ok((name.to_owned(), songs))
    }

    pub async fn similar_songs(&self, id: &str, count: usize) -> Result<Vec<Song>> {
        let query = json!({"id": id, "count": count});
        self.get("getSimilarSongs2", query, "/similarSongs2/song")
            .await
    }
}
