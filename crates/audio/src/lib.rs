use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{Sender, channel};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use reqwest::{Client, Url};
use symphonia::core::formats::FormatReader;
use symphonia::core::units::TimeBase;
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::{oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};

mod decoder;
mod engine;
mod flac;
mod mixer;
mod net;
mod ogg;
mod output;
mod preload;
mod shared;
mod source;

use {
    decoder::*, engine::*, flac::*, mixer::*, net::*, ogg::*, output::*, preload::*, shared::*,
    source::*,
};
pub use {mixer::render, net::net_error};

type Io = (Handle, Client);
type Res<T> = Result<T, Box<dyn Error>>;
type Events = UnboundedSender<(u64, Event)>;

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
    let mut counts = std::collections::HashMap::new();
    cpal::default_host()
        .output_devices()
        .map_err(|e| e.to_string())?
        .map(|device| {
            let id = device.id().map_err(|e| e.to_string())?;
            let name = device.to_string();
            let count = counts.entry(name.clone());
            let name = match count.and_modify(|n| *n += 1).or_insert(1) {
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
    commands: Sender<Command>,
    shared: Arc<Shared>,
    engine: Thread,
    turns: watch::Sender<Turn>,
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
        let (commands, command_receiver) = channel();
        let (events, event_receiver) = unbounded_channel();
        let (turns, turn_receiver) = watch::channel(Turn::default());
        let shared = Arc::new(Shared::default());
        shared.volume.set(1.0);
        shared.next_event.store(NEVER, Relaxed);
        let (io, engine_shared) = ((rt, http), shared.clone());
        let engine = thread::spawn(move || {
            Engine::new(command_receiver, events, engine_shared, io, turn_receiver).run();
        });
        let player = Player {
            commands,
            shared,
            engine: engine.thread().clone(),
            turns,
        };
        (player, event_receiver)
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

    pub fn play(&self, track: Track, at: f32) {
        let at = at.max(0.0);
        let turn = self.next_play();
        self.shared.hold_pos(at);
        self.shared.paused.store(false, Relaxed);
        self.send(Command::Play { track, at, turn });
    }

    pub async fn shutdown(self) {
        let turns = self.turns.clone();
        drop(self);
        turns.closed().await;
    }

    pub fn plays(&self) -> u64 {
        self.turns.borrow().play
    }

    pub fn warm(&self, track: Track, at: f32) {
        self.send(Command::Warm(track, at.max(0.0)));
    }

    pub fn queue_next(&self, track: Option<Track>) {
        self.send(Command::Next(track));
    }

    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Relaxed);
        self.engine.unpark();
    }

    pub fn seek(&self, secs: f32) {
        let secs = secs.max(0.0);
        self.turns.send_modify(|turn| turn.seek += 1);
        self.shared.hold_pos(secs);
        let turn = *self.turns.borrow();
        self.send(Command::Seek(secs, turn));
    }

    pub fn stop(&self) {
        self.next_play();
        self.send(Command::Stop);
    }

    pub fn set_gain(&self, gain: f32) {
        self.send(Command::Gain(gain));
    }

    pub fn set_device(&self, id: &str) {
        self.send(Command::Device(id.to_string()));
    }

    pub fn set_volume(&self, volume: f32) {
        self.shared.volume.set(volume.clamp(0.0, 1.0));
    }

    pub fn set_crossfade(&self, secs: f32) {
        self.shared.crossfade.set(secs.max(0.0));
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
