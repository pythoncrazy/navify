use super::*;
use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, TryRecvError};

const CLOSE_AFTER: Duration = Duration::from_secs(30);
const KEEP_AWAKE: Duration = Duration::from_secs(3);
const WAKE_SECS: f64 = 0.5;
const WARM_DELAY: Duration = Duration::from_millis(80);

pub enum Command {
    Play { track: Track, at: f32, turn: Turn },
    Next(Option<Track>),
    Warm(Track, f32),
    Seek(f32, Turn),
    Gain(f32),
    Device(String),
    Stop,
    Quit,
}

struct Play {
    track: Track,
    at: f32,
    preload: Option<Preload>,
    open_source: Option<Source>,
}

#[derive(Default)]
struct Batch {
    play: Option<Play>,
    seek: Option<f32>,
    warm_rate: u32,
}

struct Mark {
    at: u64,
    pos: Option<f32>,
    event: Option<Event>,
}

#[derive(Default)]
struct Device {
    id: String,
    output: Option<Output>,
    wanted_rate: u32,
    warm_failed: bool,
    cleanup_due: bool,
    waking_since: Option<Instant>,
    quiet_at: Option<Instant>,
    idle_since: Option<Instant>,
    ran_until: Option<Instant>,
    pause_failed: Option<(u32, Instant)>,
}

pub struct Engine {
    commands: Receiver<Command>,
    events: Events,
    shared: Arc<Shared>,
    io: Io,
    turns: watch::Receiver<Turn>,
    turn: Turn,
    mixer: Mixer,
    device: Device,
    paused: bool,
    written: u64,
    marks: VecDeque<Mark>,
    rebase_pos: bool,
    resync_source: bool,
    chunk: Vec<f32>,
}

impl Engine {
    pub fn new(
        commands: Receiver<Command>,
        events: Events,
        shared: Arc<Shared>,
        io: Io,
        turns: watch::Receiver<Turn>,
    ) -> Engine {
        Engine {
            commands,
            events,
            shared,
            io,
            turns,
            turn: Turn::default(),
            mixer: Mixer::default(),
            device: Device::default(),
            paused: false,
            written: 0,
            marks: VecDeque::new(),
            rebase_pos: false,
            resync_source: false,
            chunk: vec![0.0; CHUNK * 2],
        }
    }

    pub fn run(mut self) {
        let rt = self.io.0.clone();
        let _runtime = rt.enter();
        while let Some(mut batch) = self.read_commands() {
            self.interrupt_after(self.turn);
            if let Some(secs) = batch.seek {
                self.seek(secs);
            }
            self.paused = self.shared.paused.load(Relaxed);
            let new_play = batch.play.is_some();
            if self.shared.broken.load(Relaxed) {
                self.device.output = None;
                (self.device.ran_until, self.device.waking_since) = (None, None);
                self.shared.broken.store(false, Relaxed);
                if !self.paused {
                    self.mixer.clear();
                    self.marks.clear();
                }
            }
            self.open_output(&mut batch, new_play);
            if let Some(play) = batch.play.take()
                && self.is_last_play()
            {
                self.start(play);
                self.open_output(&mut batch, new_play);
            }
            if !self.paused {
                if std::mem::take(&mut self.resync_source) {
                    let pos = self.shared.pos.get();
                    if self.mixer.latest().is_some_and(|s| s.pos() != pos) {
                        self.seek(pos);
                    }
                }
                self.write();
            }
            self.report();
            self.wait_for_work();
        }
    }

    fn is_last_play(&self) -> bool {
        self.shared.handled_play.load(Relaxed) == self.shared.plays.load(Relaxed)
    }

    fn emit(&self, event: Event) {
        if self.is_last_play() {
            let play = self.shared.handled_play.load(Relaxed);
            let _ = self.events.send((play, event));
        }
    }

    fn fail(&self, error: String) {
        self.emit(Event::Error(error));
    }

    fn interrupt_after(&self, turn: Turn) {
        let turns = self.turns.clone();
        INTERRUPT.set(Some(Interrupt { turns, turn }));
    }

    fn seek(&mut self, secs: f32) {
        if let Err(e) = self.mixer.seek(&self.io, secs) {
            self.fail(e);
        }
    }

    fn read_commands(&mut self) -> Option<Batch> {
        let mut batch = Batch::default();
        let paused = self.shared.paused.load(Relaxed);
        let lost = self.device.output.is_none() && !paused && !self.marks.is_empty();
        let mut queued = lost.then(|| Command::Seek(self.shared.now(), self.turn));
        loop {
            let mut command = match queued.take().map_or_else(|| self.commands.try_recv(), Ok) {
                Ok(command) => command,
                Err(TryRecvError::Empty) => return Some(batch),
                Err(TryRecvError::Disconnected) => return None,
            };
            let previous_is_audible = self.previous_is_audible();
            if previous_is_audible
                && let Command::Next(next) = &command
                && let Some(source) = self.mixer.latest_mut()
            {
                if let Some(next) = next.as_ref().filter(|t| t.url == source.track.url) {
                    source.track.gain = next.gain;
                    continue;
                }
                let lag = self.shared.lag.load(Relaxed) as f32 / 2.0 / self.mixer.rate as f32;
                let seek = Command::Seek(self.shared.now() + lag, self.turn);
                queued = Some(std::mem::replace(&mut command, seek));
            }
            match command {
                Command::Play { track, at, turn } => {
                    self.flush();
                    self.turn = turn;
                    self.plan_play(&mut batch, track, at);
                }
                Command::Next(track) => match (&mut self.mixer.next, track) {
                    (Some(next), Some(track)) if next.track.url == track.url => next.track = track,
                    (_, track) => {
                        self.mixer.next = track.map(|track| Preload::new(track, 0.0));
                        self.mixer.next_error = None;
                    }
                },
                Command::Warm(track, at) => {
                    batch.warm_rate = track.rate;
                    self.warm(track, at);
                }
                Command::Seek(mut secs, turn) => {
                    if previous_is_audible {
                        self.mixer.undo_transition(&self.io);
                    } else {
                        let events = std::mem::take(&mut self.marks);
                        let events: Vec<_> = events.into_iter().filter_map(|m| m.event).collect();
                        if events.iter().any(|e| matches!(e, Event::Started(_))) {
                            secs = 0.0;
                        }
                        events.into_iter().for_each(|e| self.emit(e));
                    }
                    self.flush();
                    self.turn = turn;
                    self.shared.hold_pos(secs);
                    match &mut batch.play {
                        Some(play) => (play.at, play.preload) = (secs, None),
                        None => batch.seek = Some(secs),
                    }
                }
                Command::Gain(gain) => {
                    let planned = batch.play.as_mut().map(|play| &mut play.track);
                    let latest = self.mixer.latest_mut().map(|source| &mut source.track);
                    if let Some(track) = planned.or(latest) {
                        track.gain = gain;
                    }
                }
                Command::Device(id) => {
                    self.device.id = id;
                    self.device.output = None;
                    self.device.warm_failed = false;
                    (self.device.ran_until, self.device.waking_since) = (None, None);
                    self.device.pause_failed = None;
                    queued = (!self.marks.is_empty())
                        .then(|| Command::Seek(self.shared.now(), self.turn));
                }
                Command::Stop => {
                    self.flush();
                    self.mixer.clear();
                    (self.mixer.previous, self.mixer.next, self.mixer.warm) = (None, None, None);
                    (batch.play, batch.seek) = (None, None);
                    self.shared.hold_pos(0.0);
                }
                Command::Quit => return None,
            }
        }
    }

    fn previous_is_audible(&self) -> bool {
        let mut events = self.marks.iter().filter_map(|m| m.event.as_ref());
        let change = matches!(events.next(), Some(Event::Started(_) | Event::Ended));
        let kept = self.mixer.incoming.is_some() || self.mixer.previous.is_some();
        kept && change && events.next().is_none()
    }

    fn flush(&mut self) {
        self.shared.next_event.store(NEVER, Relaxed);
        self.shared.flush_to.store(self.written, Relaxed);
        self.marks.clear();
        (self.rebase_pos, self.resync_source) = (true, false);
    }

    fn plan_play(&mut self, batch: &mut Batch, track: Track, at: f32) {
        self.shared.handled_play.store(self.turn.play, Relaxed);
        self.device.warm_failed = false;
        let mixer = &mut self.mixer;
        let preload = [&mut mixer.next, &mut mixer.warm]
            .into_iter()
            .find_map(|slot| slot.take_if(|p| p.at == at && p.track.url == track.url));
        let mut open = [mixer.current.take(), mixer.previous.take()];
        let open_source = open.iter_mut().find_map(|slot| {
            slot.take_if(|source| {
                !track.transcoded
                    && source.track.url == track.url
                    && source.net.buffer().error.is_none()
            })
        });
        mixer.previous = open
            .into_iter()
            .flatten()
            .find(|source| source.net.buffer().len.is_some());
        (mixer.incoming, mixer.next_error) = (None, None);
        batch.seek = None;
        batch.play = Some(Play {
            track,
            at,
            preload,
            open_source,
        });
        self.shared.hold_pos(at);
    }

    fn warm(&mut self, track: Track, at: f32) {
        let mixer = &mut self.mixer;
        let preloads = [&mixer.next, &mixer.warm].map(|p| p.as_ref().map(|p| &p.track));
        let current = mixer.current.as_ref().map(|source| &source.track);
        let known = preloads
            .into_iter()
            .chain([current])
            .flatten()
            .any(|t| t.url == track.url);
        if track.transcoded || track.url.is_empty() || known {
            return;
        }
        let mut warm = Preload::new(track, at);
        warm.start(&self.io, mixer.rate, WARM_DELAY);
        mixer.warm = Some(warm);
    }

    fn open_output(&mut self, batch: &mut Batch, new_play: bool) {
        let rate = match (&batch.play, &self.mixer.current) {
            (Some(play), _) => play.track.rate,
            (None, Some(source)) => source.rate as u32,
            _ => batch.warm_rate,
        };
        let warm = batch.warm_rate > 0 && !self.device.warm_failed && self.marks.is_empty();
        if rate == 0 || self.device.output.is_some() || (self.paused && !warm) {
            return;
        }
        self.device.wanted_rate = rate;
        match Output::open(&self.device.id, rate, &self.shared, &self.events) {
            Ok(output) => {
                if let Err(e) = output.stream.play() {
                    self.fail(e.to_string());
                }
                let ran_until = self.device.ran_until;
                if ran_until.is_none_or(|at| at.elapsed() > KEEP_AWAKE) {
                    self.device.waking_since.get_or_insert_with(Instant::now);
                }
                self.mixer.rate = output.rate;
                self.device.output = Some(output);
                self.device.idle_since = None;
                self.device.cleanup_due = true;
                self.written = 0;
                self.shared.heard.store(0, Relaxed);
                self.shared.flush_to.store(0, Relaxed);
                (self.rebase_pos, self.resync_source) = (true, !new_play);
            }
            Err(_) if !new_play && (self.paused || self.mixer.current.is_none()) => {
                self.device.warm_failed = true;
            }
            Err(e) => {
                self.mixer.clear();
                batch.play = None;
                self.fail(e.to_string());
            }
        }
    }

    fn start(&mut self, play: Play) {
        self.interrupt_after(Turn {
            seek: NEVER,
            ..self.turn
        });
        let (io, rate, track) = (&self.io, self.mixer.rate, play.track);
        let mut preload = play.preload;
        let source = if let Some(source) = play.open_source {
            source.with_track(track).moved_to(io, rate, play.at)
        } else if let Some(source) = Preload::take(&mut preload, io, rate) {
            source.map(|source| source.with_track(track))
        } else {
            Source::open(track, io, rate, play.at, Net::new(AHEAD))
        };
        self.mixer.current = source.map_err(|e| self.fail(e)).ok();
        self.interrupt_after(self.turn);
        let current = self.mixer.current.as_ref();
        if current.is_some_and(|source| source.rate as u32 != self.device.wanted_rate) {
            self.device.output = None;
            self.device.ran_until = Some(Instant::now());
        }
    }

    fn write(&mut self) {
        let Some(Output { ring, .. }) = &mut self.device.output else {
            return;
        };
        if !stopped()
            && let Some(source) = self.mixer.latest()
        {
            if let Some(since) = self.device.waking_since.take() {
                let secs = (WAKE_SECS - since.elapsed().as_secs_f64()).max(0.0);
                let silence = ring.write_chunk((secs * f64::from(self.mixer.rate)) as usize * 2);
                let silence = silence.expect("ring buffer has room");
                self.written += silence.len() as u64;
                silence.commit_all();
            }
            if std::mem::take(&mut self.rebase_pos) {
                self.shared.set_pos(source.pos(), self.written);
            }
        }
        while self.mixer.current.is_some() && ring.slots() >= self.chunk.len() && !stopped() {
            let crossfade = self.shared.crossfade.get();
            let (frames, event) = match self.mixer.step(&self.io, &mut self.chunk, crossfade) {
                Ok(step) => step,
                Err(_) if stopped() => break,
                Err(e) => {
                    self.mixer.clear();
                    (0, Some(Event::Error(e.to_string())))
                }
            };
            ring.push_entire_slice(&self.chunk[..frames * 2])
                .expect("ring buffer has room");
            self.written += frames as u64 * 2;
            self.marks.push_back(Mark {
                at: self.written,
                pos: self.mixer.latest().map(Source::pos),
                event,
            });
        }
    }

    fn report(&mut self) {
        let heard = self.shared.heard.load(Relaxed);
        while self.marks.front().is_some_and(|mark| mark.at <= heard)
            && let Some(mark) = self.marks.pop_front()
        {
            if let Some(pos) = mark.pos {
                self.shared.set_pos(pos, mark.at);
            }
            if let Some(event) = mark.event {
                self.emit(event);
            }
        }
        let next = self.marks.iter().find(|mark| mark.event.is_some());
        let next = next.map_or(NEVER, |mark| mark.at);
        self.shared.next_event.store(next, Relaxed);
    }

    fn wait_for_work(&mut self) {
        let playing = !self.paused && (self.mixer.current.is_some() || !self.marks.is_empty());
        let lag = self.shared.lag.load(Relaxed) as f64;
        let lag = lag / 2.0 / f64::from(self.mixer.rate.max(1)) + 0.06;
        let device = &mut self.device;
        if playing {
            device.quiet_at = None;
        } else {
            let quiet_at = || Instant::now() + Duration::from_secs_f64(lag);
            device.quiet_at.get_or_insert_with(quiet_at);
        }
        let waking = device.waking_since;
        let waking = waking.and_then(|since| KEEP_AWAKE.checked_sub(since.elapsed()));
        let fading = device.quiet_at;
        let fading = fading.and_then(|at| at.checked_duration_since(Instant::now()));
        let needed_for = waking.max(fading);
        let needed = playing || needed_for.is_some();
        if let Some(output) = &mut device.output
            && output.running != needed
        {
            output.running = needed;
            if !needed {
                self.suspend();
            } else if let Err(e) = output.stream.play() {
                self.fail(e.to_string());
            }
        }
        let device = &mut self.device;
        let idle = device.idle_since.get_or_insert_with(Instant::now).elapsed();
        if device.output.is_some() && needed {
            device.idle_since = None;
            match needed_for.filter(|_| !playing) {
                Some(time) => thread::park_timeout(time),
                None => thread::park(),
            }
        } else if device.output.is_some() && idle < CLOSE_AFTER {
            thread::park_timeout(CLOSE_AFTER - idle);
        } else {
            device.output = None;
            (device.idle_since, device.waking_since) = (None, None);
            if std::mem::take(&mut device.cleanup_due) {
                self.mixer.warm = None;
                trim();
            }
            thread::park();
        }
    }

    fn suspend(&mut self) {
        let (device, rate) = (&mut self.device, self.mixer.rate);
        let Some(output) = &device.output else { return };
        self.shared.suspending.store(true, Relaxed);
        device.ran_until = Some(Instant::now());
        let failed_before = device
            .pause_failed
            .is_some_and(|(failed_rate, at)| failed_rate == rate && at.elapsed() < CLOSE_AFTER);
        if failed_before {
            device.output = None;
        } else if let Err(e) = output.stream.pause() {
            use cpal::ErrorKind::{BackendError, UnsupportedOperation};
            let no_pause = matches!(e.kind(), UnsupportedOperation | BackendError);
            if cfg!(target_os = "linux") && no_pause {
                device.pause_failed = Some((rate, Instant::now()));
            }
            device.output = None;
        } else {
            device.pause_failed = None;
        }
        self.shared.suspending.store(false, Relaxed);
    }
}
