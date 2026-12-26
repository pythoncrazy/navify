use anyhow::Result;
use serde_json::{Value, json};

use super::{Id, Playlist, Session, Song, pooled};

impl Session {
    pub async fn scrobble(&self, id: &str, submission: bool) -> Result<()> {
        let q = json!({"id": id, "submission": submission});
        self.act("scrobble", q).await
    }

    pub async fn star(&self, [artists, albums, songs]: &[Vec<Id>; 3], on: bool) -> Result<()> {
        let q = json!({"id": songs, "albumId": albums, "artistId": artists});
        self.act(if on { "star" } else { "unstar" }, q).await
    }

    pub async fn rate(&self, id: &str, rating: u8) -> Result<()> {
        let q = json!({"id": id, "rating": rating});
        self.act("setRating", q).await
    }

    pub async fn playlist_create(&self, name: &str, ids: &[Id]) -> Result<Playlist> {
        let q = json!({"name": name, "songId": ids});
        self.get("createPlaylist", q, "/playlist").await
    }

    pub async fn playlist_reorder(&self, id: &str, ids: &[Id]) -> Result<()> {
        let q = json!({"playlistId": id, "songId": ids});
        self.act("createPlaylist", q).await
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
        let query = json!({"playlistId": id, "name": name, "comment": comment, "public": public,
            "songIdToAdd": add, "songIndexToRemove": remove});
        self.act("updatePlaylist", query).await
    }

    pub async fn playlist_delete(&self, id: &str) -> Result<()> {
        self.act("deletePlaylist", json!({"id": id})).await
    }

    pub async fn play_queue(&self) -> Result<(Vec<Song>, usize, u64)> {
        let (m, p) = match self.server.supports("indexBasedQueue") {
            true => ("getPlayQueueByIndex", "playQueueByIndex/entry"),
            false => ("getPlayQueue", "playQueue/entry"),
        };
        let (q, songs): (_, Vec<Song>) = pooled(self.list(m, (), p)).await?;
        let index = match q["currentIndex"].as_u64() {
            Some(i) => (i < songs.len() as u64).then_some(i as usize),
            None => {
                let id = &q["current"];
                let cur = id.as_str().map_or_else(|| id.to_string(), Into::into);
                songs.iter().position(|s| *s.id == *cur)
            }
        };
        let pos = index.map_or(0, |_| q["position"].as_u64().unwrap_or_default());
        Ok((songs, index.unwrap_or(0), pos))
    }

    pub async fn save_queue_ids<'a>(
        &self,
        ids: impl Iterator<Item = &'a str> + Clone + Send,
        index: usize,
        position: u64,
    ) -> Result<()> {
        let current_id = ids.clone().nth(index);
        let (method, key, current) = match self.server.supports("indexBasedQueue") {
            true => ("savePlayQueueByIndex", "currentIndex", &*index.to_string()),
            false => ("savePlayQueue", "current", current_id.unwrap_or_default()),
        };
        let mut url = self.api_url(method, &Value::Null)?;
        url.query_pairs_mut()
            .extend_pairs(ids.map(|id| ("id", id)))
            .extend_pairs(current_id.map(|_| (key, current)))
            .append_pair("position", &position.to_string());
        let refused = |e: &anyhow::Error| {
            let e = e.downcast_ref::<std::io::Error>();
            e.is_some_and(|e| e.kind() == std::io::ErrorKind::InvalidInput)
        };
        match self.call(method, url).await {
            Err(e) if current_id.is_none() && refused(&e) => Ok(()),
            saved => saved.map(drop),
        }
    }
}
