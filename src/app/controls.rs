use std::path::PathBuf;

use super::*;

#[derive(Default)]
pub(super) struct OsMedia {
    song: String,
    playing: bool,
    pub(super) art: Option<String>,
    controls: Option<(f64, [bool; 4])>,
    pub(super) moved: bool,
}

fn disk_cover(s: &Session, id: &str, size: u32) -> Option<PathBuf> {
    let mut files = (!id.is_empty()).then(|| larger_first(size).map(|px| s.cover_file(id, px)))?;
    files.find(|p| p.metadata().is_ok_and(|m| m.is_file() && m.len() > 0))
}

impl App {
    pub(super) fn media_init(&mut self, hwnd: isize) -> Effect {
        match media::MediaControls::spawn(hwnd, CH.0.clone()) {
            Ok(controls) => (self.media, self.os) = (Some(controls), Default::default()),
            Err(e) => return Some(self.toast(&format!("Media controls are not available. {e}"))),
        }
        None
    }

    pub(super) fn update_media(&mut self, had_art: bool) -> Effect {
        let moved = std::mem::take(&mut self.os.moved);
        self.media.as_ref()?;
        let song = self.current_song();
        let id = song.map_or("", |s| &*s.id);
        let (new_song, new_art) = (id != self.os.song, had_art != self.os.art.is_some());
        let new_state = new_song || moved || self.playing != self.os.playing;
        let volume = f64::from(either(self.muted, 0.0, self.cfg.settings.volume));
        let seek = song.is_some_and(|s| s.url.is_empty() && s.duration > 0.0);
        let back = seek || song.is_some() && self.queue.index > 0;
        let can = [song.is_some(), seek, self.next_index(true).is_some(), back];
        let controls = (volume, can);
        (new_state || new_art || self.os.controls != Some(controls)).then_some(())?;
        let art = new_song.then(|| self.media_art()).flatten();
        if new_song {
            (self.os.song, self.os.art) = (id.to_string(), None);
        }
        (self.os.playing, self.os.controls) = (self.playing, Some(controls));
        let song = self.queue.song(self.queue.index);
        let meta = (new_song || new_art).then_some((song, self.os.art.as_deref()));
        let playback =
            (new_state || new_art).then(|| (song.map(|_| self.playing), self.clock(None), moved));
        let media = self.media.as_mut().expect("active media controls");
        if let Err(e) = media.update(meta, playback, controls) {
            self.media.take_if(|m| m.stopped());
            let note = format!("Could not update the media controls. {e}");
            return batch![art, self.toast(&note)];
        }
        art
    }

    pub(super) fn media_art(&self) -> Effect {
        let (song, s) = self.current_song().zip(self.session.clone())?;
        let key = Some(self.cover_key(&song.cover).to_owned()).filter(|k| !k.is_empty())?;
        let (id, size) = (key.clone(), self.bucket(MEDIA_ART));
        let find = move || {
            let file = disk_cover(&s, &id, size)?;
            match cfg!(target_os = "linux") {
                true => reqwest::Url::from_file_path(file).ok().map(String::from),
                false => Some(format!("file://{}", file.display())),
            }
        };
        self.perform(off(find), move |a, url| {
            let song = a.current_song();
            if song.is_some_and(|s| a.cover_key(&s.cover) == key) && a.os.art.is_none() {
                a.os.art = url;
            }
            None
        })
    }

    pub(super) fn notify(&self, song: Song) -> Task<Message> {
        static LATEST: AtomicU32 = AtomicU32::new(0);
        static SHOWN: Mutex<String> = Mutex::new(String::new());
        let seq = LATEST.fetch_add(1, Relaxed) + 1;
        #[cfg(all(unix, not(target_os = "macos")))]
        let cover = self
            .session
            .clone()
            .map(|s| (s, self.cover_key(&song.cover).to_owned()));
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
                static MARKUP: OnceLock<bool> = OnceLock::new();
                if let Some(file) = cover.and_then(|(s, id)| disk_cover(&s, &id, SIZES[0])) {
                    note.image_path(&file.to_string_lossy());
                }
                let markup = match MARKUP.get().copied() {
                    Some(v) => v,
                    None => {
                        let abilities =
                            notify_rust::get_capabilities().map_err(|e| e.to_string())?;
                        let has = abilities.iter().any(|name| name == "body-markup");
                        *MARKUP.get_or_init(|| has)
                    }
                };
                if markup {
                    let body = body.replace('&', "&amp;").replace('<', "&lt;");
                    note.body(&body.replace('>', "&gt;"));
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
