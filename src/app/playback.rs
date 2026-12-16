use super::*;

impl App {
    pub fn current_song(&self) -> Option<&Song> {
        (self.index < self.queue.len()).then(|| &self.queue[self.real_at(self.index)])
    }

    pub fn real_at(&self, i: usize) -> usize {
        self.shuffle.as_ref().map_or(i, |o| {
            assert_eq!(o.len(), self.queue.len(), "shuffle covers the queue");
            o.get(i).map_or(i, |&x| x as usize)
        })
    }

    pub(crate) fn history(&mut self) -> Task<Message> {
        self.qmove = None;
        let native = self.session.as_ref().is_some_and(|s| s.server.native);
        let on = native && self.panel == 2 && self.recent_tab;
        Task::batch(on.then(|| self.request("songs:recent", 0)))
    }

    pub(super) fn save_later(&mut self) -> Task<Message> {
        let art = self
            .current_song()
            .map(|s| (self.cover_key(&s.cover).to_owned(), self.bucket(MEDIA_ART)));
        let covers = self.want_covers(art.as_slice());
        if !self.cfg.settings.queue_sync {
            return covers;
        }
        self.save_dirty = true;
        self.save_seq += 1;
        let n = self.save_seq;
        let save = task(move |a| Task::batch((n == a.save_seq).then(|| a.save_queue())));
        let (wait, stop) = later(5.0, save).abortable();
        self.save_stop = Some(stop.abort_on_drop());
        Task::batch([covers, wait])
    }

    pub(super) fn save_lock(&mut self) -> Arc<tokio::sync::Mutex<u64>> {
        let id = self.session.as_ref().map(|s| s.server.id.clone());
        let lock = self.save_locks.entry(id.unwrap_or_default());
        lock.or_default().clone()
    }

    pub(super) fn save_queue(&mut self) -> Task<Message> {
        self.save_stop = None;
        if !self.cfg.settings.queue_sync || !self.loaded && !self.save_dirty {
            return Task::none();
        }
        self.save_seq += 1;
        let n = self.save_seq;
        let lock = self.save_lock();
        let queue = self.queue.clone();
        let index = self.real_at(self.index);
        let pos = (self.pos() * 1000.0).round() as u64;
        let save = move |s: Session| async move {
            let mut last = lock.lock().await;
            if n <= *last {
                return Ok(());
            }
            *last = n;
            if queue.iter().any(|s| !s.url.is_empty()) {
                return Ok(());
            }
            let ids = queue.iter().map(|s| &*s.id);
            s.save_queue_ids(ids, index, pos).await
        };
        self.call(save, "Could not save the play queue.", move |a, ()| {
            if a.save_seq == n {
                a.save_dirty = false;
            }
            Task::none()
        })
    }

    pub fn gain(&self, song: &Song) -> f32 {
        let (st, rg) = (&self.cfg.settings, &song.rg);
        let g = [rg.track_gain, rg.album_gain];
        let p = [rg.track_peak, rg.album_peak];
        let i = match st.replaygain.as_str() {
            "track" => 0,
            "album" => 1,
            _ => return 1.0,
        };
        let peak = p[i].or(p[1 - i]).unwrap_or(1.0).max(1e-3);
        let db = g[i].or(g[1 - i]).unwrap_or(st.fallback_db) + st.preamp_db;
        let max = [f32::MAX, 1.0 / peak][usize::from(st.rg_clip)];
        10f32.powf(db / 20.0).min(max)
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

    pub(super) fn next_index(&self, manual: bool) -> Option<usize> {
        let (i, len) = (self.index, self.queue.len());
        if self.repeat == 2 && !manual {
            return (i < len).then_some(i);
        }
        let wrap = (self.repeat >= 1 && len > 0).then_some(0);
        (i + 1 < len).then_some(i + 1).or(wrap)
    }

    pub(super) fn kept(&self) -> impl FnMut(&Song) -> bool + use<> {
        let words = self.cfg.settings.queue_skip.to_lowercase();
        let words = words.split(',').map(str::trim).filter(|w| !w.is_empty());
        let words: Vec<String> = words.map(String::from).collect();
        let mut scratch = String::new();
        move |s| {
            words.is_empty()
                || ![s.title.as_ref(), &s.artist, &s.album, &s.genre]
                    .into_iter()
                    .any(|field| {
                        scratch.clear();
                        if field.is_ascii() {
                            scratch.push_str(field);
                            scratch.make_ascii_lowercase();
                        } else {
                            scratch = field.to_lowercase();
                        }
                        words.iter().any(|word| scratch.contains(word))
                    })
        }
    }

    pub(super) fn shared_queue(&self, key: &str) -> Option<Queue> {
        let page = || Some(self.cache.get(key)?.1.clone());
        let mut order = None;
        let base = match key.split(':').next()? {
            "liked" => Tracks::Songs(self.data::<Lib>("lib")?.songs.clone()),
            "album" => Tracks::Album(page()?.downcast().ok()?),
            "playlist" => {
                order = self.pl_rows(key).cloned();
                Tracks::Playlist(page()?.downcast().ok()?)
            }
            "songs" => match page()?.downcast::<Vec<u32>>() {
                Ok(rows) => {
                    order = Some(rows);
                    Tracks::Catalog(self.catalog.as_ref()?.data.clone())
                }
                Err(data) => Tracks::Page(data.downcast::<Page<Song>>().ok()?),
            },
            _ => return None,
        };
        Some(Queue {
            base,
            order,
            ..Default::default()
        })
    }

    pub(super) fn start(
        &mut self,
        mut queue: Queue,
        src: String,
        i: usize,
        shuffled: bool,
    ) -> Task<Message> {
        let done = Task::batch(self.loaded.then(|| self.listen(false)));
        let had = !queue.is_empty();
        let mut at = i;
        let dirs = match &queue.base {
            Tracks::Catalog(_) => self.catalog.as_ref().is_some_and(|c| c.has_dirs),
            base => base.as_ref().iter().any(|s| s.is_dir),
        };
        if dirs || !self.cfg.settings.queue_skip.is_empty() {
            let mut keep = self.kept();
            let mut row = 0;
            let base = queue.base.clone();
            let songs = base.as_ref();
            Arc::make_mut(queue.order()).retain(|&n| {
                let s = &songs[n as usize];
                let ok = !s.is_dir && keep(s);
                if !ok && row < i && i != usize::MAX {
                    at -= 1;
                }
                row += 1;
                ok
            });
        }
        (self.queue, self.source, self.scrobbled) = (queue, src, true);
        self.replace_play();
        let i = at;
        self.shuffle = shuffled.then(|| shuffle(0..self.queue.len(), i));
        if self.queue.is_empty() {
            self.queue = Queue::default();
            (self.queue_y, self.qmove) = (0.0, None);
            (self.index, self.ctx, self.source) = Default::default();
            let t = had.then(|| self.toast("The queue filter removed all the songs."));
            return Task::batch([done, self.halt()].into_iter().chain(t));
        }
        Task::batch([done, self.play_index(if shuffled { 0 } else { i }, 0.0)])
    }

    pub(super) fn play_index(&mut self, i: usize, at: f32) -> Task<Message> {
        if self.queue.is_empty() {
            return Task::none();
        }
        let done = Task::batch(self.loaded.then(|| self.listen(false)));
        (self.index, self.playing) = (i.min(self.queue.len() - 1), true);
        let song = &self.queue[self.real_at(self.index)];
        let t = self.track(song);
        let at = [0.0, at][usize::from(song.url.is_empty())];
        self.player.iter().for_each(|p| p.play(t.clone(), at));
        let began = self.began();
        self.position = at;
        Task::batch([done, began, self.listen(true)])
    }

    pub(super) fn began(&mut self) -> Task<Message> {
        self.qmove = None;
        self.seek_preview = None;
        (self.position, self.scrobbled, self.heard, self.loaded) = (0.0, false, 0.0, true);
        (self.lyric, self.os.4) = (true, true);
        self.queue_next_refresh();
        let Some(song) = self.current_song().cloned() else {
            return Task::none();
        };
        self.recent.retain(|s| s.id != song.id);
        self.recent.insert(0, song.clone());
        self.recent.truncate(50);
        let song_id = song.id.clone();
        let now = |s: Session| async move { s.scrobble(&song_id, false).await };
        let msg = "Could not send the playing track to the server.";
        let on = self.cfg.settings.scrobble && song.url.is_empty();
        let now = Task::batch(on.then(|| self.call(now, msg, |_, ()| Task::none())));
        let lyr = self.about();
        #[cfg(all(unix, not(target_os = "macos")))]
        let files = self
            .session
            .as_ref()
            .map(|s| SIZES.map(|z| s.cover_file(self.cover_key(&song.cover), z)));
        static NOTES: AtomicU32 = AtomicU32::new(0);
        let seq = NOTES.fetch_add(1, Relaxed) + 1;
        let show = move || {
            static TURN: Mutex<()> = Mutex::new(());
            let _turn = TURN.lock().expect("the notification lock");
            if NOTES.load(Relaxed) != seq {
                return Ok(());
            }
            let mut n = notify_rust::Notification::new();
            let mut body = vec![&*song.artist, &*song.album];
            body.retain(|t| !t.is_empty());
            let body = body.join(crate::pages::DOT);
            n.appname("Navify")
                .summary(&song.title)
                .body(&body)
                .icon("navify");
            #[cfg(all(unix, not(target_os = "macos")))]
            {
                static ID: AtomicU32 = AtomicU32::new(0);
                if let Some(p) = files.iter().flatten().find(|p| p.exists()) {
                    n.image_path(&p.to_string_lossy());
                }
                let caps = notify_rust::get_capabilities().map_err(|e| e.to_string())?;
                if caps.iter().any(|c| c == "body-markup") {
                    n.body(
                        &body
                            .replace('&', "&amp;")
                            .replace('<', "&lt;")
                            .replace('>', "&gt;"),
                    );
                }
                let h = n.id(ID.load(Relaxed)).show().map_err(|e| e.to_string())?;
                ID.store(h.id(), Relaxed);
                Ok::<_, String>(())
            }
            #[cfg(not(all(unix, not(target_os = "macos"))))]
            n.show().map(drop).map_err(|e| e.to_string())
        };
        let note =
            (self.cfg.settings.notify).then(|| blocking("Could not show a notification. ", show));
        Task::batch([lyr, now, Task::batch(note), self.save_later()])
    }

    pub fn pos(&self) -> f32 {
        let p = self.player.as_ref().filter(|_| self.loaded);
        p.map_or(self.position, |p| p.position())
    }

    pub fn clock(&self, preview: Option<f32>) -> Box<dyn Fn() -> f32 + Send> {
        let fixed = preview.unwrap_or(self.position);
        let p = self.player.as_ref();
        match p.filter(|_| self.loaded && preview.is_none()) {
            Some(p) => Box::new(p.clock()),
            None => Box::new(move || fixed),
        }
    }

    pub(super) fn about(&mut self) -> Task<Message> {
        let panel = self.panel == 1 && !self.full;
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
        self.heard_stop = None;
        let enabled = self.cfg.settings.scrobble;
        let since = self.since.take();
        self.heard += since.map_or(0.0, |t| t.elapsed().as_secs_f32());
        self.since = on.then(Instant::now);
        self.listen_seq += 1;
        let ok = |s: &&Song| enabled && !self.scrobbled && s.duration > 0.0 && s.url.is_empty();
        let Some(song) = self.current_song().filter(ok) else {
            return Task::none();
        };
        let st = &self.cfg.settings;
        let pct = (song.duration * st.scrobble_pct / 100.0).min(240.0);
        let at = [pct, st.scrobble_secs][usize::from(st.scrobble_by_time)];
        let at = at.min(song.duration);
        let left = at - self.heard;
        let (id, base) = (song.id.clone(), song.play_count);
        if left <= 0.0 {
            self.scrobbled = true;
            let n = self.plays.get(&id).map_or(base, |&n| n.max(base));
            self.plays.insert(id.clone(), n + 1);
            let sent = id.clone();
            let done = |s: Session| async move { s.scrobble(&sent, true).await };
            return self.ask(done, move |a, r| {
                let Err(e) = r else {
                    return Task::none();
                };
                a.plays.entry(id).and_modify(|n| *n -= 1);
                a.toast(&format!(
                    "Could not send the played track to the server. {e}"
                ))
            });
        }
        let n = self.listen_seq;
        let heard =
            task(move |a| Task::batch((n == a.listen_seq).then(|| a.listen(a.since.is_some()))));
        let wait = on.then(|| later(left, heard).abortable());
        let (wait, stop) = wait.map_or((None, None), |(t, h)| (Some(t), Some(h.abort_on_drop())));
        self.heard_stop = stop;
        Task::batch(wait)
    }

    pub(super) fn restore(&mut self) -> Task<Message> {
        if !self.cfg.settings.queue_sync || self.shot.is_some() {
            return Task::none();
        }
        let seq = self.play_seq;
        let ok = move |a: &mut App, (songs, index, pos): (Vec<Song>, usize, u64)| {
            if seq != a.play_seq || !a.cfg.settings.queue_sync {
                return Task::none();
            }
            if !songs.is_empty() && !a.loaded && a.queue.is_empty() {
                a.position = pos as f32 / 1000.0;
                a.index = index;
                if let Some(o) = &mut a.shuffle {
                    *o = shuffle(0..songs.len(), std::mem::take(&mut a.index));
                }
                a.queue = songs.into();
                a.ready(false);
            }
            a.about()
        };
        let fail = "Could not restore the play queue.";
        let lock = self.save_lock();
        let load = |s: Session| async move {
            let _saved = lock.lock().await;
            s.play_queue().await
        };
        self.call(load, fail, ok)
    }

    pub fn repeat(&mut self) {
        self.repeat = (self.repeat + 1) % 3;
        self.queue_next_refresh();
    }

    pub(super) fn halt(&mut self) -> Task<Message> {
        let l = self.listen(false);
        self.seek_preview = None;
        (self.playing, self.loaded) = (false, false);
        self.player.iter().for_each(|p| p.stop());
        l
    }

    pub(super) fn queue_next_refresh(&self) {
        if let Some(p) = &self.player {
            let song = |n| &self.queue[self.real_at(n)];
            let n = self.next_index(false);
            let n = n.filter(|_| self.sleep != Some(None));
            let n = n.filter(|&n| [n, self.index].iter().all(|&n| song(n).url.is_empty()));
            p.queue_next(n.map(|n| self.track(song(n))));
        }
    }

    pub(crate) fn sleep(&mut self, secs: Option<u16>) -> Task<Message> {
        let wait = secs.filter(|&s| s > 0).map(f32::from);
        let at = wait.map(|s| Instant::now() + Duration::from_secs_f32(s));
        (self.menu, self.sleep) = (None, secs.map(|_| at));
        self.queue_next_refresh();
        let text = ["The sleep timer is off.", "The sleep timer is on."];
        let note = self.toast(text[usize::from(secs.is_some())]);
        let stop = task(move |a| match a.sleep == Some(at) {
            true => {
                a.sleep = None;
                Task::batch(a.playing.then(|| a.update(Message::Toggle)))
            }
            false => Task::none(),
        });
        Task::batch([note].into_iter().chain(wait.map(|s| later(s, stop))))
    }

    pub(crate) fn ready(&mut self, device: bool) {
        let t = self
            .current_song()
            .map(|s| (self.track(s), s.url.is_empty() && !self.loaded));
        let Some((mut t, live)) = t else {
            return;
        };
        let rate = [t.rate, 48_000][usize::from(t.rate == 0)];
        t.rate = [0, rate][usize::from(device)];
        if !live {
            t.url.clear();
        }
        if let Some(p) = &self.player {
            p.warm(t, self.position);
        }
    }

    pub(super) fn warm(&mut self) -> Option<Task<Message>> {
        self.player.as_ref()?;
        let row = self.hover.as_deref().and_then(|h| h.rsplit_once('#'));
        let row = row.and_then(|(k, n)| Some((k, n.parse::<usize>().ok()?)));
        let tag = if row.is_some() {
            &self.hover
        } else {
            &self.aim
        };
        if tag.is_none() || self.warmed == *tag {
            return None;
        }
        let song = match row {
            Some((k, n)) => self.songs_of(k).and_then(|v| v.0.get(n)),
            None => {
                let aim = self.aim.as_deref().filter(|_| self.shuffle.is_none());
                let mapped = aim
                    .filter(|a| a.starts_with("discography:"))
                    .map(|a| self.key_of(a));
                mapped
                    .as_deref()
                    .or(aim)
                    .and_then(|a| self.songs_of(a)?.0.get(0))
            }
        };
        let t = self.track(song.filter(|s| s.url.is_empty())?);
        let tag = tag.clone();
        self.aim = self.aim.take().filter(|_| row.is_none());
        self.warmed.clone_from(&tag);
        let at = CURSOR.load(Relaxed);
        let send = move |a: &mut App| {
            if a.warmed == tag {
                a.warm_stop = None;
                if let Some(p) = &a.player {
                    p.warm(t.clone(), 0.0);
                }
            }
        };
        if std::mem::replace(&mut self.warm_at, at) != at {
            send(self);
            return None;
        }
        let (wait, stop) = later(0.3, act(send)).abortable();
        self.warm_stop = Some(stop.abort_on_drop());
        Some(wait)
    }

    pub fn q_drop(&mut self) -> Task<Message> {
        let ok = |&(f, t): &(usize, usize)| {
            f != t && f.min(t) > self.index && f.max(t) < self.queue.len()
        };
        let Some((f, t)) = self.qmove.take().filter(ok) else {
            return Task::none();
        };
        fn move_row<T>(v: &mut [T], f: usize, t: usize) {
            if f < t {
                v[f..=t].rotate_left(1);
            } else {
                v[t..=f].rotate_right(1);
            }
        }
        match self.shuffle.as_mut() {
            Some(o) => move_row(o, f, t),
            None => move_row(Arc::make_mut(self.queue.order()).as_mut_slice(), f, t),
        }
        self.queue_edited()
    }

    pub fn q_clear(&mut self) -> Task<Message> {
        self.replace_play();
        let done = self.halt();
        (self.queue, self.index, self.position) = (Default::default(), 0, 0.0);
        (self.ctx, self.source, self.qmove) = (String::new(), String::new(), None);
        self.queue_y = 0.0;
        self.shuffle = self.shuffle.as_ref().map(|_| Vec::new());
        Task::batch([done, self.save_later()])
    }

    pub(super) fn media_init(&mut self, hwnd: isize) -> Task<Message> {
        let (tx, h) = (CH.0.clone(), hwnd as *mut std::ffi::c_void);
        let c = media::PlatformConfig {
            display_name: "navify",
            dbus_name: "navify",
            hwnd: (hwnd != 0).then_some(h),
        };
        let m = media::MediaControls::new(c);
        let send = move |e: media::MediaControlEvent| {
            drop(tx.send(task(move |a| a.media(e.clone()))));
        };
        match m.and_then(|mut m| m.attach(send).map(|()| m)) {
            Ok(m) => {
                (self.media, self.os) = (Some(m), Default::default());
                Task::none()
            }
            Err(e) => self.toast(&format!("Media controls are not available. {e:?}")),
        }
    }

    pub(super) fn media(&mut self, e: media::MediaControlEvent) -> Task<Message> {
        use media::{MediaControlEvent as E, SeekDirection as D};
        let dir = |d: D| [-1.0, 1.0][usize::from(matches!(d, D::Forward))];
        let m = match e {
            E::Toggle => Message::Toggle,
            E::Play if !self.playing => Message::Toggle,
            E::Pause | E::Stop if self.playing => Message::Toggle,
            E::Next => Message::Next(true),
            E::Previous => Message::Prev,
            E::Seek(d) => Message::Step(false, dir(d)),
            E::SeekBy(d, t) => Message::Seek((self.pos() + dir(d) * t.as_secs_f32()).max(0.0)),
            E::SetPosition(p) => Message::Seek(p.0.as_secs_f32()),
            E::SetVolume(v) if v.is_finite() => Message::Vol(v.clamp(0.0, 1.0) as f32),
            E::Quit => Message::Close,
            E::Raise => Message::ShowWindow,
            _ => return Task::none(),
        };
        self.update(m)
    }

    pub(super) fn audio(&mut self, n: u64, e: navify_audio::Event) -> Task<Message> {
        if self.player.as_ref().is_some_and(|p| p.plays() != n) {
            return Task::none();
        }
        match e {
            navify_audio::Event::Started(id) => {
                let done = self.listen(false);
                let next = self.next_index(false);
                let at = |n: &usize| {
                    self.queue
                        .get(self.real_at(*n))
                        .is_some_and(|s| s.id.as_ref() == id)
                };
                let mut rest = (self.index + 1..self.queue.len()).chain(0..self.index);
                let Some(n) = next.filter(at).or_else(|| rest.find(at)) else {
                    return Task::batch([done, self.update(Message::Next(false))]);
                };
                self.index = n;
                Task::batch([done, self.began(), self.listen(self.playing)])
            }
            navify_audio::Event::Ended if self.sleep == Some(None) => {
                let next = self.next_index(false).unwrap_or(0);
                let done = self.halt();
                (self.sleep, self.index, self.position, self.os.4) = (None, next, 0.0, true);
                Task::batch([done, self.save_later()])
            }
            navify_audio::Event::Ended => self.update(Message::Next(false)),
            navify_audio::Event::Error(e) => {
                let done = self.listen(false);
                (self.position, self.playing, self.loaded) = (self.pos(), false, false);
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
        let artist = route
            .strip_prefix("artist:")
            .and_then(|id| self.find_artist(id))
            .map(|a| a.name.clone())
            .filter(|s| !s.is_empty());
        let load = |s: Session| async move {
            let (kind, id) = route.split_once(':').unwrap_or((&route, ""));
            let sort = if id.is_empty() { "name" } else { id };
            Ok::<_, anyhow::Error>(match kind {
                "album" => s.album(id).await.map(|(a, v)| (v, a.name.to_string()))?,
                "playlist" => s.playlist(id).await.map(|(p, v)| (v, p.name))?,
                "artist" => {
                    let name = match artist {
                        Some(name) => name,
                        None if !s.server.native
                            && !s.server.ext.iter().any(|e| e == "topSongsByArtistId") =>
                        {
                            s.artist(id).await?.0.name
                        }
                        None => {
                            let ((a, _), t) = tokio::try_join!(s.artist(id), s.top_songs(id))?;
                            return Ok((t, a.name.to_string()));
                        }
                    };
                    (s.artist_top(id, Some(&name)).await?, name.to_string())
                }
                "liked" => (s.all_songs("starred").await?, "Liked Songs".into()),
                "songs" => (s.all_songs(sort).await?, "Songs".into()),
                _ => (Vec::new(), String::new()),
            })
        };
        let seq = replace.then(|| self.replace_play());
        let ok = move |a: &mut App, (v, src): (Vec<Song>, String)| {
            if let Some(seq) = seq {
                if a.play_seq != seq {
                    return Task::none();
                }
                a.play_stop = None;
            }
            match v.is_empty() {
                true => a.toast(empty),
                false => then(a, v, src),
            }
        };
        let load = self.call(load, fail, ok);
        if !replace {
            return load;
        }
        let (load, stop) = load.abortable();
        self.play_stop = Some(stop.abort_on_drop());
        load
    }

    pub(super) fn replace_play(&mut self) -> u64 {
        self.play_stop = None;
        self.play_seq += 1;
        self.play_seq
    }

    pub(super) fn play_part(
        &mut self,
        key: String,
        part: Queue,
        src: String,
        n: usize,
        sh: bool,
    ) -> Task<Message> {
        if !self.cfg.settings.queue_skip.is_empty() && !part.iter().any(self.kept()) {
            let ctx = key.clone();
            let start = move |a: &mut App, songs: Vec<Song>, src| {
                a.ctx = ctx;
                a.start(songs.into(), src, n, sh)
            };
            return self.load_songs(key, true, "Nothing to play.", "Could not play.", start);
        }
        self.ctx.clone_from(&key);
        let now = self.start(part, src, n, sh);
        let rest = move |a: &mut App, v: Vec<Song>, _| {
            if a.queue.is_empty() {
                return Task::none();
            }
            let mut v = v;
            if !a.cfg.settings.queue_skip.is_empty() {
                v.retain(a.kept());
            }
            let cur = a.real_at(a.index);
            let same = |i: usize| v.get(i).is_some_and(|s| s.id == a.queue[i].id);
            let at = if same(cur) {
                cur
            } else if let Some(i) = v.iter().position(|s| s.id == a.queue[cur].id) {
                i
            } else {
                return Task::none();
            };
            if let Some(order) = &a.shuffle {
                let mut done = Vec::with_capacity(v.len());
                let mut seen = HashSet::new();
                let at32 = row32(at);
                for &i in &order[..a.index] {
                    let row = i as usize;
                    let p = if same(row) {
                        Some(i)
                    } else {
                        v.iter().position(|s| s.id == a.queue[row].id).map(row32)
                    };
                    if let Some(p) = p
                        && p != at32
                        && seen.insert(p)
                    {
                        done.push(p);
                    }
                }
                let index = done.len();
                done.extend(
                    shuffle(0..v.len(), at)
                        .into_iter()
                        .filter(|i| !seen.contains(i)),
                );
                (a.index, a.shuffle) = (index, Some(done));
            } else {
                a.index = at;
            }
            (a.queue, a.qmove) = (v.into(), None);
            a.queue_next_refresh();
            a.save_later()
        };
        let fail = "Could not load all the songs of the list.";
        let rest = self.load_songs(key, true, "Nothing to play.", fail, rest);
        Task::batch([now, rest])
    }

    pub(super) fn queue_edited(&mut self) -> Task<Message> {
        if self.play_stop.is_some() {
            self.replace_play();
        }
        self.queue_next_refresh();
        self.save_later()
    }

    pub(super) fn play_from(&mut self, key: String, mode: u8, row: Option<usize>) -> Task<Message> {
        let mode = if mode == 0 {
            self.cfg.settings.play_mode
        } else {
            mode
        };
        let sh = mode == 1 || self.shuffle.is_some();
        let n = row.unwrap_or(if sh { usize::MAX } else { 0 });
        if row.is_none() {
            self.menu = None;
        }
        let play = move |a: &mut App, v: Vec<Song>, src, ctx: String| {
            if v.is_empty() {
                return a.toast("Nothing to play.");
            }
            if mode >= 2 {
                return a.update(Message::Queue(v, mode == 3));
            }
            a.ctx = ctx;
            let sh = mode == 1 || a.shuffle.is_some();
            a.start(v.into(), src, if sh { usize::MAX } else { 0 }, sh)
        };
        if let Some((list, src)) = self.songs_of(&key) {
            if let Some(i) = row {
                let Some(song) = list.get(i).filter(|s| !s.is_dir) else {
                    return Task::none();
                };
                if mode >= 2 {
                    return self.update(Message::Queue(vec![song.clone()], mode == 3));
                }
            }
            let partial = self.partial(&key);
            if mode < 2
                && !list.is_empty()
                && !(partial && sh && row.is_none())
                && let Some(queue) = self
                    .shared_queue(&key)
                    .or_else(|| row.map(|_| Queue::from(list.iter().cloned().collect::<Vec<_>>())))
            {
                let src = src.to_owned();
                if partial {
                    return self.play_part(key, queue, src, n, sh);
                }
                self.ctx = key;
                return self.start(queue, src, n, sh);
            }
            if !partial && !list.0.is_empty() {
                let v = list.iter().filter(|s| !s.is_dir).cloned().collect();
                let src = src.to_owned();
                return play(self, v, src, key);
            }
        } else if row.is_some() {
            return self.update(Message::PlayCtx(key, 0));
        }
        let ctx = key.clone();
        self.load_songs(
            key,
            mode < 2,
            "Nothing to play.",
            "Could not play.",
            move |a, v, src| play(a, v, src, ctx),
        )
    }
}
