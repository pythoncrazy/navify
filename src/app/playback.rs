use crate::api::Lyrics;
use navify_audio::{Event, Player, Track};

use super::*;

const RADIO_SONGS: usize = 30;
const RECENT: usize = 50;
const SCROBBLE_MAX: f32 = 240.0;
const WARM_WAIT: f32 = 0.3;

#[derive(Default)]
pub(super) struct Listening {
    song: Id,
    pub(super) heard: f32,
    since: Option<Instant>,
    pub(super) sent: bool,
    timer: Timer,
}

fn hit_time(lyrics: &Lyrics, hit: &LyricHit) -> Option<f32> {
    let words = hit.words.iter().map(|(word, _)| word.as_str());
    let text = words.collect::<Vec<_>>().join(" ");
    let want = crate::api::fold(text.split(" / ").next().unwrap_or_default());
    let likeness = |line: &str| {
        let line = crate::api::fold(line);
        let common = line.split(' ').filter(|w| want.split(' ').any(|v| v == *w));
        (line == want, common.count())
    };
    let lines = lyrics.lines.iter();
    let lines = lines.filter_map(|(time, line)| Some(((*time)?, likeness(line))));
    let lines: Vec<_> = lines.collect();
    let top = lines.iter().map(|l| l.1).max().filter(|&(_, n)| n > 0);
    let mut hits = lines.iter().filter(|l| Some(l.1) == top).map(|l| l.0);
    let time = match hit.time {
        Some(at) => hits.min_by_key(|&time| (time as f32 - at * 1000.0).abs() as u64),
        None => hits.clone().nth(hit.copy).or_else(|| hits.next_back()),
    };
    time.map(|time| (time as i64 - lyrics.offset) as f32 / 1000.0)
}

async fn route_songs(
    s: Session,
    route: String,
    artist: Option<Arc<str>>,
) -> anyhow::Result<(Vec<Song>, String)> {
    let (kind, id) = route.split_once(':').unwrap_or((&route, ""));
    let sort = if id.is_empty() { "name" } else { id };
    let by_id = s.server.native || s.server.supports("topSongsByArtistId");
    Ok(match kind {
        "album" => s.album(id).await.map(|(a, v)| (v, a.name.to_string()))?,
        "playlist" => s.playlist(id).await.map(|(p, v)| (v, p.name))?,
        "artist" if artist.is_none() && by_id => {
            let (page, top) = tokio::try_join!(s.artist(id), s.top_songs(id, None))?;
            (top, page.0.name.to_string())
        }
        "artist" => {
            let name = match artist {
                Some(name) => name,
                None => s.artist(id).await?.0.name,
            };
            (s.top_songs(id, Some(&name)).await?, name.to_string())
        }
        "liked" => (s.all_songs("starred").await?, "Liked Songs".into()),
        "songs" => (s.all_songs(sort).await?, "Songs".into()),
        _ => (Vec::new(), String::new()),
    })
}

impl App {
    pub fn gain(&self, song: &Song) -> f32 {
        let (settings, rg) = (&self.cfg.settings, &song.rg);
        let track = (rg.track_gain, rg.track_peak);
        let album = (rg.album_gain, rg.album_peak);
        let (first, other) = match settings.replaygain.as_str() {
            "track" => (track, album),
            "album" => (album, track),
            _ => return 1.0,
        };
        let gain = first.0.or(other.0).unwrap_or(settings.fallback_db) + settings.preamp_db;
        let gain = 10f32.powf(gain / 20.0);
        let peak = first.1.or(other.1).unwrap_or(1.0).max(1e-3);
        gain.min(either(settings.rg_clip, 1.0 / peak, f32::MAX))
    }

    pub(super) fn track(&self, song: &Song) -> Track {
        let settings = &self.cfg.settings;
        let s = self.session.as_ref().expect("playback needs a session");
        let format = Some(settings.transcode_format.as_str()).filter(|f| !f.is_empty());
        let (url, transcoded) = s.stream_url(song, format, settings.transcode_max_bitrate);
        Track {
            id: song.id.to_string(),
            url,
            gain: self.gain(song),
            transcoded,
            duration: song.duration,
            rate: either(format == Some("opus"), 48_000, song.sampling_rate),
            kbps: either(transcoded, 0, song.bit_rate),
        }
    }

    pub fn pos(&self) -> f32 {
        let player = self.player.as_ref().filter(|_| self.loaded);
        player.map_or(self.position, Player::position)
    }

    pub fn clock(&self, preview: Option<f32>) -> Box<dyn Fn() -> f32 + Send> {
        let fixed = preview.unwrap_or(self.position);
        match &self.player {
            Some(player) if self.loaded && preview.is_none() => Box::new(player.clock()),
            _ => Box::new(move || fixed),
        }
    }

    fn shared_queue(&self, key: &str) -> Option<Queue> {
        let page = || Some(self.cache.get(key)?.1.clone());
        let mut queue = Queue::default();
        let songs: AnyData = match key.split(':').next()? {
            "liked" => self.data::<Lib>("lib")?.songs.clone(),
            "album" => page()?,
            "playlist" => {
                queue.order = self.playlist_rows(key).cloned();
                page()?
            }
            "songs" => match page()?.downcast::<Vec<u32>>() {
                Ok(order) => {
                    queue.order = Some(order);
                    self.catalog.as_ref()?.data.clone()
                }
                Err(page) => page,
            },
            _ => return None,
        };
        song_list(&songs)?;
        queue.page = Some(songs);
        Some(queue)
    }

    pub(super) fn start(
        &mut self,
        mut queue: Queue,
        (source, page): (String, String),
        row: Option<usize>,
        shuffled: bool,
        mut at: f32,
    ) -> Effect {
        let filtered = !queue.is_empty();
        let held = self.play_stop.is_none() && std::mem::take(&mut self.held);
        let mut first = row.unwrap_or(either(shuffled, usize::MAX, 0));
        if queue.base().iter().any(|s| s.is_dir) || !self.cfg.settings.queue_skip.is_empty() {
            let (kept, all) = (self.kept(), queue.clone());
            at = either(all.iter().nth(first).is_some_and(|s| !kept(s)), 0.0, at);
            first -= all.iter().take(first).filter(|s| !kept(s)).count();
            let songs = all.base();
            queue.order().retain(|&row| kept(&songs[row as usize]));
            if row.is_some() && first == queue.len() && !queue.is_empty() {
                let note = "The queue filter removed this song and the songs after it.";
                return Some(self.toast(note));
            }
        }
        let done = self.listen(false);
        (self.queue, self.queue_name, self.listening) = (queue, source, Default::default());
        self.queue_page = page;
        self.queue_rest = None;
        self.replace_play();
        self.shuffle = shuffled.then(|| shuffle(0..self.queue.len(), first));
        if self.queue.is_empty() {
            self.reset_queue();
            let note = filtered.then(|| self.toast("The queue filter removed all the songs."));
            return batch![done, self.halt(), note];
        }
        let first = either(shuffled, 0, first);
        match held {
            true => batch![done, self.stop_at(first)],
            false => batch![done, self.play_index(first, at)],
        }
    }

    pub(super) fn play_index(&mut self, i: usize, position: f32) -> Effect {
        if self.queue.is_empty() {
            return None;
        }
        let done = self.listen(false);
        (self.index, self.playing) = (i.min(self.queue.len() - 1), true);
        let song = &self.queue[self.real_at(self.index)];
        let position = either(song.url.is_empty(), position, 0.0);
        if let Some(player) = &self.player {
            player.play(self.track(song), position);
        }
        let l = &self.listening;
        let resumed = (position > 0.0 && l.song == song.id).then_some((l.sent, l.heard));
        let started = self.track_started();
        if let Some(listened) = resumed {
            (self.listening.sent, self.listening.heard) = listened;
        }
        self.position = position;
        batch![done, started, self.listen(true)]
    }

    fn track_started(&mut self) -> Effect {
        (self.queue_drag, self.seek_preview) = (None, None);
        let song = self.current_song().map(|s| s.id.clone());
        let song = song.unwrap_or_default();
        let new_lyrics = self.route == "lyrics" && self.listening.song != song;
        let top = new_lyrics.then(|| self.scroll_to(0.0));
        let l = &mut self.listening;
        (l.song, l.sent, l.heard) = (song, false, 0.0);
        (self.position, self.loaded, self.lyric, self.os.moved) = (0.0, true, true, true);
        self.queue_next_refresh();
        let song = self.current_song().cloned()?;
        self.recent.retain(|s| s.id != song.id);
        self.recent.insert(0, song.clone());
        self.recent.truncate(RECENT);
        let scrobble = self.cfg.settings.scrobble && song.url.is_empty();
        let sent = scrobble.then(|| {
            let id = song.id.clone();
            let send = |s: Session| async move { s.scrobble(&id, false).await };
            let fail = "Could not send the playing track to the server.";
            self.call(send, fail, |_, ()| None)
        });
        let about = self.about();
        let note = self.cfg.settings.notify.then(|| self.notify(song));
        batch![top, about, sent.flatten(), note, self.save_later()]
    }

    pub(super) fn about(&mut self) -> Task<Message> {
        let panel = self.side() == panel::PLAYING && !self.full;
        let artist = self.lead_artist().filter(|_| panel);
        let lyrics = panel || self.route == "lyrics";
        let song = self.current_song().filter(|s| lyrics && s.url.is_empty());
        let info = artist.map(|id| format!("info:{id}"));
        let lyrics = song.map(|s| format!("lyrics:{}", s.id));
        self.request_all(info.into_iter().chain(lyrics))
    }

    pub(super) fn listen(&mut self, on: bool) -> Effect {
        if !self.loaded {
            return None;
        }
        let listening = &mut self.listening;
        listening.timer = None;
        let since = std::mem::replace(&mut listening.since, on.then(Instant::now));
        listening.heard += since.map_or(0.0, |t| t.elapsed().as_secs_f32());
        let (heard, sent) = (listening.heard, listening.sent);
        let settings = &self.cfg.settings;
        let counts = |s: &&Song| settings.scrobble && !sent && s.duration > 0.0 && s.url.is_empty();
        let song = self.current_song().filter(counts)?;
        let part = (song.duration * settings.scrobble_pct / 100.0).min(SCROBBLE_MAX);
        let target = either(settings.scrobble_by_time, settings.scrobble_secs, part);
        let end = song.duration - settings.crossfade_secs.min(song.duration / 2.0);
        let left = target.min(end) - heard;
        if left > 0.0 {
            let check = task(|a| a.listen(a.listening.since.is_some()));
            return on.then(|| stoppable(later(left, check), &mut self.listening.timer));
        }
        let (id, count) = (song.id.clone(), song.play_count);
        self.listening.sent = true;
        let plays = self.plays.entry(id.clone()).or_default();
        *plays = count.max(*plays) + 1;
        let played = id.clone();
        let send = |s: Session| async move { s.scrobble(&played, true).await };
        self.ask(send, move |a, result| {
            let Err(error) = result else {
                let key = format!("song:{id}");
                a.cache.get(&key)?;
                a.stale.insert(key.clone());
                let open = matches!(&a.modal, Some((open, modal::SONG)) if *open == id);
                return open.then(|| a.request(&key, 0)).flatten();
            };
            a.plays.entry(id).and_modify(|n| *n -= 1);
            let note = format!("Could not send the played track to the server. {error}");
            Some(a.toast(&note))
        })
    }

    pub(super) fn toggle(&mut self) -> Effect {
        self.held = self.loaded && self.playing && self.play_stop.is_some();
        if !self.loaded {
            return self.play_index(self.index, self.position);
        }
        self.playing = !self.playing;
        self.player.iter().for_each(|p| p.set_paused(!self.playing));
        let listen = self.listen(self.playing);
        if self.playing {
            return listen;
        }
        self.position = self.pos();
        batch![listen, self.save_queue()]
    }

    pub(crate) fn play_line(&mut self, key: &str, row: usize, wait: bool) -> Effect {
        let (songs, shown) = self.data::<LyricHits>(key)?.clone();
        let (song, hit) = (songs.get(row)?.clone(), shown.get(row)?);
        let lyrics = format!("lyrics:{}", song.id);
        let all = self.data::<Vec<Lyrics>>(&lyrics);
        let synced = all.and_then(|all| all.iter().find(|l| l.synced && !l.lines.is_empty()));
        let lag = self.cfg.settings.lyrics_offset;
        let at = if let Some(synced) = synced {
            hit_time(synced, hit).map(|at| at + lag)
        } else if all.is_none() && hit.time.is_none() && wait {
            let (key, id, route) = (key.to_owned(), song.id.clone(), self.route.clone());
            let (seq, now) = (self.play_seq, self.current_song().map(|s| s.id.clone()));
            let wanted = id.clone();
            let load = |s: Session| async move { s.lyrics(&wanted).await };
            return self.ask(load, move |a, all| {
                let all = all.map(|all| Arc::new(all) as AnyData);
                let put = a.page_loaded(lyrics, 0, all.map_err(|e| e.to_string()));
                let song = a.current_song().map(|s| s.id.clone());
                let same = a.play_seq == seq && a.route == route && song == now;
                let row = a.data::<LyricHits>(&key).filter(|_| same);
                let row = row.and_then(|(songs, _)| songs.iter().position(|s| s.id == id));
                batch![put, row.and_then(|row| a.play_line(&key, row, false))]
            });
        } else {
            hit.time.map(|at| at + lag)
        };
        let at = at.map(|at| at.max(0.0));
        let no_dialog = self.modal.is_none();
        let play = if self.loaded && self.current_song().is_some_and(|s| s.id == song.id) {
            self.play_here(at)
        } else {
            let at = at.unwrap_or(0.0);
            self.handle(Message::Play(songs, row, "Lyrics".into(), at))
        };
        if no_dialog && let Some(held) = self.held_message.take_if(|_| self.modal.is_some()) {
            let open = task(move |a| batch![a.update(held.clone()), a.nav("lyrics".into())]);
            self.held_message = Some(open);
        }
        let nav = self.modal.is_none().then(|| self.nav("lyrics".into()));
        batch![play, nav.flatten()]
    }

    pub(crate) fn play_here(&mut self, at: Option<f32>) -> Effect {
        let seek = at.and_then(|at| self.seek(at));
        batch![seek, (!self.playing).then(|| self.toggle()).flatten()]
    }

    pub(super) fn seek(&mut self, position: f32) -> Effect {
        let song = self.current_song().filter(|s| s.url.is_empty());
        let duration = song.map(|s| s.duration).filter(|&d| d > 0.0)?;
        let position = position.clamp(0.0, duration);
        let restarts = position < 5.0 && self.pos() > 10.0;
        (self.position, self.lyric, self.os.moved) = (position, true, true);
        self.player.iter().for_each(|p| p.seek(position));
        let save = self.save_later();
        if !restarts {
            return save;
        }
        let done = self.listen(false);
        (self.listening.sent, self.listening.heard) = (false, 0.0);
        batch![done, self.listen(self.playing), save]
    }

    pub(super) fn halt(&mut self) -> Effect {
        let done = self.listen(false);
        (self.playing, self.loaded, self.seek_preview) = (false, false, None);
        self.player.iter().for_each(Player::stop);
        done
    }

    pub(super) fn stop_at(&mut self, index: usize) -> Effect {
        let done = self.halt();
        (self.index, self.position, self.os.moved) = (index, 0.0, true);
        batch![done, self.save_later()]
    }

    pub(crate) fn sleep(&mut self, secs: Option<u16>) -> Effect {
        let wait = secs.filter(|&s| s > 0).map(f32::from);
        let at = wait.map(|s| Instant::now() + Duration::from_secs_f32(s));
        (self.menu, self.sleep) = (None, secs.map(|secs| (secs, at)));
        self.queue_next_refresh();
        let state = either(secs.is_some(), "on", "off");
        let note = self.toast(&format!("The sleep timer is {state}."));
        let stop = task(move |a| {
            a.sleep.take_if(|sleep| sleep.1 == at)?;
            a.playing.then(|| a.toggle()).flatten()
        });
        batch![note, wait.map(|s| later(s, stop))]
    }

    pub(crate) fn warm_current(&self, device: bool) {
        let Some((player, song)) = self.player.as_ref().zip(self.current_song()) else {
            return;
        };
        let mut track = self.track(song);
        let rate = either(track.rate > 0, track.rate, 48_000);
        track.rate = either(device, rate, 0);
        if self.loaded || !song.url.is_empty() {
            track.url.clear();
        }
        player.warm(track, self.position);
    }

    pub(super) fn audio_event(&mut self, plays: u64, event: Event) -> Effect {
        if self.player.as_ref().is_some_and(|p| p.plays() != plays) {
            return None;
        }
        let (id, error) = match event {
            Event::Started(id) => (Some(id), None),
            Event::Failed(id, e) => (Some(id), Some(e)),
            Event::Error(e) => (None, Some(e)),
            Event::Ended if self.sleep.is_some_and(|s| s.0 == 0) => {
                let next = self.next_index(false).unwrap_or(0);
                self.sleep = None;
                return self.stop_at(next);
            }
            Event::Ended => return self.handle(Message::Next(false)),
        };
        let done = self.listen(false);
        let started = match id {
            Some(id) => {
                let song = |i: usize| self.queue.get(self.real_at(i));
                let same = |i: &usize| song(*i).is_some_and(|s| *s.id == *id);
                let Some(index) = self.next_index(false).filter(same) else {
                    return batch![done, self.handle(Message::Next(false))];
                };
                self.index = index;
                self.track_started()
            }
            None => {
                self.position = self.pos();
                None
            }
        };
        let Some(e) = error else {
            return batch![done, started, self.listen(self.playing)];
        };
        (self.playing, self.loaded) = (false, false);
        let e = crate::api::server_error(e);
        batch![done, started, self.toast(&format!("Playback failed. {e}"))]
    }

    pub(super) fn load_songs(
        &mut self,
        route: String,
        replace: bool,
        adding: bool,
        fail: &'static str,
        then: impl FnOnce(&mut App, Vec<Song>, String) -> Effect + Send + 'static,
    ) -> Effect {
        let use_songs = move |a: &mut App, songs: Vec<Song>, name| match songs.is_empty() {
            true => Some(a.toast(either(adding, "Nothing to add.", "Nothing to play."))),
            false => then(a, songs, name),
        };
        if self.next_offset(&route).is_none()
            && let Some((Rows(all, order), name)) = self.songs_of(&route)
            && !all.is_empty()
        {
            let order = order.filter(|_| !adding || self.playlist_rows(&route).is_none());
            let rows = Rows(all, order);
            let songs = rows.iter().filter(|s| !s.is_dir).cloned().collect();
            return use_songs(self, songs, name.to_owned());
        }
        let name = |id| Some(self.find_artist(id)?.name.clone());
        let artist = route.strip_prefix("artist:").and_then(name);
        let artist = artist.filter(|name: &Arc<str>| !name.is_empty());
        let load = |s: Session| route_songs(s, route, artist);
        let seq = replace.then(|| self.replace_play());
        let done = move |a: &mut App, (songs, name): (Vec<Song>, String)| {
            if let Some(seq) = seq {
                if a.play_seq != seq {
                    return None;
                }
                a.play_stop = None;
                a.held &= !songs.is_empty();
            }
            use_songs(a, songs, name)
        };
        let load = self.call(load, fail, done)?;
        Some(match replace {
            true => stoppable(load, &mut self.play_stop),
            false => load,
        })
    }

    pub(super) fn replace_play(&mut self) -> u64 {
        (self.play_stop, self.held) = (None, false);
        self.play_seq += 1;
        self.play_seq
    }

    pub(super) fn play_from(&mut self, key: String, mode: u8, row: Option<usize>) -> Effect {
        let mode = either(mode > 0, mode, self.cfg.settings.play_mode);
        let (shuffled, add, next) = (mode == 1 || self.shuffle.is_some(), mode >= 2, mode == 3);
        self.menu.take_if(|_| row.is_none());
        if let Some((list, source)) = self.songs_of(&key) {
            if let Some(row) = row {
                let song = list.get(row).filter(|s| !s.is_dir)?;
                if add {
                    return self.add_to_queue(vec![song.clone()], next);
                }
            }
            let partial = self.next_offset(&key).is_some();
            let needs_all =
                shuffled && row.is_none() || !list.iter().skip(row.unwrap_or(0)).any(self.kept());
            if !add && !(partial && needs_all) && list.iter().any(|s| !s.is_dir) {
                let copy = || list.iter().cloned().collect::<Vec<_>>().into();
                let queue = self.shared_queue(&key).unwrap_or_else(copy);
                let now = self.start(queue, (source.to_owned(), key.clone()), row, shuffled, 0.0);
                if !partial {
                    return now;
                }
                let fail = "Could not load all the songs of the list.";
                let base = self.queue.page.clone().expect("a started queue");
                let complete = |a: &mut App, songs, _| a.complete_queue(songs, base);
                let rest = self.load_songs(key, false, false, fail, complete);
                return batch![now, rest.map(|rest| stoppable(rest, &mut self.queue_rest))];
            }
        } else if row.is_some() {
            return self.handle(Message::PlayPage(key, 0));
        }
        let queue_page = key.clone();
        let play = move |a: &mut App, songs: Vec<Song>, source| {
            if add {
                return a.add_to_queue(songs, next);
            }
            let shuffled = mode == 1 || a.shuffle.is_some();
            a.start(songs.into(), (source, queue_page), row, shuffled, 0.0)
        };
        self.load_songs(key, !add, add, "Could not play.", play)
    }

    fn complete_queue(&mut self, songs: Vec<Song>, base: AnyData) -> Effect {
        let same = matches!(&self.queue.page, Some(page) if Arc::ptr_eq(page, &base));
        if !same || self.queue_rest.take().is_none() {
            return None;
        }
        let base = self.queue.base();
        let (loaded, last) = (base.len(), base.last().map(|s| &s.id));
        let same = |s: &Song| Some(&s.id) == last;
        let start = match loaded.checked_sub(1).and_then(|row| songs.get(row)) {
            Some(song) if same(song) => loaded,
            _ => songs.iter().position(same).map_or(loaded, |row| row + 1),
        };
        let rest: Vec<Song> = songs.into_iter().skip(start).filter(self.kept()).collect();
        let added = rest.len();
        let last = (0..self.queue.len()).rposition(|i| self.queue.row(i) < Some(loaded));
        let at = last.map_or(0, |i| i + 1);
        self.queue.insert(at, rest);
        match &mut self.shuffle {
            None => self.index += either(at <= self.index, added, 0),
            Some(order) => {
                for row in order.iter_mut().filter(|row| **row >= row32(at)) {
                    *row += row32(added);
                }
                let mut new = shuffle(at..at + added, usize::MAX).into_iter();
                let mut old = order.split_off(self.index + 1).into_iter();
                while old.len() + new.len() > 0 {
                    let pick_old = fastrand::usize(..old.len() + new.len()) < old.len();
                    order.extend(if pick_old { old.next() } else { new.next() });
                }
            }
        }
        self.queue_drag = None;
        self.queue_next_refresh();
        self.save_later()
    }

    pub(super) fn start_radio(&mut self, id: Id) -> Effect {
        self.menu = None;
        let seq = self.replace_play();
        let load = |s: Session| async move { s.similar_songs(&id, RADIO_SONGS).await };
        let play = move |a: &mut App, songs: Vec<Song>| match songs.is_empty() {
            _ if a.play_seq != seq => None,
            true => Some(a.toast("No similar songs were found.")),
            false => {
                let source = ("Radio".into(), String::new());
                a.play_stop = None;
                a.start(songs.into(), source, Some(0), a.shuffle.is_some(), 0.0)
            }
        };
        let radio = self.call(load, "Could not start the radio.", play)?;
        Some(stoppable(radio, &mut self.play_stop))
    }

    pub(super) fn warm_track(&mut self) -> Effect {
        self.player.as_ref()?;
        let mode = self.cfg.settings.play_mode;
        let row = self.hover.as_ref().filter(|_| mode < 2).and_then(|hover| {
            let (key, row) = hover.rsplit_once('#')?;
            Some((hover, key, row.parse().ok()?))
        });
        let on_row = row.is_some();
        let first = mode == 0 && self.shuffle.is_none();
        let aim = self.warm.aim.as_ref().filter(|_| first);
        let (target, key, row) = row.or_else(|| aim.map(|aim| (aim, aim.as_str(), 0)))?;
        let artist = key.starts_with("discography:").then(|| self.key_of(key));
        let (songs, _) = self.songs_of(artist.as_deref().unwrap_or(key))?;
        let kept = self.kept();
        let song = songs.iter().skip(row).find(|s| kept(s));
        let song = song.filter(|s| s.url.is_empty())?;
        let target = Some((target.clone(), song.id.clone()));
        if self.warm.opened == target {
            return None;
        }
        let track = self.track(song);
        self.warm.aim.take_if(|_| on_row);
        self.warm.opened.clone_from(&target);
        let open = move |a: &mut App| {
            if a.warm.opened == target {
                a.warm.timer = None;
                a.player.iter().for_each(|p| p.warm(track.clone(), 0.0));
            }
        };
        let cursor = CURSOR.load(Relaxed);
        if std::mem::replace(&mut self.warm.cursor, cursor) != cursor {
            open(self);
            return None;
        }
        Some(stoppable(later(WARM_WAIT, act(open)), &mut self.warm.timer))
    }
}
