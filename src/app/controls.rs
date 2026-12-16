use super::*;
use media::{MediaControlEvent, MediaPlayback};

#[derive(Default)]
pub(super) struct OsMedia {
    song: String,
    playing: bool,
    pub(super) art: Option<String>,
    controls: Option<(f64, [bool; 3])>,
    pub(super) moved: bool,
}

impl App {
    pub(super) fn media_init(&mut self, hwnd: isize) -> Task<Message> {
        let config = media::PlatformConfig {
            display_name: "navify",
            dbus_name: "navify",
            hwnd: (hwnd != 0).then_some(hwnd as *mut std::ffi::c_void),
        };
        let tx = CH.0.clone();
        let send = move |event: MediaControlEvent| {
            drop(tx.send(task(move |a| a.media_event(event.clone()))));
        };
        let controls = media::MediaControls::new(config);
        match controls.and_then(|mut c| c.attach(send).map(|()| c)) {
            Ok(controls) => {
                (self.media, self.os) = (Some(controls), Default::default());
                Task::none()
            }
            Err(e) => self.toast(&format!("Media controls are not available. {e:?}")),
        }
    }

    fn media_event(&mut self, event: MediaControlEvent) -> Task<Message> {
        use media::{MediaControlEvent as E, SeekDirection};
        let sign = |direction| match direction {
            SeekDirection::Forward => 1.0,
            SeekDirection::Backward => -1.0,
        };
        let message = match event {
            E::Toggle => Message::Toggle,
            E::Play if !self.playing => Message::Toggle,
            E::Pause | E::Stop if self.playing => Message::Toggle,
            E::Next => Message::Next(true),
            E::Previous => Message::Prev,
            E::Seek(direction) => Message::Step(false, sign(direction)),
            E::SeekBy(direction, time) => {
                let position = self.pos() + sign(direction) * time.as_secs_f32();
                Message::Seek(position.max(0.0))
            }
            E::SetPosition(position) => Message::Seek(position.0.as_secs_f32()),
            E::SetVolume(volume) if volume.is_finite() => {
                Message::Vol(volume.clamp(0.0, 1.0) as f32)
            }
            E::Quit => Message::Close,
            E::Raise => Message::ShowWindow,
            _ => return Task::none(),
        };
        self.update(message)
    }

    pub(super) fn update_media(&mut self, had_art: bool) -> Option<Task<Message>> {
        const LINUX: bool = cfg!(target_os = "linux");
        let moved = std::mem::take(&mut self.os.moved);
        let song = self.current_song();
        let id = song.map_or("", |s| &*s.id);
        let new_song = id != self.os.song;
        let new_art = had_art != self.os.art.is_some();
        let new_state = new_song || moved || self.playing != self.os.playing;
        let volume = f64::from(if self.muted { 0.0 } else { self.volume });
        let can_seek = song.is_some_and(|s| s.url.is_empty() && s.duration > 0.0);
        let can = [song.is_some(), can_seek, self.next_index(true).is_some()];
        let controls =
            Some((volume, can)).filter(|c| LINUX && self.os.controls.as_ref() != Some(c));
        if self.media.is_none() || !new_state && !new_art && controls.is_none() {
            return None;
        }
        let art = new_song.then(|| self.media_art());
        let position = Duration::from_secs_f32(self.pos().max(0.0));
        let progress = Some(media::MediaPosition(position));
        let state = match song {
            None => MediaPlayback::Stopped,
            Some(_) if self.playing => MediaPlayback::Playing { progress },
            Some(_) => MediaPlayback::Paused { progress },
        };
        let metadata = !LINUX || new_song || new_art;
        let song = song.filter(|_| metadata).cloned();
        if new_song {
            (self.os.song, self.os.art) = (id.to_string(), None);
        }
        self.os.playing = self.playing;
        self.os.controls = controls.or(self.os.controls);
        #[cfg(target_os = "linux")]
        let clock = self.clock(None);
        let media = self.media.as_mut().expect("active media controls");
        let send = || {
            #[cfg(target_os = "linux")]
            if let Some((volume, can)) = controls {
                media.set_controls(volume, can)?;
            }
            if metadata {
                let song = song.as_ref();
                let duration = song.map(|s| s.duration).filter(|&secs| secs > 0.0);
                media.set_metadata(media::MediaMetadata {
                    #[cfg(target_os = "linux")]
                    id: song.map(|s| &*s.id),
                    title: song.map(|s| &*s.title),
                    album: song.map(|s| &*s.album),
                    artist: song.map(|s| &*s.artist),
                    cover_url: self.os.art.as_deref(),
                    duration: duration.map(Duration::from_secs_f32),
                })?;
            }
            if new_state || !LINUX {
                #[cfg(target_os = "linux")]
                media.set_clock(clock, moved)?;
                media.set_playback(state)?;
            }
            Ok::<_, media::Error>(())
        };
        let Err(e) = send() else {
            return art;
        };
        if LINUX {
            self.media = None;
        }
        let note = self.toast(&format!("Could not update the media controls. {e:?}"));
        Some(Task::batch(art.into_iter().chain([note])))
    }

    pub(super) fn media_art(&self) -> Task<Message> {
        let Some((song, s)) = self.current_song().zip(self.session.clone()) else {
            return Task::none();
        };
        let key = self.cover_key(&song.cover).to_owned();
        if key.is_empty() {
            return Task::none();
        }
        let (id, size) = (key.clone(), self.bucket(MEDIA_ART));
        let find = move || {
            let file = larger_first(size)
                .map(|size| s.cover_file(&id, size))
                .find(|p| p.metadata().is_ok_and(|m| m.is_file() && m.len() > 0))?;
            match cfg!(target_os = "linux") {
                true => reqwest::Url::from_file_path(file).ok().map(String::from),
                false => Some(format!("file://{}", file.display())),
            }
        };
        let set = move |a: &mut App, url| {
            let song = a.current_song();
            let same = song.is_some_and(|s| a.cover_key(&s.cover) == key);
            if same && a.os.art.is_none() {
                a.os.art = url;
            }
            Task::none()
        };
        self.ask(|_| off(find), set)
    }

    pub(super) fn notify(&self, song: Song) -> Task<Message> {
        static LATEST: AtomicU32 = AtomicU32::new(0);
        static TURN: Mutex<()> = Mutex::new(());
        let seq = LATEST.fetch_add(1, Relaxed) + 1;
        #[cfg(all(unix, not(target_os = "macos")))]
        let covers = self
            .session
            .as_ref()
            .map(|s| SIZES.map(|size| s.cover_file(self.cover_key(&song.cover), size)));
        let show = move || {
            let _turn = TURN.lock().expect("the notification lock");
            if LATEST.load(Relaxed) != seq {
                return Ok(());
            }
            let mut lines = vec![&*song.artist, &*song.album];
            lines.retain(|text| !text.is_empty());
            let body = lines.join(crate::pages::DOT);
            let mut note = notify_rust::Notification::new();
            note.appname("Navify")
                .summary(&song.title)
                .body(&body)
                .icon("navify");
            #[cfg(all(unix, not(target_os = "macos")))]
            {
                static ID: AtomicU32 = AtomicU32::new(0);
                if let Some(cover) = covers.iter().flatten().find(|file| file.exists()) {
                    note.image_path(&cover.to_string_lossy());
                }
                let abilities = notify_rust::get_capabilities().map_err(|e| e.to_string())?;
                if abilities.iter().any(|name| name == "body-markup") {
                    let body = body.replace('&', "&amp;");
                    note.body(&body.replace('<', "&lt;").replace('>', "&gt;"));
                }
                let shown = note.id(ID.load(Relaxed)).show();
                ID.store(shown.map_err(|e| e.to_string())?.id(), Relaxed);
                Ok::<_, String>(())
            }
            #[cfg(not(all(unix, not(target_os = "macos"))))]
            note.show().map(drop).map_err(|e| e.to_string())
        };
        blocking("Could not show a notification. ", show)
    }
}
