use navify_audio::{Event, Track};

use super::*;

const NOTHING_TO_PLAY: &str = "Nothing to play.";

#[derive(Default)]
pub(super) struct Listening {
    pub(super) heard: f32,
    since: Option<Instant>,
    sent: bool,
    seq: u64,
    timer: Timer,
}

impl App {
    pub fn gain(&self, song: &Song) -> f32 {
        let (st, rg) = (&self.cfg.settings, &song.rg);
        let (gain, peak) = match st.replaygain.as_str() {
            "track" => (
                rg.track_gain.or(rg.album_gain),
                rg.track_peak.or(rg.album_peak),
            ),
            "album" => (
                rg.album_gain.or(rg.track_gain),
                rg.album_peak.or(rg.track_peak),
            ),
            _ => return 1.0,
        };
        let gain = 10f32.powf((gain.unwrap_or(st.fallback_db) + st.preamp_db) / 20.0);
        match st.rg_clip {
            true => gain.min(1.0 / peak.unwrap_or(1.0).max(1e-3)),
            false => gain.min(f32::MAX),
        }
    }

    pub(super) fn track(&self, song: &Song) -> Track {
        let st = &self.cfg.settings;
        let s = self.session.as_ref().expect("playback needs a session");
        let format = Some(st.transcode_format.as_str()).filter(|f| !f.is_empty());
        let (url, transcoded) = s.stream_url(song, format, st.transcode_max_bitrate);
        Track {
            id: song.id.to_string(),
            url,
            gain: self.gain(song),
            transcoded,
            duration: song.duration,
            rate: [song.sampling_rate, 48_000][usize::from(format == Some("opus"))],
            kbps: [song.bit_rate, 0][usize::from(transcoded)],
        }
    }

    pub fn pos(&self) -> f32 {
        let player = self.player.as_ref().filter(|_| self.loaded);
        player.map_or(self.position, |p| p.position())
    }

    pub fn clock(&self, preview: Option<f32>) -> Box<dyn Fn() -> f32 + Send> {
        match &self.player {
            Some(player) if self.loaded && preview.is_none() => Box::new(player.clock()),
            _ => {
                let fixed = preview.unwrap_or(self.position);
                Box::new(move || fixed)
            }
        }
    }

    fn shared_queue(&self, key: &str) -> Option<Queue> {
        let page = || Some(self.cache.get(key)?.1.clone());
        let mut queue = Queue::default();
        queue.base = match key.split(':').next()? {
            "liked" => Tracks::Songs(self.data::<Lib>("lib")?.songs.clone()),
            "album" => Tracks::Album(page()?.downcast().ok()?),
            "playlist" => {
                queue.order = self.playlist_rows(key).cloned();
                Tracks::Playlist(page()?.downcast().ok()?)
            }
            "songs" => match page()?.downcast::<Vec<u32>>() {
                Ok(order) => {
                    queue.order = Some(order);
                    Tracks::Catalog(self.catalog.as_ref()?.data.clone())
                }
                Err(page) => Tracks::Page(page.downcast().ok()?),
            },
            _ => return None,
        };
        Some(queue)
    }

    pub(super) fn start(
        &mut self,
        mut queue: Queue,
        source: String,
        row: Option<usize>,
        shuffled: bool,
    ) -> Task<Message> {
        let done = Task::batch(self.loaded.then(|| self.listen(false)));
        let filtered = !queue.is_empty();
        let mut first = row.unwrap_or(if shuffled { usize::MAX } else { 0 });
        let has_dirs = match &queue.base {
            Tracks::Catalog(_) => self.catalog.as_ref().is_some_and(|c| c.has_dirs),
            base => base.as_ref().iter().any(|s| s.is_dir),
        };
        if has_dirs || !self.cfg.settings.queue_skip.is_empty() {
            let (mut keep, base) = (self.kept(), queue.base.clone());
            let (mut rows, mut removed) = (0.., 0);
            queue.order().retain(|&row| {
                let song = &base.as_ref()[row as usize];
                let before = rows.next().is_some_and(|row| row < first);
                let kept = !song.is_dir && keep(song);
                removed += usize::from(before && !kept);
                kept
            });
            first -= removed;
        }
        (self.queue, self.source, self.listening.sent) = (queue, source, true);
        self.replace_play();
        self.shuffle = shuffled.then(|| shuffle(0..self.queue.len(), first));
        if self.queue.is_empty() {
            (self.queue, self.queue_y, self.qmove) = Default::default();
            (self.index, self.ctx, self.source) = Default::default();
            let note = filtered.then(|| self.toast("The queue filter removed all the songs."));
            return Task::batch([done, self.halt()].into_iter().chain(note));
        }
        Task::batch([done, self.play_index(if shuffled { 0 } else { first }, 0.0)])
    }

    pub(super) fn play_index(&mut self, i: usize, position: f32) -> Task<Message> {
        if self.queue.is_empty() {
            return Task::none();
        }
        let done = Task::batch(self.loaded.then(|| self.listen(false)));
        (self.index, self.playing) = (i.min(self.queue.len() - 1), true);
        let song = &self.queue[self.real_at(self.index)];
        let position = if song.url.is_empty() { position } else { 0.0 };
        if let Some(player) = &self.player {
            player.play(self.track(song), position);
        }
        let started = self.track_started();
        self.position = position;
        Task::batch([done, started, self.listen(true)])
    }

    fn track_started(&mut self) -> Task<Message> {
        (self.qmove, self.seek_preview) = (None, None);
        (self.listening.sent, self.listening.heard) = (false, 0.0);
        (self.position, self.loaded) = (0.0, true);
        (self.lyric, self.os.moved) = (true, true);
        self.queue_next_refresh();
        let Some(song) = self.current_song().cloned() else {
            return Task::none();
        };
        self.recent.retain(|s| s.id != song.id);
        self.recent.insert(0, song.clone());
        self.recent.truncate(50);
        let scrobble = self.cfg.settings.scrobble && song.url.is_empty();
        let sent = scrobble.then(|| {
            let id = song.id.clone();
            let send = |s: Session| async move { s.scrobble(&id, false).await };
            let fail = "Could not send the playing track to the server.";
            self.call(send, fail, |_, ()| Task::none())
        });
        let about = self.about();
        let notify = self.cfg.settings.notify;
        let note = notify.then(|| self.notify(song));
        let save = self.save_later();
        Task::batch([Some(about), sent, note, Some(save)].into_iter().flatten())
    }

    pub(super) fn about(&mut self) -> Task<Message> {
        let panel = self.panel == panel::PLAYING && !self.full;
        let artist = self.lead_artist().filter(|_| panel);
        let lyrics = panel || self.route == "lyrics";
        let song = self.current_song();
        let song = song.filter(|s| lyrics && s.url.is_empty());
        let keys = [
            artist.map(|id| format!("info:{id}")),
            song.map(|s| format!("lyrics:{}", s.id)),
        ];
        Task::batch(keys.iter().flatten().map(|key| self.request(key, 0)))
    }

    pub(super) fn listen(&mut self, on: bool) -> Task<Message> {
        let listening = &mut self.listening;
        listening.timer = None;
        let since = std::mem::replace(&mut listening.since, on.then(Instant::now));
        listening.heard += since.map_or(0.0, |t| t.elapsed().as_secs_f32());
        listening.seq += 1;
        let (seq, heard, sent) = (listening.seq, listening.heard, listening.sent);
        let st = &self.cfg.settings;
        let counts = |s: &&Song| st.scrobble && !sent && s.duration > 0.0 && s.url.is_empty();
        let Some(song) = self.current_song().filter(counts) else {
            return Task::none();
        };
        let target = match st.scrobble_by_time {
            true => st.scrobble_secs,
            false => (song.duration * st.scrobble_pct / 100.0).min(240.0),
        };
        let left = target.min(song.duration) - heard;
        if left > 0.0 {
            let check = task(move |a| {
                let same = seq == a.listening.seq;
                Task::batch(same.then(|| a.listen(a.listening.since.is_some())))
            });
            let timer = &mut self.listening.timer;
            return Task::batch(on.then(|| stoppable(later(left, check), timer)));
        }
        let (id, count) = (song.id.clone(), song.play_count);
        self.listening.sent = true;
        let plays = self.plays.entry(id.clone()).or_default();
        *plays = count.max(*plays) + 1;
        let played = id.clone();
        let send = |s: Session| async move { s.scrobble(&played, true).await };
        self.ask(send, move |a, result| {
            let Err(e) = result else {
                return Task::none();
            };
            a.plays.entry(id).and_modify(|n| *n -= 1);
            a.toast(&format!(
                "Could not send the played track to the server. {e}"
            ))
        })
    }

    pub(super) fn toggle(&mut self) -> Task<Message> {
        if !self.loaded {
            return self.play_index(self.index, self.position);
        }
        self.playing = !self.playing;
        if let Some(player) = &self.player {
            player.set_paused(!self.playing);
        }
        let listen = self.listen(self.playing);
        if self.playing {
            return listen;
        }
        self.position = self.pos();
        Task::batch([listen, self.save_queue()])
    }

    pub(super) fn seek(&mut self, position: f32) -> Task<Message> {
        let song = self.current_song().filter(|s| s.url.is_empty());
        let Some(duration) = song.map(|s| s.duration) else {
            return Task::none();
        };
        let position = position.clamp(0.0, duration.max(0.0));
        let restarts = position < 5.0 && self.pos() > 10.0;
        (self.position, self.lyric, self.os.moved) = (position, true, true);
        if let Some(player) = &self.player {
            player.seek(position);
        }
        let save = self.save_later();
        if !restarts {
            return save;
        }
        let done = self.listen(false);
        (self.listening.sent, self.listening.heard) = (false, 0.0);
        Task::batch([done, self.listen(self.playing), save])
    }

    pub(super) fn halt(&mut self) -> Task<Message> {
        let done = self.listen(false);
        (self.playing, self.loaded, self.seek_preview) = (false, false, None);
        if let Some(player) = &self.player {
            player.stop();
        }
        done
    }

    pub(super) fn stop_at(&mut self, index: usize) -> Task<Message> {
        let done = self.halt();
        (self.index, self.position, self.os.moved) = (index, 0.0, true);
        Task::batch([done, self.save_later()])
    }

    pub(crate) fn sleep(&mut self, secs: Option<u16>) -> Task<Message> {
        let wait = secs.filter(|&s| s > 0).map(f32::from);
        let at = wait.map(|s| Instant::now() + Duration::from_secs_f32(s));
        (self.menu, self.sleep) = (None, secs.map(|_| at));
        self.queue_next_refresh();
        let note = self.toast(match secs {
            Some(_) => "The sleep timer is on.",
            None => "The sleep timer is off.",
        });
        let stop = task(move |a| {
            if a.sleep != Some(at) {
                return Task::none();
            }
            a.sleep = None;
            Task::batch(a.playing.then(|| a.update(Message::Toggle)))
        });
        Task::batch([note].into_iter().chain(wait.map(|s| later(s, stop))))
    }

    pub(crate) fn ready(&self, device: bool) {
        let Some((player, song)) = self.player.as_ref().zip(self.current_song()) else {
            return;
        };
        let mut track = self.track(song);
        track.rate = match (device, track.rate) {
            (false, _) => 0,
            (true, 0) => 48_000,
            (true, rate) => rate,
        };
        if self.loaded || !song.url.is_empty() {
            track.url.clear();
        }
        player.warm(track, self.position);
    }

    pub(super) fn audio_event(&mut self, plays: u64, event: Event) -> Task<Message> {
        if self.player.as_ref().is_some_and(|p| p.plays() != plays) {
            return Task::none();
        }
        match event {
            Event::Started(id) => {
                let done = self.listen(false);
                let same = |i: &usize| {
                    let song = self.queue.get(self.real_at(*i));
                    song.is_some_and(|s| *s.id == *id)
                };
                let mut others = (self.index + 1..self.queue.len()).chain(0..self.index);
                let next = self.next_index(false).filter(same);
                let Some(index) = next.or_else(|| others.find(same)) else {
                    return Task::batch([done, self.update(Message::Next(false))]);
                };
                self.index = index;
                Task::batch([done, self.track_started(), self.listen(self.playing)])
            }
            Event::Ended if self.sleep == Some(None) => {
                let next = self.next_index(false).unwrap_or(0);
                self.sleep = None;
                self.stop_at(next)
            }
            Event::Ended => self.update(Message::Next(false)),
            Event::Error(e) => {
                let done = self.listen(false);
                self.position = self.pos();
                (self.playing, self.loaded) = (false, false);
                Task::batch([done, self.toast(&format!("Playback failed. {e}"))])
            }
        }
    }

    pub(super) fn load_songs(
        &mut self,
        route: String,
        replace: bool,
        empty: &'static str,
        fail: &'static str,
        then: impl FnOnce(&mut App, Vec<Song>, String) -> Task<Message> + Send + 'static,
    ) -> Task<Message> {
        let artist = route.strip_prefix("artist:");
        let artist = artist
            .and_then(|id| self.find_artist(id))
            .map(|a| a.name.clone())
            .filter(|name| !name.is_empty());
        let load = |s: Session| async move {
            let (kind, id) = route.split_once(':').unwrap_or((&route, ""));
            let sort = if id.is_empty() { "name" } else { id };
            let by_id = s.server.native || s.server.ext.iter().any(|e| e == "topSongsByArtistId");
            anyhow::Ok(match kind {
                "album" => s.album(id).await.map(|(a, v)| (v, a.name.to_string()))?,
                "playlist" => s.playlist(id).await.map(|(p, v)| (v, p.name))?,
                "artist" if artist.is_none() && by_id => {
                    let (page, top) = tokio::try_join!(s.artist(id), s.top_songs(id))?;
                    (top, page.0.name.to_string())
                }
                "artist" => {
                    let name = match artist {
                        Some(name) => name,
                        None => s.artist(id).await?.0.name,
                    };
                    (s.artist_top(id, Some(&name)).await?, name.to_string())
                }
                "liked" => (s.all_songs("starred").await?, "Liked Songs".into()),
                "songs" => (s.all_songs(sort).await?, "Songs".into()),
                _ => (Vec::new(), String::new()),
            })
        };
        let seq = replace.then(|| self.replace_play());
        let done = move |a: &mut App, (songs, name): (Vec<Song>, String)| {
            if let Some(seq) = seq {
                if a.play_seq != seq {
                    return Task::none();
                }
                a.play_stop = None;
            }
            match songs.is_empty() {
                true => a.toast(empty),
                false => then(a, songs, name),
            }
        };
        let load = self.call(load, fail, done);
        match replace {
            true => stoppable(load, &mut self.play_stop),
            false => load,
        }
    }

    pub(super) fn replace_play(&mut self) -> u64 {
        self.play_stop = None;
        self.play_seq += 1;
        self.play_seq
    }

    pub(super) fn play_from(&mut self, key: String, mode: u8, row: Option<usize>) -> Task<Message> {
        let mode = match mode {
            0 => self.cfg.settings.play_mode,
            mode => mode,
        };
        let (shuffled, add, next) = (mode == 1 || self.shuffle.is_some(), mode >= 2, mode == 3);
        if row.is_none() {
            self.menu = None;
        }
        let play = move |a: &mut App, songs: Vec<Song>, source, ctx| {
            if songs.is_empty() {
                return a.toast(NOTHING_TO_PLAY);
            }
            if add {
                return a.update(Message::Queue(songs, next));
            }
            a.ctx = ctx;
            a.start(songs.into(), source, None, mode == 1 || a.shuffle.is_some())
        };
        if let Some((list, source)) = self.songs_of(&key) {
            let source = source.to_owned();
            if let Some(row) = row {
                let Some(song) = list.get(row).filter(|s| !s.is_dir) else {
                    return Task::none();
                };
                if add {
                    return self.update(Message::Queue(vec![song.clone()], next));
                }
            }
            let partial = self.partial(&key);
            let songs = || list.iter().cloned().collect::<Vec<_>>();
            if !add
                && !list.is_empty()
                && !(partial && shuffled && row.is_none())
                && let Some(queue) = self
                    .shared_queue(&key)
                    .or_else(|| row.map(|_| songs().into()))
            {
                if partial {
                    return self.play_part(key, queue, source, row, shuffled);
                }
                self.ctx = key;
                return self.start(queue, source, row, shuffled);
            }
            if !partial && !list.0.is_empty() {
                let songs = list.iter().filter(|s| !s.is_dir).cloned().collect();
                return play(self, songs, source, key);
            }
        } else if row.is_some() {
            return self.update(Message::PlayCtx(key, 0));
        }
        let ctx = key.clone();
        let then = move |a: &mut App, songs, source| play(a, songs, source, ctx);
        self.load_songs(key, !add, NOTHING_TO_PLAY, "Could not play.", then)
    }

    fn play_part(
        &mut self,
        key: String,
        part: Queue,
        source: String,
        row: Option<usize>,
        shuffled: bool,
    ) -> Task<Message> {
        if !self.cfg.settings.queue_skip.is_empty() && !part.iter().any(self.kept()) {
            let ctx = key.clone();
            let start = move |a: &mut App, songs: Vec<Song>, source| {
                a.ctx = ctx;
                a.start(songs.into(), source, row, shuffled)
            };
            return self.load_songs(key, true, NOTHING_TO_PLAY, "Could not play.", start);
        }
        self.ctx.clone_from(&key);
        let now = self.start(part, source, row, shuffled);
        let fail = "Could not load all the songs of the list.";
        let rest = self.load_songs(key, true, NOTHING_TO_PLAY, fail, |a, songs, _| {
            a.complete_queue(songs)
        });
        Task::batch([now, rest])
    }

    fn complete_queue(&mut self, mut songs: Vec<Song>) -> Task<Message> {
        if self.queue.is_empty() {
            return Task::none();
        }
        if !self.cfg.settings.queue_skip.is_empty() {
            songs.retain(self.kept());
        }
        let find = |row: usize| {
            let same = |s: &Song| s.id == self.queue[row].id;
            let row = songs.get(row).filter(|s| same(s)).map(|_| row);
            row.or_else(|| songs.iter().position(same))
        };
        let Some(current) = find(self.real_at(self.index)) else {
            return Task::none();
        };
        self.index = match &self.shuffle {
            None => current,
            Some(order) => {
                let mut seen = HashSet::from([row32(current)]);
                let played = order[..self.index].iter();
                let played = played.filter_map(|&row| find(row as usize).map(row32));
                let mut played: Vec<u32> = played.filter(|&row| seen.insert(row)).collect();
                let index = played.len();
                let rest = shuffle(0..songs.len(), current).into_iter();
                played.push(row32(current));
                played.extend(rest.filter(|row| !seen.contains(row)));
                self.shuffle = Some(played);
                index
            }
        };
        (self.queue, self.qmove) = (songs.into(), None);
        self.queue_next_refresh();
        self.save_later()
    }

    pub(super) fn start_radio(&mut self, id: Id) -> Task<Message> {
        self.menu = None;
        let seq = self.replace_play();
        let load = |s: Session| async move { s.similar_songs(&id, 30).await };
        let play = move |a: &mut App, songs: Vec<Song>| match songs.is_empty() {
            _ if a.play_seq != seq => Task::none(),
            true => a.toast("No similar songs were found."),
            false => a.update(Message::Play(songs, 0, "Radio".into())),
        };
        self.call(load, "Could not start the radio.", play)
    }

    pub(super) fn warm_track(&mut self) -> Option<Task<Message>> {
        self.player.as_ref()?;
        let row = self.hover.as_deref().and_then(|hover| {
            let (key, row) = hover.rsplit_once('#')?;
            Some((key, row.parse::<usize>().ok()?))
        });
        let target = if row.is_some() {
            &self.hover
        } else {
            &self.warm.aim
        };
        if target.is_none() || self.warm.opened == *target {
            return None;
        }
        let song = match (row, &self.warm.aim) {
            (Some((key, row)), _) => self.songs_of(key)?.0.get(row)?,
            (None, Some(aim)) if self.shuffle.is_none() => {
                let artist = aim.starts_with("discography:").then(|| self.key_of(aim));
                let key = artist.as_ref().unwrap_or(aim);
                self.songs_of(key)?.0.get(0)?
            }
            _ => return None,
        };
        if !song.url.is_empty() {
            return None;
        }
        let (track, target) = (self.track(song), target.clone());
        if row.is_some() {
            self.warm.aim = None;
        }
        self.warm.opened.clone_from(&target);
        let open = move |a: &mut App| {
            if a.warm.opened == target {
                a.warm.timer = None;
                if let Some(player) = &a.player {
                    player.warm(track.clone(), 0.0);
                }
            }
        };
        let cursor = CURSOR.load(Relaxed);
        if std::mem::replace(&mut self.warm.cursor, cursor) != cursor {
            open(self);
            return None;
        }
        Some(stoppable(later(0.3, act(open)), &mut self.warm.timer))
    }
}
