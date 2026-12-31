use crate::config::Bound;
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

impl App {
    pub fn gain(&self, song: &Song) -> f32 {
        let (s, r) = (&self.cfg.settings, &song.rg);
        let pos = |v: Option<f32>| v.filter(|&v| v > 0.0);
        let (g1, g2) = (r.track_gain(), r.album_gain());
        let (p1, p2) = (pos(r.track_peak()), pos(r.album_peak()));
        let (db, pk) = match s.replaygain.as_str() {
            "track" => (g1.or(g2), p1.or(p2)),
            "album" => (g2.or(g1), p2.or(p1)),
            _ => return 1.0,
        };
        let db = (-30.0..=30.0).fit(db.unwrap_or(s.fallback_db) + s.preamp_db, 0.0);
        let peak = pk.unwrap_or(1.0).max(1e-3);
        let cap = either(s.rg_clip, 1.0 / peak, f32::MAX);
        10f32.powf(db / 20.0).min(cap)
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

    pub(super) fn start(
        &mut self,
        mut queue: Queue,
        source: Source,
        row: Option<usize>,
        shuffled: bool,
        mut at: f32,
    ) -> Effect {
        let filtered = !queue.is_empty();
        let held = self.play_stop.is_none() && take(&mut self.held);
        let mut first = row.unwrap_or(either(shuffled, usize::MAX, 0));
        if queue.base().iter().any(|s| s.is_dir) || !self.cfg.settings.queue_skip.is_empty() {
            assert!(queue.added.is_empty(), "a new queue has no added songs");
            let mut skipped = 0;
            let order = {
                let (kept, songs) = (self.kept(), queue.base());
                let keep = |i| {
                    let r = queue.row(i)?;
                    kept(&songs[r]).then_some(row32(r)).or_else(|| {
                        skipped += usize::from(i < first);
                        at = either(i == first, 0.0, at);
                        None
                    })
                };
                (0..queue.len()).filter_map(keep).collect()
            };
            queue.order = Some(Arc::new(order));
            first -= skipped;
            if row.is_some() && first == queue.len() && !queue.is_empty() {
                let note = "The queue filter removed this song and the songs after it.";
                return Some(self.toast(note));
            }
        }
        let done = self.listen(false);
        (self.queue, self.source, self.listening) = (queue, source, Default::default());
        self.queue_rest = None;
        self.replace_play();
        self.queue.shuffle = shuffled.then(|| shuffle(0..self.queue.len(), first));
        if self.queue.is_empty() {
            self.reset_queue();
            let note = filtered.then(|| self.toast("The queue filter removed all the songs."));
            return batch![done, self.halt(), note];
        }
        let first = either(shuffled, 0, first);
        if held {
            return batch![done, self.stop_at(first)];
        }
        batch![done, self.play_index(first, at)]
    }

    pub(super) fn play_index(&mut self, i: usize, position: f32) -> Effect {
        let (last, done) = (self.queue.len().checked_sub(1)?, self.listen(false));
        self.queue.set_index(i.min(last));
        self.playing = true;
        let song = self.current_song().expect("a song at the index");
        let position = either(song.url.is_empty(), position, 0.0);
        let ready = self.player.as_ref().map(|p| {
            p.play(self.track(song), position);
            (p.plays(), song.id.clone(), p.wait_started())
        });
        let l = &self.listening;
        let resumed = (position > 0.0 && l.song == song.id).then_some((l.sent, l.heard));
        let started = self.track_started(ready.is_none());
        if let Some(listened) = resumed {
            (self.listening.sent, self.listening.heard) = listened;
        }
        self.position = position;
        let listen = match ready {
            Some((plays, id, wait)) => self.perform(wait, move |a, ok| {
                let same = ok && a.player.as_ref().is_some_and(|p| p.plays() == plays);
                let song = a.current_song().filter(|s| same && s.id == id)?.clone();
                batch![a.on_started(song), a.listen(a.playing)]
            }),
            None => self.listen(true),
        };
        batch![done, started, listen]
    }

    fn on_started(&mut self, song: Song) -> Effect {
        self.recent.retain(|s| s.id != song.id);
        self.recent.insert(0, song.clone());
        self.recent.truncate(RECENT);
        (self.cfg.settings.scrobble && song.url.is_empty()).then_some(())?;
        let send = |s: Session| async move { s.scrobble(&song.id, false).await };
        let fail = "Could not send the playing track to the server.";
        self.call(send, fail, |_, ()| None)
    }

    fn track_started(&mut self, now: bool) -> Effect {
        (self.queue_drag, self.seek_preview) = (None, None);
        let song = self.current_song().expect("a playing song").clone();
        let new_lyrics = self.route == "lyrics" && self.listening.song != song.id;
        let top = new_lyrics.then(|| self.scroll_to(0.0));
        let l = &mut self.listening;
        (l.song, l.sent, l.heard) = (song.id.clone(), false, 0.0);
        (self.position, self.loaded, self.lyric, self.os.moved) = (0.0, true, true, true);
        self.queue_next_refresh();
        let sent = now.then(|| self.on_started(song.clone())).flatten();
        let note = self.cfg.settings.notify.then(|| self.notify(song));
        batch![top, self.about(), sent, note, self.save_later()]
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
        self.loaded.then_some(())?;
        let l = &mut self.listening;
        l.timer = None;
        if self.player.as_ref().is_some_and(|p| !p.started()) {
            l.since = None;
            return None;
        }
        let since = replace(&mut l.since, on.then(Instant::now));
        l.heard += since.map_or(0.0, |t| t.elapsed().as_secs_f32());
        let (heard, sent, s) = (l.heard, l.sent, &self.cfg.settings);
        let ok = |t: &&Song| s.scrobble && !sent && t.duration > 0.0 && t.url.is_empty();
        let song = self.current_song().filter(ok)?;
        let part = (song.duration * s.scrobble_pct / 100.0).min(SCROBBLE_MAX);
        let target = either(s.scrobble_by_time, s.scrobble_secs, part);
        let left = target.min(song.duration - s.crossfade_secs.min(song.duration / 2.0)) - heard;
        if left > 0.0 && left.is_finite() {
            let check = task(|a| a.listen(a.listening.since.is_some()));
            return on.then(|| stoppable(later(left, check), &mut self.listening.timer));
        }
        let (id, old) = (song.id.clone(), self.plays_of(song));
        self.listening.sent = true;
        self.edits.plays.insert(id.clone(), old.saturating_add(1));
        let played = id.clone();
        let send = |s: Session| async move { s.scrobble(&played, true).await };
        self.ask(send, move |a, result| {
            if let Err(e) = result {
                if old < u32::MAX {
                    a.edits.plays.entry(id).and_modify(|n| *n -= 1);
                }
                let note = format!("Could not send the played track to the server. {e}");
                return Some(a.toast(&note));
            }
            for key in ["home", "albums:recent", "albums:frequent", "songs:frequent"] {
                a.pages.mark_stale(key);
            }
            let shown = a.route == "home" && a.catalog.is_some();
            let home = shown.then(|| a.request("home", 0)).flatten();
            let key = format!("song:{id}");
            a.pages.mark_stale(&key);
            let info = (a.modal == Some((id, modal::SONG))).then(|| a.request(&key, 0));
            batch![home, info.flatten()]
        })
    }

    pub(super) fn toggle(&mut self) -> Effect {
        self.held = self.loaded && self.playing && self.play_stop.is_some();
        if !self.loaded {
            return self.play_index(self.queue.index, self.position);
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

    pub(crate) fn play_here(&mut self, at: Option<f32>) -> Effect {
        let seek = at.and_then(|at| self.seek(at));
        batch![seek, (!self.playing).then(|| self.toggle()).flatten()]
    }

    pub(crate) fn seek(&mut self, position: f32) -> Effect {
        let song = self.current_song()?;
        (song.url.is_empty() && song.duration > 0.0).then_some(())?;
        let position = (0.0..=song.duration).fit(position, 0.0);
        let restarts = position < 5.0 && self.pos() > 10.0;
        (self.position, self.lyric, self.os.moved) = (position, true, true);
        self.player.iter().for_each(|p| p.seek(position));
        let reset = restarts.then(|| {
            let done = self.listen(false);
            (self.listening.sent, self.listening.heard) = (false, 0.0);
            batch![done, self.listen(self.playing)]
        });
        batch![reset.flatten(), self.save_later()]
    }

    pub(super) fn halt(&mut self) -> Effect {
        let done = self.listen(false);
        (self.playing, self.loaded, self.seek_preview) = (false, false, None);
        self.player.iter().for_each(Player::stop);
        done
    }

    pub(super) fn go_on(&mut self, manual: bool, play: bool) -> Effect {
        let next = self.next_index(manual);
        match next.filter(|_| play) {
            Some(next) => self.play_index(next, 0.0),
            None => self.stop_at(next.unwrap_or(0)),
        }
    }

    pub(super) fn stop_at(&mut self, index: usize) -> Effect {
        let done = self.halt();
        self.queue.set_index(index);
        (self.position, self.os.moved) = (0.0, true);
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

    pub(crate) fn warm_current(&self) {
        if let Some((player, song)) = self.player.as_ref().zip(self.current_song())
            && !self.loaded
            && song.url.is_empty()
        {
            player.warm(self.track(song), self.position);
        }
    }

    pub(super) fn audio_event(&mut self, plays: u64, event: Event) -> Effect {
        let same_play = self.player.as_ref().is_none_or(|p| p.plays() == plays);
        same_play.then_some(())?;
        let (id, error) = match event {
            Event::Started(id) => (Some(id), None),
            Event::Failed(id, e) => (Some(id), Some(e)),
            Event::Error(e) => (None, Some(e)),
            Event::Ended => {
                let sleeps = self.sleep.take_if(|s| s.0 == 0).is_some();
                return self.go_on(false, self.playing && !sleeps);
            }
        };
        let done = self.listen(false);
        if let Some(id) = id {
            let same = |i: &usize| self.queue.song(*i).is_some_and(|s| *s.id == *id);
            let Some(index) = self.next_index(false).filter(same) else {
                return batch![done, self.go_on(false, self.playing)];
            };
            self.queue.set_index(index);
            if error.is_none() {
                return batch![done, self.track_started(true), self.listen(self.playing)];
            }
            (self.position, self.os.moved) = (0.0, true);
            (self.seek_preview, self.queue_drag, self.listening) = Default::default();
        } else {
            self.position = self.pos();
        }
        (self.playing, self.loaded) = (false, false);
        self.player.iter().for_each(|p| p.set_paused(true));
        let e = crate::api::server_error(error.expect("failed event has error"));
        batch![done, self.toast(&format!("Playback failed. {e}"))]
    }

    pub(super) fn load_songs(
        &mut self,
        route: String,
        replace: bool,
        adding: bool,
        fail: &'static str,
        then: impl FnOnce(&mut App, Vec<Song>, String) -> Effect + Send + 'static,
    ) -> Effect {
        let empty = match (adding, route.starts_with("similar:")) {
            (true, _) => "Nothing to add.",
            (_, true) => "No similar songs were found.",
            _ => "Nothing to play.",
        };
        let use_songs = move |a: &mut App, songs: Vec<Song>, name| match songs.is_empty() {
            true => Some(a.toast(empty)),
            false => then(a, songs, name),
        };
        if self.next_offset(&route).is_none()
            && let Some((Rows(all, order), name, _)) = self.songs_of(&route)
            && !all.is_empty()
        {
            let order = order.filter(|_| !adding || self.playlist_rows(&route).is_none());
            let rows = Rows(all, order);
            let songs = rows.iter().filter(|s| !s.is_dir).cloned().collect();
            return use_songs(self, songs, name.to_owned());
        }
        let id = route.strip_prefix("artist:");
        let artist = id.and_then(|id| self.artist_name(id));
        let cached_albums: Option<Vec<Id>> = id
            .filter(|_| !self.native())
            .and_then(|_| self.data::<ArtistPage>(&route))
            .map(|(_, al)| al.iter().map(|a| a.id.clone()).collect());
        let seq = replace.then(|| self.replace_play());
        let done = move |a: &mut App, (songs, name): (Vec<Song>, String)| {
            if let Some(seq) = seq {
                (a.play_seq == seq).then_some(())?;
                (a.play_stop, a.held) = (None, a.held && !songs.is_empty());
            }
            use_songs(a, songs, name)
        };
        let fetch = |s: Session| async move {
            let (kind, id) = route.split_once(':').unwrap_or((&route, ""));
            let sort = either(id.is_empty(), "name", id);
            let by_id = s.server.native || s.server.supports("topSongsByArtistId");
            anyhow::Ok(match kind {
                "album" => s.album(id).await.map(|(a, v)| (v, a.name.to_string()))?,
                "playlist" => s.playlist(id).await.map(|(p, v)| (v, p.name))?,
                "artist" => {
                    let (name, albums, mut songs) = match artist {
                        None if by_id => {
                            let ((a, al), top) =
                                tokio::try_join!(s.artist(id), s.top_songs(id, None))?;
                            (a.name, Some(al), top)
                        }
                        Some(name) => (name.clone(), None, s.top_songs(id, Some(&name)).await?),
                        None => {
                            let (a, al) = s.artist(id).await?;
                            let top = s.top_songs(id, Some(&a.name)).await?;
                            (a.name, Some(al), top)
                        }
                    };
                    if songs.is_empty() && !s.server.native {
                        let ids = match cached_albums {
                            Some(ids) => ids,
                            None => {
                                let mut al = match albums {
                                    Some(al) => al,
                                    None => s.artist(id).await?.1,
                                };
                                sort_releases(&mut al);
                                al.into_iter().map(|a| a.id).collect()
                            }
                        };
                        for chunk in ids.chunks(6) {
                            let reqs = chunk.iter().map(|aid| s.album(aid));
                            let pages = iced::futures::future::try_join_all(reqs).await?;
                            songs.extend(pages.into_iter().flat_map(|(_, v)| v));
                        }
                    }
                    (songs, name.to_string())
                }
                "liked" => (s.all_songs("starred").await?, "Liked Songs".into()),
                "songs" => (s.all_songs(sort).await?, "Songs".into()),
                "similar" => (s.similar_songs(id, RADIO_SONGS).await?, "Radio".into()),
                _ => Default::default(),
            })
        };
        let load = self.call(fetch, fail, done)?;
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
        let (radio, m) = (mode == 4, self.cfg.settings.play_mode);
        let mode = either(mode > 0, mode, m);
        let shuffled = mode == 1 || self.queue.shuffled();
        let (add, next) = (matches!(mode, 2 | 3), mode == 3);
        self.menu.take_if(|_| row.is_none());
        if let Some((list, source, page)) = self.songs_of(&key) {
            if let Some(row) = row {
                let song = list.get(row).filter(|s| !s.is_dir)?;
                if add {
                    return self.add_to_queue(vec![song.clone()], next);
                }
            }
            let partial = self.next_offset(&key).is_some();
            let any = || list.iter().skip(row.unwrap_or(0)).any(self.kept());
            let needs_all = partial && (shuffled && row.is_none() || !any());
            if !add && !needs_all && list.iter().any(|s| !s.is_dir) {
                let (page, order): (AnyData, _) = if let Ok(order) = page.clone().downcast() {
                    let data = self.catalog.as_ref().expect("song index").data.clone();
                    (data, Some(order))
                } else {
                    let lib = page
                        .downcast_ref::<Lib>()
                        .map(|l| l.songs.clone() as AnyData);
                    (
                        lib.unwrap_or_else(|| page.clone()),
                        self.playlist_rows(&key).cloned(),
                    )
                };
                let mut queue = Queue::default();
                (queue.page, queue.order) = (Some(page), order);
                let now = self.start(queue, Source::new(source, &key), row, shuffled, 0.0);
                if !partial {
                    return now;
                }
                let fail = "Could not load all the songs of the list.";
                let base = self.queue.page.clone().expect("a started queue");
                let complete = move |a: &mut App, songs: Vec<Song>, _| {
                    let same = a.queue.page.as_ref().is_some_and(|p| Arc::ptr_eq(p, &base));
                    (same && a.queue_rest.take().is_some()).then_some(())?;
                    let base = a.queue.base();
                    let (loaded, last) = (base.len(), base.last().map(|s| &s.id));
                    let same = |s: &Song| Some(&s.id) == last;
                    let start = match loaded.checked_sub(1).and_then(|r| songs.get(r)) {
                        Some(song) if same(song) => loaded,
                        _ => songs.iter().position(same).map_or(loaded, |r| r + 1),
                    };
                    let rest = songs.into_iter().skip(start).filter(a.kept()).collect();
                    a.queue.complete(rest);
                    a.queue_drag = None;
                    a.queue_next_refresh();
                    a.save_later()
                };
                let rest = self.load_songs(key, false, false, fail, complete);
                return batch![now, rest.map(|rest| stoppable(rest, &mut self.queue_rest))];
            }
        } else if row.is_some() {
            return self.play_from(key, 0, None);
        }
        let page = either(radio, String::new(), key.clone());
        let row = either(radio, Some(0), row);
        let fail = either(radio, "Could not start the radio.", "Could not play.");
        let play = move |a: &mut App, songs: Vec<Song>, source| {
            if add {
                return a.add_to_queue(songs, next);
            }
            let shuffled = mode == 1 || a.queue.shuffled();
            a.start(songs.into(), Source::new(source, &page), row, shuffled, 0.0)
        };
        self.load_songs(key, !add, add, fail, play)
    }

    pub(super) fn warm_track(&mut self) -> Effect {
        self.player.as_ref()?;
        let mode = self.cfg.settings.play_mode;
        let row = self.hover.as_ref().filter(|_| mode < 2).and_then(|hover| {
            let (key, row) = hover.rsplit_once('#')?;
            Some((hover, key, row.parse().ok()?))
        });
        let (on_row, first) = (row.is_some(), mode == 0 && !self.queue.shuffled());
        let aim = self.warm.aim.as_ref().filter(|_| first);
        let (target, key, row) = row.or_else(|| aim.map(|aim| (aim, aim.as_str(), 0)))?;
        let artist = key.starts_with("discography:").then(|| self.key_of(key));
        let (songs, ..) = self.songs_of(artist.as_deref().unwrap_or(key))?;
        let song = {
            let kept = self.kept();
            songs.iter().skip(row).find(|s| kept(s))
        };
        let song = song.filter(|s| s.url.is_empty())?;
        let target = Some((target.clone(), song.id.clone()));
        (self.warm.opened != target).then_some(())?;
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
        if replace(&mut self.warm.cursor, cursor) != cursor {
            open(self);
            return None;
        }
        Some(stoppable(later(WARM_WAIT, act(open)), &mut self.warm.timer))
    }
}
