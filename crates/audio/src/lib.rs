use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{Sender, channel};
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use reqwest::{Client, Url};
use symphonia::core::formats::FormatReader;
use symphonia::core::units::TimeBase;
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinSet;

mod decoder;
mod engine;
mod mixer;
mod net;
mod output;
mod preload;
mod shared;
mod source;

pub use mixer::render;
use {decoder::*, engine::*, mixer::*, net::*, output::*, preload::*, shared::*, source::*};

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
}

pub fn devices() -> Result<Vec<(String, String)>, String> {
    let mut counts = std::collections::HashMap::new();
    cpal::default_host()
        .output_devices()
        .map_err(|e| e.to_string())?
        .map(|device| {
            let id = device.id().map_err(|e| e.to_string())?;
            let name = device.to_string();
            let count = counts.entry(name.clone()).or_insert(0);
            *count += 1;
            let name = match *count {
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
    done: Option<oneshot::Receiver<()>>,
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
        let (finished, done) = oneshot::channel();
        let shared = Arc::new(Shared::default());
        shared.volume.set(1.0);
        shared.next_event.store(NEVER, Relaxed);
        let engine_shared = shared.clone();
        let engine = thread::spawn(move || {
            let io = (rt, http);
            Engine::new(command_receiver, events, engine_shared, io, turn_receiver).run();
            let _ = finished.send(());
        });
        let player = Player {
            commands,
            shared,
            engine: engine.thread().clone(),
            turns,
            done: Some(done),
        };
        (player, event_receiver)
    }

    fn next_play(&self) -> Turn {
        let play = self.shared.plays.fetch_add(1, Relaxed) + 1;
        let turn = Turn { play, seek: 0 };
        self.turns.send_replace(turn);
        turn
    }

    fn send(&self, command: Command) {
        self.commands
            .send(command)
            .expect("audio engine is running");
        self.engine.unpark();
    }

    pub fn play(&self, track: Track, at: f32) {
        let at = at.max(0.0);
        self.shared.hold_pos(at);
        self.shared.paused.store(false, Relaxed);
        let turn = self.next_play();
        self.send(Command::Play { track, at, turn });
    }

    pub async fn shutdown(mut self) {
        let done = self.done.take().expect("one shutdown");
        drop(self);
        done.await.expect("the audio engine stops");
    }

    pub fn plays(&self) -> u64 {
        self.shared.plays.load(Relaxed)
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
        self.shared.hold_pos(secs);
        self.turns.send_modify(|turn| turn.seek += 1);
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
