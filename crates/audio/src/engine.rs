use super::*;
use std::collections::VecDeque;
use std::sync::mpsc::Receiver;

const CLOSE_AFTER: Duration = Duration::from_secs(30);
const KEEP_AWAKE: Duration = Duration::from_secs(3);
const WAKE_SECS: f64 = 0.5;
const PAUSE_MARGIN_SECS: f64 = 0.06;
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

#[derive(Default)]
pub struct Batch {
    play: Option<(Preload, Option<Source>)>,
    seek: Option<f32>,
    warm_rate: u32,
}

pub struct Mark {
    pub at: u64,
    pub pos: Option<f32>,
    pub event: Option<Event>,
}

#[derive(Default)]
struct Device {
    id: String,
    output: Option<Output>,
    written: u64,
    rebase_pos: bool,
    resync_source: bool,
    warm_failed: bool,
    cleanup_due: bool,
    waking_since: Option<Instant>,
    quiet_at: Option<Instant>,
    idle_since: Option<Instant>,
    ran_until: Option<Instant>,
    pause_failed: Option<(u32, Instant)>,
}

impl Device {
    fn close(&mut self) {
        (self.output, self.ran_until, self.waking_since) = (None, None, None);
    }
}

pub struct Engine {
    commands: Receiver<Command>,
    events: Events,
    shared: Arc<Shared>,
    io: Io,
    turns: watch::Receiver<Turn>,
    turn: Turn,
    device: Device,
    pub mixer: Mixer,
    paused: bool,
    pub marks: VecDeque<Mark>,
}

impl Engine {
    pub fn new(
        commands: Receiver<Command>,
        events: Events,
        shared: Arc<Shared>,
        io: Io,
        turns: watch::Receiver<Turn>,
    ) -> Self {
        Engine {
            commands,
            events,
            shared,
            io,
            turns,
            turn: Turn::default(),
            device: Device::default(),
            mixer: Mixer::default(),
            paused: false,
            marks: VecDeque::new(),
        }
    }

    pub fn run(mut self) {
        let rt = self.io.0.clone();
        let _runtime = rt.enter();
        while let Some(batch) = self.read_commands() {
            self.handle(batch);
            self.wait_for_work();
        }
    }

    fn handle(&mut self, mut batch: Batch) {
        INTERRUPT.set(Some((self.turns.clone(), self.turn)));
        if let Some(secs) = batch.seek {
            self.seek(secs);
        }
        self.paused = self.shared.paused.load(Relaxed);
        let new_play = batch.play.is_some();
        if self.shared.broken.load(Relaxed) {
            self.device.close();
            self.shared.broken.store(false, Relaxed);
            if !self.paused {
                self.mixer.clear();
                self.marks.clear();
            }
        }
        self.open_output(&mut batch, new_play);
        if let Some((target, open_source)) = batch.play.take().filter(|_| self.is_last_play()) {
            self.start(target, open_source);
            self.open_output(&mut batch, new_play);
        }
        if !self.paused {
            let pos = self.shared.pos.get();
            if std::mem::take(&mut self.device.resync_source)
                && self.mixer.latest().is_some_and(|s| s.pos() != pos)
            {
                self.seek(pos);
            }
            self.write();
        }
        self.report();
    }

    fn is_last_play(&self) -> bool {
        self.shared.handled_play.load(Relaxed) == self.turns.borrow().play
    }

    fn emit(&self, event: Event) {
        if self.is_last_play() {
            let play = self.shared.handled_play.load(Relaxed);
            let _ = self.events.send((play, event));
        }
    }

    fn seek(&mut self, secs: f32) {
        let source = self.mixer.incoming.take().or(self.mixer.current.take());
        let moved = source.map(|source| source.moved_to(&self.io, secs));
        self.mixer.current =
            moved.and_then(|source| source.map_err(|e| self.emit(Event::Error(e))).ok());
    }

    pub fn read_commands(&mut self) -> Option<Batch> {
        let mut batch = Batch::default();
        let paused = self.shared.paused.load(Relaxed);
        let lost = self.device.output.is_none() && !paused && !self.marks.is_empty();
        let mut queued = lost.then(|| Command::Seek(self.shared.now(), self.turn));
        while let Some(command) = queued.take().or_else(|| self.commands.try_recv().ok()) {
            match command {
                Command::Play { track, at, turn } => {
                    self.flush();
                    self.turn = turn;
                    self.plan_play(&mut batch, track, at);
                }
                Command::Next(next) => queued = self.plan_next(&mut batch, next),
                Command::Warm(track, at) => {
                    batch.warm_rate = track.rate;
                    self.warm(track, at);
                }
                Command::Seek(secs, turn) => {
                    self.plan_seek(&mut batch, secs, turn, self.previous_is_audible());
                }
                Command::Gain(gain) => {
                    let planned = batch.play.as_mut().map(|(target, _)| &mut target.track);
                    let latest = self.mixer.latest_mut().map(|source| &mut source.track);
                    if let Some(track) = planned.or(latest) {
                        track.gain = gain;
                    }
                }
                Command::Device(id) => {
                    self.device.id = id;
                    self.device.close();
                    (self.device.warm_failed, self.device.pause_failed) = (false, None);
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
        Some(batch)
    }

    fn previous_is_audible(&self) -> bool {
        let mut events = self.marks.iter().filter_map(|m| m.event.as_ref());
        let change = !matches!(events.next(), None | Some(Event::Error(_)));
        let kept = self.mixer.incoming.is_some() || self.mixer.previous.is_some();
        kept && change && events.next().is_none()
    }

    fn flush(&mut self) {
        self.shared.next_event.store(NEVER, Relaxed);
        self.shared.flush_to.store(self.device.written, Relaxed);
        self.marks.clear();
        (self.device.rebase_pos, self.device.resync_source) = (true, false);
    }

    fn warm(&mut self, track: Track, at: f32) {
        let mixer = &mut self.mixer;
        let same = |t: &Track| t.url == track.url;
        let preloads = [&mixer.next, &mixer.warm];
        let known = mixer.current.as_ref().is_some_and(|s| same(&s.track))
            || preloads.into_iter().flatten().any(|p| same(&p.track));
        if track.transcoded || track.url.is_empty() || known {
            return;
        }
        let mut warm = Preload::new(track, at);
        warm.start(&self.io, WARM_DELAY);
        mixer.warm = Some(warm);
    }

    fn plan_seek(&mut self, batch: &mut Batch, mut secs: f32, turn: Turn, undo: bool) {
        if undo {
            self.mixer.undo_transition(&self.io);
        } else {
            let marks = std::mem::take(&mut self.marks);
            for event in marks.into_iter().filter_map(|mark| mark.event) {
                if matches!(event, Event::Started(_)) {
                    secs = 0.0;
                }
                self.emit(event);
            }
        }
        self.flush();
        self.turn = turn;
        self.shared.hold_pos(secs);
        match &mut batch.play {
            Some((target, _)) => (target.at, target.opening) = (secs, None),
            None => batch.seek = Some(secs),
        }
    }

    fn plan_next(&mut self, batch: &mut Batch, next: Option<Track>) -> Option<Command> {
        if self.previous_is_audible() && (next.is_some() || self.mixer.latest().is_some()) {
            if let Some(source) = self.mixer.latest_mut()
                && let Some(next) = next.as_ref().filter(|t| t.url == source.track.url)
            {
                source.track.gain = next.gain;
                return None;
            }
            let shared = &self.shared;
            let at = shared.pos_at(shared.read.load(Relaxed), self.mixer.rate);
            self.plan_seek(batch, at, self.turn, true);
            return Some(Command::Next(next));
        }
        match (&mut self.mixer.next, next) {
            (Some(next), Some(track)) if next.track.url == track.url => next.track = track,
            (_, track) => {
                self.mixer.next = track.map(|track| Preload::new(track, 0.0));
                self.mixer.next_error = None;
            }
        }
        None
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
        let mut open = open.into_iter().flatten();
        mixer.previous = open.find(|source| source.net.buffer().len.is_some());
        (mixer.incoming, mixer.next_error) = (None, None);
        batch.seek = None;
        let target = match preload {
            Some(preload) => Preload { track, ..preload },
            None => Preload::new(track, at),
        };
        batch.play = Some((target, open_source));
        self.shared.hold_pos(at);
    }

    fn open_output(&mut self, batch: &mut Batch, new_play: bool) {
        let rate = match (&batch.play, &self.mixer.current) {
            (Some((target, _)), _) => target.track.rate,
            (None, Some(source)) => source.codec.rate as u32,
            _ => batch.warm_rate,
        };
        let warm = batch.warm_rate > 0 && !self.device.warm_failed && self.marks.is_empty();
        if rate == 0 || self.device.output.is_some() || (self.paused && !warm) {
            return;
        }
        match Output::open(&self.device.id, rate, &self.shared, &self.events) {
            Ok(mut output) => {
                self.shared.heard.store(0, Relaxed);
                self.shared.read.store(0, Relaxed);
                self.shared.flush_to.store(0, Relaxed);
                output.running = self.mixer.current.is_none();
                if output.running
                    && let Err(e) = output.stream.play()
                {
                    self.emit(Event::Error(e.to_string()));
                }
                let device = &mut self.device;
                if device.ran_until.is_none_or(|at| at.elapsed() > KEEP_AWAKE) {
                    device.waking_since.get_or_insert_with(Instant::now);
                }
                self.mixer.rate = self.shared.rate.load(Relaxed);
                (device.output, device.idle_since, device.cleanup_due) = (Some(output), None, true);
                let resync = !new_play && batch.seek.is_none();
                (device.written, device.rebase_pos, device.resync_source) = (0, true, resync);
            }
            Err(_) if !new_play && (self.paused || self.mixer.current.is_none()) => {
                self.device.warm_failed = true;
            }
            Err(e) => {
                self.mixer.clear();
                batch.play = None;
                self.emit(Event::Error(e.to_string()));
            }
        }
    }

    fn start(&mut self, target: Preload, open_source: Option<Source>) {
        let play = self.turn.play;
        INTERRUPT.set(Some((self.turns.clone(), Turn { play, seek: NEVER })));
        let source = match open_source {
            Some(open) => open.with_track(target.track).moved_to(&self.io, target.at),
            None => Preload::take(&mut Some(target), &self.io).expect("a track"),
        };
        self.mixer.current = source.map_err(|e| self.emit(Event::Error(e))).ok();
        INTERRUPT.set(Some((self.turns.clone(), self.turn)));
        if let Some(source) = self.mixer.current.as_ref()
            && let Some(output) = self.device.output.as_ref()
            && output.nearest_rate(source.codec.rate as u32) != self.mixer.rate
        {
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
                self.device.written += silence.len() as u64;
                silence.commit_all();
            }
            if std::mem::take(&mut self.device.rebase_pos) {
                self.shared.set_pos(source.pos(), self.device.written);
            }
        }
        let mut chunk = [0.0; CHUNK * 2];
        while self.mixer.current.is_some() && ring.slots() >= chunk.len() && !stopped() {
            let crossfade = self.shared.crossfade.get();
            let (frames, event) = match self.mixer.step(&self.io, &mut chunk, crossfade) {
                Ok(step) => step,
                Err(_) if stopped() => break,
                Err(e) => {
                    self.mixer.clear();
                    (0, Some(Event::Error(e.to_string())))
                }
            };
            ring.push_entire_slice(&chunk[..frames * 2])
                .expect("ring buffer has room");
            self.device.written += frames as u64 * 2;
            let (at, pos) = (self.device.written, self.mixer.latest().map(Source::pos));
            self.marks.push_back(Mark { at, pos, event });
        }
    }

    pub fn report(&mut self) {
        let heard = self.shared.heard.load(Relaxed);
        while self.marks.front().is_some_and(|mark| mark.at <= heard)
            && let Some(mark) = self.marks.pop_front()
        {
            let turns = self.turns.borrow();
            if let Some(pos) = mark.pos.filter(|_| *turns == self.turn) {
                self.shared.set_pos(pos, mark.at);
            }
            drop(turns);
            if let Some(event) = mark.event {
                if !matches!(event, Event::Error(_)) && !self.previous_is_audible() {
                    self.mixer.previous = None;
                }
                self.emit(event);
            }
        }
        let next = self.marks.iter().find(|mark| mark.event.is_some());
        let next = next.map_or(NEVER, |mark| mark.at);
        self.shared.next_event.store(next, Relaxed);
    }

    fn wait_for_work(&mut self) {
        let playing = !self.paused && (self.mixer.current.is_some() || !self.marks.is_empty());
        let lag = self.shared.lag.load(Relaxed) as f64 / 2.0 / f64::from(self.mixer.rate.max(1));
        let device = &mut self.device;
        let quiet_at = || Instant::now() + Duration::from_secs_f64(lag + PAUSE_MARGIN_SECS);
        device.quiet_at = (!playing).then(|| device.quiet_at.unwrap_or_else(quiet_at));
        let awake_until = device.waking_since.map(|since| since + KEEP_AWAKE);
        let needed_until = awake_until.max(device.quiet_at);
        let needed_for = needed_until.and_then(|at| at.checked_duration_since(Instant::now()));
        let needed = playing || needed_for.is_some();
        if let Some(output) = device.output.as_mut().filter(|o| o.running != needed) {
            output.running = needed;
            if !needed {
                self.suspend();
            } else if let Err(e) = output.stream.play() {
                self.emit(Event::Error(e.to_string()));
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
                if !self.previous_is_audible() {
                    self.mixer.previous = None;
                }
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
        let failed_before = |(r, at): (u32, Instant)| r == rate && at.elapsed() < CLOSE_AFTER;
        if device.pause_failed.is_some_and(failed_before) {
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
