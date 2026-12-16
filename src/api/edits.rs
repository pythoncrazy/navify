use anyhow::Result;
use serde_json::{Value, json};

use super::json::{parse, take};
use super::pool::POOL;
use super::{Id, Playlist, Session, Song};

impl Session {
    pub async fn scrobble(&self, id: &str, on: bool) -> Result<()> {
        let q = json!({"id": id, "submission": on});
        self.act("scrobble", q).await
    }

    pub async fn star(&self, [songs, albums, artists]: &[Vec<Id>; 3], on: bool) -> Result<()> {
        let method = if on { "star" } else { "unstar" };
        let mut url = self.api_url(method, &Value::Null);
        for (key, ids) in [("albumId", albums), ("artistId", artists), ("id", songs)] {
            url.query_pairs_mut()
                .extend_pairs(ids.iter().map(|id| (key, id)));
        }
        self.send(method, url).await.map(drop)
    }

    pub async fn rate(&self, id: &str, n: u8) -> Result<()> {
        self.act("setRating", json!({"id": id, "rating": n})).await
    }

    pub async fn playlist_create(&self, name: &str, ids: &[Id]) -> Result<Playlist> {
        let method = "createPlaylist";
        let mut url = self.api_url(method, &json!({"name": name}));
        url.query_pairs_mut()
            .extend_pairs(ids.iter().map(|id| ("songId", id)));
        parse(take(&mut self.send(method, url).await?, "playlist"))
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
        let q = json!({"playlistId": id, "name": name, "comment": comment, "public": public});
        let mut url = self.api_url(method, &q);
        url.query_pairs_mut()
            .extend_pairs(add.iter().map(|id| ("songIdToAdd", id)))
            .extend_pairs(remove.iter().map(|i| ("songIndexToRemove", i.to_string())));
        self.send(method, url).await.map(drop)
    }

    pub async fn playlist_delete(&self, id: &str) -> Result<()> {
        self.act("deletePlaylist", json!({"id": id})).await
    }

    fn queue_by_index(&self) -> bool {
        self.server.ext.iter().any(|e| e == "indexBasedQueue")
    }

    pub async fn play_queue(&self) -> Result<(Vec<Song>, usize, u64)> {
        let (method, key) = match self.queue_by_index() {
            true => ("getPlayQueueByIndex", "playQueueByIndex"),
            false => ("getPlayQueue", "playQueue"),
        };
        let get = self.list(method, Value::Null, [key, "entry"]);
        let (v, entry): (_, Vec<Song>) = POOL.scope(Default::default(), get).await?;
        let at = v["currentIndex"].as_u64();
        let mut rows = entry.iter().enumerate();
        let index = rows.position(|(n, s)| at.map_or(v["current"] == *s.id, |at| at == n as u64));
        let pos = v["position"].as_u64().unwrap_or_default();
        Ok((entry, index.unwrap_or(0), pos))
    }

    pub async fn save_queue_ids<'a>(
        &self,
        ids: impl Iterator<Item = &'a str> + Clone + Send,
        index: usize,
        pos: u64,
    ) -> Result<()> {
        let (method, key, current) = match self.queue_by_index() {
            true => ("savePlayQueueByIndex", "currentIndex", index.to_string()),
            false => {
                let id = ids.clone().nth(index).unwrap_or_default();
                ("savePlayQueue", "current", id.to_string())
            }
        };
        let mut url = self.api_url(method, &Value::Null);
        url.query_pairs_mut()
            .extend_pairs(ids.map(|id| ("id", id)))
            .append_pair(key, &current)
            .append_pair("position", &pos.to_string());
        self.send(method, url).await.map(drop)
    }
}
