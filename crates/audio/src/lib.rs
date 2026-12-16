use std::cell::RefCell;
use std::collections::VecDeque;
use std::error::Error;
use std::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_2};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

use cpal::Stream;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use reqwest::header::{CONNECTION, CONTENT_RANGE, RANGE};
use reqwest::{Client, Response, Url, Version};
use rtrb::{Producer, RingBuffer};
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{
    Async, FixedAsync, Indexing, Resampler, SincInterpolationParameters, SincInterpolationType,
    WindowFunction,
};
use rusty_opus::OpusDecoder;
use symphonia::core::audio::Channels;
use symphonia::core::codecs::audio::well_known::{
    CODEC_ID_AAC, CODEC_ID_MP3, CODEC_ID_OPUS, CODEC_ID_VORBIS,
};
use symphonia::core::errors::{Error as SymError, SeekErrorKind};
use symphonia::core::formats::{FormatReader, SeekMode, SeekTo, TrackType, probe::Hint};
use symphonia::core::io::{MediaSource, MediaSourceStream, ReadBytes, SeekBuffered};
use symphonia::core::packet::Packet;
use symphonia::core::units::{Time, TimeBase};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::{Notify, oneshot, watch};
use tokio::task::JoinSet;

mod engine;
mod mixer;
mod net;
mod source;

pub use mixer::render;
use {engine::*, mixer::*, net::*, source::*};

type Io = (Handle, Client);

type Res<T> = Result<T, Box<dyn Error>>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    pub id: String,
    pub url: String,
    pub gain: f32,
    pub transcoded: bool,
    pub duration: f32,
    pub rate: u32,
    pub kbps: u32,
}

impl Track {
    fn net(&self) -> Arc<Net> {
        Net::new(match self.kbps {
            0 => IDLE,
            k => (u64::from(k) * 500).clamp(64 << 10, IDLE),
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Started(String),
    Ended,
    Error(String),
}

pub fn devices() -> Result<Vec<(String, String)>, String> {
    let mut seen = std::collections::HashMap::new();
    cpal::default_host()
        .output_devices()
        .map_err(|e| e.to_string())?
        .map(|d| {
            let (id, name) = (d.id().map_err(|e| e.to_string())?, d.to_string());
            let n = seen.entry(name.clone()).or_insert(0);
            *n += 1;
            let name = match *n {
                1 => name,
                n => format!("{name} ({n})"),
            };
            Ok((id.to_string(), name))
        })
        .collect()
}

pub fn trim() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::malloc_trim(0);
    }
}

pub struct Player {
    tx: Sender<Cmd>,
    sh: Arc<Shared>,
    th: Thread,
    stop: watch::Sender<[u64; 2]>,
    done: Option<oneshot::Receiver<()>>,
}

impl Drop for Player {
    fn drop(&mut self) {
        self.turn();
        let _ = self.tx.send(Cmd::Quit);
        self.th.unpark();
    }
}

impl Player {
    pub fn new(rt: Handle, http: Client) -> (Player, UnboundedReceiver<(u64, Event)>) {
        let (tx, rx) = channel();
        let (etx, erx) = unbounded_channel();
        let sh = Arc::new(Shared::default());
        sh.volume.store(1f32.to_bits(), Relaxed);
        sh.mark.store(u64::MAX, Relaxed);
        let esh = sh.clone();
        let (finished, done) = oneshot::channel();
        let (stop, turns) = watch::channel([0; 2]);
        let th = thread::spawn(move || {
            engine(rx, etx, esh, (rt, http), turns);
            let _ = finished.send(());
        });
        let th = th.thread().clone();
        (
            Player {
                tx,
                sh,
                th,
                stop,
                done: Some(done),
            },
            erx,
        )
    }

    fn turn(&self) -> [u64; 2] {
        let to = [self.sh.plays.fetch_add(1, Relaxed) + 1, 0];
        self.stop.send_replace(to);
        to
    }

    fn send(&self, cmd: Cmd) {
        self.tx.send(cmd).expect("audio engine is running");
        self.th.unpark();
    }

    pub fn play(&self, track: Track, at: f32) {
        self.sh.set_pos(at.max(0.0), u64::MAX);
        self.sh.paused.store(false, Relaxed);
        let to = self.turn();
        self.send(Cmd::Play(track, at.max(0.0), to));
    }

    pub async fn shutdown(mut self) {
        let done = self.done.take().expect("one shutdown");
        drop(self);
        done.await.expect("the audio engine stops");
    }

    pub fn plays(&self) -> u64 {
        self.sh.plays.load(Relaxed)
    }

    pub fn warm(&self, track: Track, at: f32) {
        self.send(Cmd::Warm(track, at.max(0.0)));
    }

    pub fn queue_next(&self, track: Option<Track>) {
        self.send(Cmd::Next(track));
    }

    pub fn set_paused(&self, paused: bool) {
        self.sh.paused.store(paused, Relaxed);
        self.th.unpark();
    }

    pub fn seek(&self, secs: f32) {
        self.sh.set_pos(secs.max(0.0), u64::MAX);
        self.stop.send_modify(|to| to[1] += 1);
        let to = *self.stop.borrow();
        self.send(Cmd::Seek(secs.max(0.0), to));
    }

    pub fn stop(&self) {
        self.turn();
        self.send(Cmd::Stop);
    }

    pub fn set_gain(&self, gain: f32) {
        self.send(Cmd::Gain(gain));
    }

    pub fn set_device(&self, id: &str) {
        self.send(Cmd::Device(id.to_string()));
    }

    pub fn set_volume(&self, v: f32) {
        self.sh.volume.store(v.clamp(0.0, 1.0).to_bits(), Relaxed);
    }

    pub fn set_crossfade(&self, secs: f32) {
        self.sh.crossfade.store(secs.max(0.0).to_bits(), Relaxed);
    }

    pub fn position(&self) -> f32 {
        self.sh.now()
    }

    pub fn clock(&self) -> impl Fn() -> f32 + use<> {
        let sh = self.sh.clone();
        move || sh.now()
    }
}

#[cfg(test)]
mod tests;
