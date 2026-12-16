use super::*;

pub(super) fn shot_key(shot: Option<&str>) -> Option<String> {
    let key = shot?.split('|').next()?;
    (!matches!(key, "" | "login" | "*")).then(|| key.to_string())
}

impl App {
    pub(super) fn apply_shot_setup(&mut self) -> Task<Message> {
        let mut lists = self.cache.values().filter_map(|(_, page)| song_list(page));
        let songs: Vec<Song> = match self.songs_of(&self.route) {
            Some((songs, _)) => songs.iter().take(20).cloned().collect(),
            None => lists
                .find(|(songs, _)| !songs.is_empty())
                .map(|(songs, _)| songs.iter().take(20).cloned().collect())
                .unwrap_or_default(),
        };
        let shot = self.shot.take().unwrap_or_default();
        let setups = shot.split_once('|').map_or("", |x| x.1);
        let mut task = Task::none();
        for setup in setups.split(',') {
            match setup {
                "queue" | "panel1" => {
                    (self.queue, self.index) = (songs.clone().into(), 0);
                    let first = songs.first();
                    self.source = match first.filter(|_| self.route.starts_with("album:")) {
                        Some(song) => song.album.to_string(),
                        None => "Liked Songs".into(),
                    };
                    self.panel = match setup {
                        "queue" => panel::QUEUE,
                        _ => panel::PLAYING,
                    };
                    let lyrics = first.map(|s| format!("lyrics:{}", s.id));
                    task = Task::batch(lyrics.map(|key| self.request(&key, 0)));
                    let recent = self.data::<Home>("home").and_then(|home| home[0].first());
                    if let Some(album) = recent.filter(|_| songs.is_empty()) {
                        task = self.update(Message::PlayCtx(format!("album:{}", album.id), 0));
                    }
                }
                "menu" if !songs.is_empty() => {
                    CURSOR.store(bits(480.0, 300.0), Relaxed);
                    let kind = MenuKind::Song(songs[..1].to_vec(), None);
                    task = self.update(Message::Menu(Box::new(kind)));
                }
                "collapsed" => self.cfg.settings.lib_collapsed = true,
                "toast" => self.toast = Some((u64::MAX, "Added to queue".into())),
                "modal1" | "modal2" => {
                    let lib = self.data::<Lib>("lib").expect("the library is loaded");
                    let id = lib.playlists[0].id.clone();
                    let kind = match setup {
                        "modal1" => modal::EDIT,
                        _ => modal::DELETE,
                    };
                    task = self.update(Message::Modal(id, kind));
                }
                "lyrics" if !songs.is_empty() => {
                    (self.queue, self.index) = (songs[..1].to_vec().into(), 0);
                    task = self.nav("lyrics".into());
                }
                _ => {}
            }
        }
        task
    }
}
