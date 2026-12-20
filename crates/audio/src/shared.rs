use super::*;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64};

pub const NEVER: u64 = u64::MAX;

#[derive(Default)]
pub struct AtomicF32(AtomicU32);

impl AtomicF32 {
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Relaxed))
    }

    pub fn set(&self, value: f32) {
        self.0.store(value.to_bits(), Relaxed);
    }
}

#[derive(Default)]
pub struct Shared {
    pub volume: AtomicF32,
    pub crossfade: AtomicF32,
    pub pos: AtomicF32,
    pub pos_base: AtomicU64,
    pub paused: AtomicBool,
    pub suspending: AtomicBool,
    pub broken: AtomicBool,
    pub rate: AtomicU32,
    pub heard: AtomicU64,
    pub read: AtomicU64,
    pub lag: AtomicU64,
    pub flush_to: AtomicU64,
    pub next_event: AtomicU64,
    pub handled_play: AtomicU64,
}

impl Shared {
    pub fn now(&self) -> f32 {
        self.pos_at(self.heard.load(Relaxed), self.rate.load(Relaxed).max(1))
    }

    pub fn pos_at(&self, samples: u64, rate: u32) -> f32 {
        let ahead = samples.saturating_sub(self.pos_base.load(Relaxed));
        self.pos.get() + ahead as f32 / 2.0 / rate as f32
    }

    pub fn set_pos(&self, secs: f32, base: u64) {
        self.pos_base.store(base, Relaxed);
        self.pos.set(secs);
    }

    pub fn hold_pos(&self, secs: f32) {
        self.set_pos(secs, NEVER);
    }
}
