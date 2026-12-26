use std::time::Duration;

use crate::api::Song;
use crate::app::{Message, task};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::MediaControls;

pub type Clock = Box<dyn Fn() -> f32 + Send>;
pub type Meta<'a> = (Option<&'a Song>, Option<&'a str>);
pub type Playback = (Option<bool>, Clock, bool);
pub type Tx = tokio::sync::mpsc::UnboundedSender<Message>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn duration(song: Option<&Song>) -> Option<Duration> {
    let d = Duration::try_from_secs_f32(song?.duration).ok()?;
    (!d.is_zero()).then_some(d)
}

fn set_playing(on: bool) -> Message {
    task(move |a| {
        (a.playing != on)
            .then(|| a.handle(Message::Toggle))
            .flatten()
    })
}

fn seek_by(delta: f32) -> Message {
    task(move |a| a.handle(Message::Seek(a.pos() + delta)))
}

#[cfg(not(target_os = "linux"))]
pub struct MediaControls(souvlaki::MediaControls);

#[cfg(not(target_os = "linux"))]
impl MediaControls {
    pub fn spawn(hwnd: isize, tx: Tx) -> Result<Self, String> {
        use souvlaki::{MediaControlEvent as E, PlatformConfig, SeekDirection};
        let config = PlatformConfig {
            display_name: "navify",
            dbus_name: "navify",
            hwnd: (hwnd != 0).then_some(hwnd as *mut std::ffi::c_void),
        };
        let mut controls = souvlaki::MediaControls::new(config).map_err(err)?;
        let send = move |event| {
            let sign = |d| crate::theme::either(matches!(d, SeekDirection::Forward), 1.0, -1.0);
            let msg = match event {
                E::Toggle => Message::Toggle,
                E::Play => set_playing(true),
                E::Pause | E::Stop => set_playing(false),
                E::Next => Message::Next(true),
                E::Previous => Message::Prev,
                E::Seek(d) => Message::Step(false, sign(d)),
                E::SeekBy(d, t) => seek_by(sign(d) * t.as_secs_f32()),
                E::SetPosition(p) => Message::Seek(p.0.as_secs_f32()),
                E::SetVolume(v) if v.is_finite() => Message::Volume(v.clamp(0.0, 1.0) as f32),
                E::Quit => Message::Close,
                E::Raise => Message::ShowWindow,
                _ => return,
            };
            drop(tx.send(msg));
        };
        controls.attach(send).map_err(err)?;
        Ok(Self(controls))
    }

    pub fn stopped(&self) -> bool {
        false
    }

    pub fn update(
        &mut self,
        meta: Option<Meta<'_>>,
        playback: Option<Playback>,
        _: (f64, [bool; 4]),
    ) -> Result<(), String> {
        use souvlaki::{MediaMetadata, MediaPlayback, MediaPosition};
        if let Some((song, cover_url)) = meta {
            let text = |f: fn(&Song) -> &str| Some(song.map_or("", f));
            let data = MediaMetadata {
                title: text(|s| &s.title),
                album: text(|s| &s.album),
                artist: text(|s| &s.artist),
                cover_url,
                duration: duration(song),
            };
            self.0.set_metadata(data).map_err(err)?;
        }
        if let Some((playing, clock, _)) = playback {
            let pos = Duration::try_from_secs_f32(clock().max(0.0)).unwrap_or(Duration::MAX);
            let progress = Some(MediaPosition(pos));
            let state = match playing {
                None => MediaPlayback::Stopped,
                Some(true) => MediaPlayback::Playing { progress },
                Some(false) => MediaPlayback::Paused { progress },
            };
            self.0.set_playback(state).map_err(err)?;
        }
        Ok(())
    }
}
