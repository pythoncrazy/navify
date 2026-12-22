use super::*;
use media::{MediaControlEvent, MediaPlayback};

#[derive(Default)]
pub(super) struct OsMedia {
    song: String,
    playing: bool,
    pub(super) art: Option<String>,
    controls: Option<(f64, [bool; 4])>,
    pub(super) moved: bool,
}

impl App {
    pub(super) fn media_init(&mut self, hwnd: isize) -> Effect {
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
            Ok(controls) => (self.media, self.os) = (Some(controls), Default::default()),
            Err(e) => return Some(self.toast(&format!("Media controls are not available. {e}"))),
        }
        None
    }

    fn media_event(&mut self, event: MediaControlEvent) -> Effect {
        use media::{MediaControlEvent as E, SeekDirection};
        let sign = |direction| either(matches!(direction, SeekDirection::Forward), 1.0, -1.0);
        let message = match event {
            E::Toggle => Message::Toggle,
            E::Play if !self.playing => Message::Toggle,
            E::Pause | E::Stop if self.playing => Message::Toggle,
            E::Next => Message::Next(true),
            E::Previous => Message::Prev,
            E::Seek(direction) => Message::Step(false, sign(direction)),
            E::SeekBy(way, time) => Message::Seek(self.pos() + sign(way) * time.as_secs_f32()),
            E::SetPosition(position) => Message::Seek(position.0.as_secs_f32()),
            E::SetVolume(v) if v.is_finite() => Message::Volume(v.clamp(0.0, 1.0) as f32),
            E::Quit => Message::Close,
            E::Raise => Message::ShowWindow,
            _ => return None,
        };
        self.handle(message)
    }

    pub(super) fn update_media(&mut self, had_art: bool) -> Effect {
        const LINUX: bool = cfg!(target_os = "linux");
        let moved = std::mem::take(&mut self.os.moved);
        let song = self.current_song();
        let id = song.map_or("", |s| &*s.id);
        let new_song = id != self.os.song;
        let new_art = had_art != self.os.art.is_some();
        let new_state = new_song || moved || self.playing != self.os.playing;
        let volume = f64::from(if self.muted { 0.0 } else { self.volume });
        let can_seek = song.is_some_and(|s| s.url.is_empty() && s.duration > 0.0);
        let next = self.next_index(true).is_some();
        let back = can_seek || song.is_some() && self.queue.index > 0;
        let can = [song.is_some(), can_seek, next, back];
        let new_controls = LINUX && self.os.controls != Some((volume, can));
        if self.media.is_none() || !(new_state || new_art || new_controls) {
            return None;
        }
        let art = new_song.then(|| self.media_art()).flatten();
        let position = Duration::try_from_secs_f32(self.pos().max(0.0)).unwrap_or(Duration::MAX);
        let progress = Some(media::MediaPosition(position));
        let state = match song {
            None => MediaPlayback::Stopped,
            Some(_) if self.playing => MediaPlayback::Playing { progress },
            Some(_) => MediaPlayback::Paused { progress },
        };
        let metadata = new_song || new_art;
        let song = song.filter(|_| metadata).cloned();
        if new_song {
            (self.os.song, self.os.art) = (id.to_string(), None);
        }
        self.os.playing = self.playing;
        self.os.controls = LINUX.then_some((volume, can));
        #[cfg(target_os = "linux")]
        let clock = self.clock(None);
        let media = self.media.as_mut().expect("active media controls");
        let send = || {
            #[cfg(target_os = "linux")]
            if new_controls {
                media.set_controls(volume, can)?;
            }
            if metadata {
                let song = song.as_ref();
                let duration = song.map(|s| Duration::try_from_secs_f32(s.duration));
                let duration = duration.and_then(Result::ok).filter(|d| !d.is_zero());
                let text = |field: fn(&Song) -> &str| song.map(field).or((!LINUX).then_some(""));
                media.set_metadata(media::MediaMetadata {
                    #[cfg(target_os = "linux")]
                    id: song.map(|s| &*s.id),
                    title: text(|s| &s.title),
                    album: text(|s| &s.album),
                    artist: text(|s| &s.artist),
                    cover_url: self.os.art.as_deref(),
                    duration,
                })?;
            }
            if new_state || !LINUX {
                #[cfg(target_os = "linux")]
                media.set_clock(clock, moved)?;
                media.set_playback(state)?;
            }
            Ok::<_, media::Error>(())
        };
        let Err(e) = send() else { return art };
        self.media.take_if(|_| LINUX);
        let note = format!("Could not update the media controls. {e}");
        batch![art, self.toast(&note)]
    }

    pub(super) fn media_art(&self) -> Effect {
        let (song, s) = self.current_song().zip(self.session.clone())?;
        let key = self.cover_key(&song.cover).to_owned();
        if key.is_empty() {
            return None;
        }
        let (id, size) = (key.clone(), self.bucket(MEDIA_ART));
        let find = move || {
            let mut files = larger_first(size).map(|size| s.cover_file(&id, size));
            let file = files.find(|p| p.metadata().is_ok_and(|m| m.is_file() && m.len() > 0))?;
            match cfg!(target_os = "linux") {
                true => reqwest::Url::from_file_path(file).ok().map(String::from),
                false => Some(format!("file://{}", file.display())),
            }
        };
        let set = move |a: &mut App, url| {
            let song = a.current_song();
            if song.is_some_and(|s| a.cover_key(&s.cover) == key) && a.os.art.is_none() {
                a.os.art = url;
            }
            None
        };
        self.ask(|_| off(find), set)
    }

    pub(super) fn notify(&self, song: Song) -> Task<Message> {
        static LATEST: AtomicU32 = AtomicU32::new(0);
        static SHOWN: Mutex<String> = Mutex::new(String::new());
        let seq = LATEST.fetch_add(1, Relaxed) + 1;
        #[cfg(all(unix, not(target_os = "macos")))]
        let covers = self
            .session
            .as_ref()
            .map(|s| SIZES.map(|size| s.cover_file(self.cover_key(&song.cover), size)));
        let show = move || {
            if LATEST.load(Relaxed) != seq {
                return Ok(());
            }
            let mut lines = vec![&*song.artist, &*song.album];
            lines.retain(|text| !text.is_empty());
            let body = lines.join(crate::pages::DOT);
            let mut note = notify_rust::Notification::new();
            note.appname("Navify").icon("navify");
            note.summary(&song.title).body(&body);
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
        blocking("Could not show a notification. ", move || {
            let mut shown = SHOWN.lock().expect("the notification lock");
            let error = show().err();
            let new = error.filter(|e| std::mem::replace(&mut *shown, e.clone()) != *e);
            new.map_or(Ok(()), Err)
        })
    }
}
