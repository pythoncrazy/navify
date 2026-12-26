use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use reqwest::{Client, Url};
use std::io::{ErrorKind, Seek, SeekFrom};
use std::mem::{replace, take};
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::mpsc::{Sender, channel};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};
use std::{
    collections::VecDeque,
    error::Error,
    ops::Range,
    sync::{Arc, Mutex},
};
use symphonia::core::units::{TimeBase, Timestamp};
use symphonia::core::{formats::FormatReader, packet::Packet};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};

mod decoder;
mod engine;
mod flac;
mod mixer;
mod net;
mod ogg;
mod output;
mod preload;
mod source;

use {decoder::*, engine::*, flac::*, mixer::*, net::*, ogg::*, output::*, preload::*, source::*};
pub use {mixer::render, net::net_error};

type Io = (Handle, Client);
type Res<T> = Result<T, Box<dyn Error>>;
type Events = UnboundedSender<(u64, Event)>;
const NEVER: u64 = u64::MAX;

pub(crate) fn clean(v: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v.clamp(lo, hi)
    } else {
        fallback
    }
}

pub(crate) fn clean_secs(secs: f32) -> f32 {
    clean(secs, 0.0, f32::MAX, 0.0)
}

pub(crate) fn clean_gain(gain: f32) -> f32 {
    clean(gain, 0.0, 100.0, 1.0)
}

#[inline(always)]
pub(crate) fn apply_gain(buf: &mut [f32], level: &mut f32, target: f32, ramp: f32) {
    if (target - *level).abs() < 1e-6 {
        *level = target;
        if target == 0.0 {
            buf.fill(0.0);
        } else if (target - 1.0).abs() >= 1e-6 {
            buf.iter_mut().for_each(|v| *v *= target);
        }
    } else {
        for frame in buf.as_chunks_mut::<2>().0 {
            *level += (target - *level) * ramp;
            *frame = frame.map(|v| v * *level);
        }
    }
}

#[derive(Default)]
struct AtomicF32(AtomicU32);

impl AtomicF32 {
    fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Relaxed))
    }
    fn set(&self, value: f32) {
        self.0.store(value.to_bits(), Relaxed);
    }
}

#[derive(Default)]
struct Shared {
    volume: AtomicF32,
    crossfade: AtomicF32,
    pos: Mutex<(f32, u64)>,
    paused: AtomicBool,
    suspending: AtomicBool,
    broken: AtomicBool,
    rate: AtomicU32,
    heard: AtomicU64,
    read: AtomicU64,
    lag: AtomicU64,
    flush_to: AtomicU64,
    next_event: AtomicU64,
    handled_play: AtomicU64,
}

impl Shared {
    fn pos(&self) -> f32 {
        self.pos.lock().expect("pos").0
    }
    fn now(&self) -> f32 {
        self.pos_at(self.heard.load(Relaxed), self.rate.load(Relaxed))
    }
    fn pos_at(&self, samples: u64, rate: u32) -> f32 {
        let (pos, base) = *self.pos.lock().expect("pos");
        pos + samples.saturating_sub(base) as f32 / 2.0 / rate.max(1) as f32
    }
    fn set_pos(&self, secs: f32, base: u64) {
        *self.pos.lock().expect("pos") = (secs, base);
    }
    fn hold_pos(&self, secs: f32) {
        self.set_pos(secs, NEVER);
    }
}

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

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Started(String),
    Ended,
    Error(String),
    Failed(String, String),
}

pub fn devices() -> Result<Vec<(String, String)>, String> {
    let (mut counts, mut out) = (std::collections::HashMap::new(), Vec::new());
    let host = cpal::default_host();
    for d in host.output_devices().map_err(|e| e.to_string())? {
        let (id, mut name) = (d.id().map_err(|e| e.to_string())?, d.to_string());
        let n = counts.entry(name.clone()).or_insert(0);
        *n += 1;
        if *n > 1 {
            name = format!("{name} ({n})");
        }
        out.push((id.to_string(), name));
    }
    Ok(out)
}

pub fn trim() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::malloc_trim(0);
    }
}

pub struct Player {
    commands: Sender<Command>,
    shared: Arc<Shared>,
    engine: Thread,
    turns: watch::Sender<Turn>,
    started: watch::Receiver<(u64, bool)>,
}

impl Drop for Player {
    fn drop(&mut self) {
        self.next_play();
        let _ = self.commands.send(Command::Quit);
        self.engine.unpark();
    }
}

impl Player {
    pub fn new(rt: Handle, http: Client) -> (Player, UnboundedReceiver<(u64, Event)>) {
        let ((commands, rx), (events, event_rx)) = (channel(), unbounded_channel());
        let (turns, turn_rx) = watch::channel(Turn::default());
        let (started, started_rx) = watch::channel((0, false));
        let shared = Arc::new(Shared::default());
        shared.volume.set(1.0);
        shared.next_event.store(NEVER, Relaxed);
        let s = shared.clone();
        let engine = thread::spawn(move || {
            let (turn, device, mixer, paused, marks) = Default::default();
            Engine {
                commands: rx,
                events,
                shared: s,
                io: (rt, http),
                turns: turn_rx,
                started,
                turn,
                device,
                mixer,
                paused,
                marks,
            }
            .run()
        });
        let player = Player {
            commands,
            shared,
            engine: engine.thread().clone(),
            turns,
            started: started_rx,
        };
        (player, event_rx)
    }

    fn next_play(&self) -> Turn {
        let play = self.plays() + 1;
        self.turns.send_replace(Turn { play, seek: 0 });
        Turn { play, seek: 0 }
    }
    fn send(&self, command: Command) {
        self.commands.send(command).expect("the audio engine runs");
        self.engine.unpark();
    }
    pub fn play(&self, mut track: Track, at: f32) {
        track.gain = clean_gain(track.gain);
        let (at, turn) = (clean_secs(at), self.next_play());
        self.shared.hold_pos(at);
        self.shared.paused.store(false, Relaxed);
        self.send(Command::Play { track, at, turn });
    }
    pub async fn shutdown(self) {
        let turns = self.turns.clone();
        drop(self);
        turns.closed().await;
    }
    pub fn seek(&self, secs: f32) {
        let secs = clean_secs(secs);
        self.turns.send_modify(|turn| turn.seek += 1);
        self.shared.hold_pos(secs);
        self.send(Command::Seek(secs, *self.turns.borrow()));
    }

    pub fn plays(&self) -> u64 {
        self.turns.borrow().play
    }
    pub fn started(&self) -> bool {
        *self.started.borrow() == (self.plays(), true)
    }
    pub fn wait_started(&self) -> impl Future<Output = bool> + Send + 'static {
        let (play, mut started, mut turns) =
            (self.plays(), self.started.clone(), self.turns.subscribe());
        async move {
            tokio::select! {
                biased;
                res = started.wait_for(|&(p, _)| p >= play) => res.is_ok_and(|g| *g == (play, true)),
                _ = turns.wait_for(|t| t.play > play) => false,
            }
        }
    }
    pub fn warm(&self, mut track: Track, at: f32) {
        track.gain = clean_gain(track.gain);
        self.send(Command::Warm(track, clean_secs(at)));
    }
    pub fn queue_next(&self, track: Option<Track>) {
        let track = track.map(|mut t| {
            t.gain = clean_gain(t.gain);
            t
        });
        self.send(Command::Next(track));
    }
    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Relaxed);
        self.engine.unpark();
    }
    pub fn stop(&self) {
        self.next_play();
        self.send(Command::Stop);
    }
    pub fn set_gain(&self, gain: f32) {
        self.send(Command::Gain(clean_gain(gain)));
    }
    pub fn set_device(&self, id: &str) {
        self.send(Command::Device(id.to_string()));
    }
    pub fn set_volume(&self, volume: f32) {
        self.shared.volume.set(clean(volume, 0.0, 1.0, 0.0));
    }
    pub fn set_crossfade(&self, secs: f32) {
        self.shared.crossfade.set(clean_secs(secs));
    }
    pub fn position(&self) -> f32 {
        self.shared.now()
    }
    pub fn clock(&self) -> impl Fn() -> f32 + use<> {
        let shared = self.shared.clone();
        move || shared.now()
    }
}

#[cfg(test)]
mod tests;
