use anyhow::Result;
use serde_json::{Value, json};

use super::json::{parse, take};
use super::pool::POOL;
use super::{Id, Playlist, Session, Song};

impl Session {
    pub async fn scrobble(&self, id: &str, submission: bool) -> Result<()> {
        let query = json!({"id": id, "submission": submission});
        self.act("scrobble", query).await
    }

    pub async fn star(&self, [songs, albums, artists]: &[Vec<Id>; 3], on: bool) -> Result<()> {
        let method = if on { "star" } else { "unstar" };
        let mut url = self.api_url(method, &Value::Null);
        for (key, ids) in [("albumId", albums), ("artistId", artists), ("id", songs)] {
            let pairs = ids.iter().map(|id| (key, id));
            url.query_pairs_mut().extend_pairs(pairs);
        }
        self.call(method, url).await.map(drop)
    }

    pub async fn rate(&self, id: &str, rating: u8) -> Result<()> {
        let query = json!({"id": id, "rating": rating});
        self.act("setRating", query).await
    }

    pub async fn playlist_create(&self, name: &str, ids: &[Id]) -> Result<Playlist> {
        let method = "createPlaylist";
        let mut url = self.api_url(method, &json!({"name": name}));
        let songs = ids.iter().map(|id| ("songId", id));
        url.query_pairs_mut().extend_pairs(songs);
        parse(take(&mut self.call(method, url).await?, "playlist"))
    }

    pub async fn playlist_update(
        &self,
        id: &str,
        name: Option<&str>,
        comment: Option<&str>,
        public: Option<bool>,
        add: &[Id],
        remove: &[usize],
    ) -> Result<()> {
        let method = "updatePlaylist";
        let query = json!({"playlistId": id, "name": name, "comment": comment, "public": public});
        let mut url = self.api_url(method, &query);
        url.query_pairs_mut()
            .extend_pairs(add.iter().map(|id| ("songIdToAdd", id)))
            .extend_pairs(remove.iter().map(|i| ("songIndexToRemove", i.to_string())));
        self.call(method, url).await.map(drop)
    }

    pub async fn playlist_delete(&self, id: &str) -> Result<()> {
        self.act("deletePlaylist", json!({"id": id})).await
    }

    pub async fn play_queue(&self) -> Result<(Vec<Song>, usize, u64)> {
        let (method, key) = match self.server.supports("indexBasedQueue") {
            true => ("getPlayQueueByIndex", "playQueueByIndex"),
            false => ("getPlayQueue", "playQueue"),
        };
        let load = self.list(method, Value::Null, [key, "entry"]);
        let (queue, songs): (_, Vec<Song>) = POOL.scope(Default::default(), load).await?;
        let index = match queue["currentIndex"].as_u64() {
            Some(index) => Some(index as usize).filter(|&i| i < songs.len()),
            None => songs.iter().position(|s| queue["current"] == *s.id),
        };
        let position = queue["position"].as_u64().unwrap_or_default();
        Ok((songs, index.unwrap_or(0), position))
    }

    pub async fn save_queue_ids<'a>(
        &self,
        mut ids: impl Iterator<Item = &'a str> + Clone + Send,
        index: usize,
        position: u64,
    ) -> Result<()> {
        let all = ids.clone().map(|id| ("id", id));
        let (method, key, current) = match self.server.supports("indexBasedQueue") {
            true => ("savePlayQueueByIndex", "currentIndex", &*index.to_string()),
            false => {
                let current = ids.nth(index).unwrap_or_default();
                ("savePlayQueue", "current", current)
            }
        };
        let mut url = self.api_url(method, &Value::Null);
        url.query_pairs_mut()
            .extend_pairs(all)
            .append_pair(key, current)
            .append_pair("position", &position.to_string());
        self.call(method, url).await.map(drop)
    }
}
