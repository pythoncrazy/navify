use super::*;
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

pub struct Mark(pub u64, pub Option<f32>, pub Option<Event>);

#[derive(Default)]
pub struct Device {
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
    fn close_output(&mut self, forget_wake: bool) {
        (self.output, self.idle_since, self.waking_since) = (None, None, None);
        self.ran_until = self.ran_until.filter(|_| !forget_wake);
    }
}

pub struct Engine {
    pub commands: Receiver<Command>,
    pub events: Events,
    pub shared: Arc<Shared>,
    pub io: Io,
    pub turns: watch::Receiver<Turn>,
    pub turn: Turn,
    pub device: Device,
    pub mixer: Mixer,
    pub paused: bool,
    pub marks: VecDeque<Mark>,
}

impl Engine {
    pub fn run(mut self) {
        let rt = self.io.0.clone();
        let _runtime = rt.enter();
        while let Some(batch) = self.read_commands() {
            self.handle(batch);
            self.report();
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
        if self.shared.broken.swap(false, Relaxed) {
            self.device.close_output(true);
            if !self.paused {
                self.mixer.clear();
                self.marks.clear();
            }
        }
        self.open_output(&mut batch, new_play);
        if let Some((target, open)) = batch.play.take().filter(|_| self.current_play().is_some()) {
            let play = self.turn.play;
            INTERRUPT.set(Some((self.turns.clone(), Turn { play, seek: NEVER })));
            let source = match open {
                Some(mut open) => {
                    open.track = target.track;
                    open.moved_to(&self.io, target.at)
                }
                None => Preload::take(&mut Some(target), &self.io).expect("a track"),
            };
            self.mixer.current = source.map_err(|e| self.emit(Event::Error(e))).ok();
            INTERRUPT.set(Some((self.turns.clone(), self.turn)));
            if let Some((s, o)) = self.mixer.current.as_ref().zip(self.device.output.as_ref())
                && o.nearest_rate(s.codec.rate as u32) != self.mixer.rate
            {
                (self.device.output, self.device.ran_until) = (None, Some(Instant::now()));
            }
            self.open_output(&mut batch, new_play);
        }
        if self.paused {
            return;
        }
        let pos = self.shared.pos.get();
        let resync = take(&mut self.device.resync_source);
        if resync && self.mixer.latest().is_some_and(|s| s.pos() != pos) {
            self.seek(pos);
        }
        let Some(Output { ring, .. }) = &mut self.device.output else {
            return;
        };
        if let Some(source) = self.mixer.latest().filter(|_| !stopped()) {
            if let Some(since) = self.device.waking_since.take() {
                let secs = (WAKE_SECS - since.elapsed().as_secs_f64()).max(0.0);
                let n = (secs * f64::from(self.mixer.rate)) as usize * 2;
                let silence = ring.write_chunk(n).expect("ring buffer has room");
                self.device.written += silence.len() as u64;
                silence.commit_all();
            }
            if take(&mut self.device.rebase_pos) {
                self.shared.set_pos(source.pos(), self.device.written);
            }
        }
        let mut chunk = [0.0; CHUNK * 2];
        while self.mixer.current.is_some() && ring.slots() >= chunk.len() && !stopped() {
            let fade = self.shared.crossfade.get();
            let (frames, event) = match self.mixer.step(&self.io, &mut chunk, fade) {
                Ok(step) => step,
                Err(_) if stopped() => break,
                Err(e) => {
                    self.mixer.clear();
                    (0, Some(Event::Error(e.to_string())))
                }
            };
            ring.push_entire_slice(&chunk[..frames * 2]).expect("ring");
            self.device.written += frames as u64 * 2;
            let pos = self.mixer.latest().map(Source::pos);
            self.marks.push_back(Mark(self.device.written, pos, event));
        }
    }

    fn current_play(&self) -> Option<u64> {
        let play = self.shared.handled_play.load(Relaxed);
        (play == self.turns.borrow().play).then_some(play)
    }

    fn emit(&self, event: Event) {
        if let Some(play) = self.current_play() {
            let _ = self.events.send((play, event));
        }
    }

    fn seek(&mut self, secs: f32) {
        let source = self.mixer.incoming.take().or(self.mixer.current.take());
        let moved = source.map(|s| s.moved_to(&self.io, secs));
        self.mixer.current = moved.and_then(|r| r.map_err(|e| self.emit(Event::Error(e))).ok());
    }

    pub fn read_commands(&mut self) -> Option<Batch> {
        let mut batch = Batch::default();
        let lost = self.device.output.is_none() && !self.shared.paused.load(Relaxed);
        let mut queued =
            (lost && !self.marks.is_empty()).then(|| Command::Seek(self.shared.now(), self.turn));
        while let Some(command) = queued.take().or_else(|| self.commands.try_recv().ok()) {
            match command {
                Command::Play { track, at, turn } => {
                    self.flush();
                    self.turn = turn;
                    self.shared.handled_play.store(turn.play, Relaxed);
                    self.device.warm_failed = false;
                    let m = &mut self.mixer;
                    let same_pre = |p: &mut Preload| p.at == at && p.track.url == track.url;
                    let pre = m
                        .next
                        .take_if(same_pre)
                        .or_else(|| m.warm.take_if(same_pre));
                    let same = |s: &mut Source| {
                        !track.transcoded
                            && s.track.url == track.url
                            && s.net.buffer().error.is_none()
                    };
                    let open = m.current.take_if(same).or_else(|| m.previous.take_if(same));
                    let ranged = |s: &Source| s.net.buffer().len.is_some();
                    let prev = m.previous.take().filter(ranged);
                    m.previous = m.current.take().filter(ranged).or(prev);
                    (m.incoming, m.next_error, batch.seek) = (None, None, None);
                    let opening = pre.and_then(|p| p.opening);
                    batch.play = Some((Preload { track, at, opening }, open));
                    self.shared.hold_pos(at);
                }
                Command::Next(next) => {
                    let audible = self.previous_is_audible();
                    if audible && (next.is_some() || self.mixer.latest().is_some()) {
                        if let Some(s) = self.mixer.latest_mut()
                            && let Some(t) = next.as_ref().filter(|t| t.url == s.track.url)
                        {
                            s.track.gain = t.gain;
                        } else {
                            let read = self.shared.read.load(Relaxed);
                            let at = self.shared.pos_at(read, self.mixer.rate);
                            self.plan_seek(&mut batch, at, self.turn, true);
                            queued = Some(Command::Next(next));
                        }
                    } else if let (Some(n), Some(t)) = (&mut self.mixer.next, &next)
                        && n.track.url == t.url
                    {
                        n.track = t.clone();
                    } else {
                        let next = next.map(|t| Preload::new(t, 0.0));
                        (self.mixer.next, self.mixer.next_error) = (next, None);
                    }
                }
                Command::Warm(track, at) => {
                    batch.warm_rate = track.rate;
                    let m = &mut self.mixer;
                    let same = |t: &Track| t.url == track.url;
                    let known = m.current.iter().any(|s| same(&s.track))
                        || [&m.next, &m.warm]
                            .into_iter()
                            .flatten()
                            .any(|p| same(&p.track));
                    if !track.transcoded && !track.url.is_empty() && !known {
                        let mut warm = Preload::new(track, at);
                        warm.start(&self.io, WARM_DELAY);
                        m.warm = Some(warm);
                    }
                }
                Command::Seek(secs, turn) => {
                    self.plan_seek(&mut batch, secs, turn, self.previous_is_audible());
                }
                Command::Gain(gain) => {
                    let planned = batch.play.as_mut().map(|(t, _)| &mut t.track);
                    let latest = self.mixer.latest_mut().map(|s| &mut s.track);
                    if let Some(track) = planned.or(latest) {
                        track.gain = gain;
                    }
                }
                Command::Device(id) => {
                    self.device.close_output(true);
                    let d = &mut self.device;
                    (d.id, d.warm_failed, d.pause_failed) = (id, false, None);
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
        let mut events = self.marks.iter().filter_map(|m| m.2.as_ref());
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

    fn plan_seek(&mut self, batch: &mut Batch, mut secs: f32, turn: Turn, undo: bool) {
        if undo {
            let m = &mut self.mixer;
            let current = || replace(&mut m.current, m.previous.take());
            if let Some(next) = m.incoming.take().or_else(current) {
                m.next = Some(Preload::rewind(next, &self.io));
            }
        } else {
            for event in take(&mut self.marks).into_iter().filter_map(|m| m.2) {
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
                for a in [&self.shared.heard, &self.shared.read, &self.shared.flush_to] {
                    a.store(0, Relaxed);
                }
                output.running = self.mixer.current.is_none();
                if let Err(e) = output.running.then(|| output.stream.play()).transpose() {
                    self.emit(Event::Error(e.to_string()));
                }
                let d = &mut self.device;
                if d.ran_until.is_none_or(|at| at.elapsed() > KEEP_AWAKE) {
                    d.waking_since.get_or_insert_with(Instant::now);
                }
                self.mixer.rate = self.shared.rate.load(Relaxed);
                (d.output, d.idle_since, d.cleanup_due) = (Some(output), None, true);
                let resync = !new_play && batch.seek.is_none();
                (d.written, d.rebase_pos, d.resync_source) = (0, true, resync);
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

    pub fn report(&mut self) {
        let heard = self.shared.heard.load(Relaxed);
        while self.marks.front().is_some_and(|mark| mark.0 <= heard)
            && let Some(Mark(at, pos, event)) = self.marks.pop_front()
        {
            if let Some(pos) = pos.filter(|_| *self.turns.borrow() == self.turn) {
                self.shared.set_pos(pos, at);
            }
            if let Some(event) = event {
                if !matches!(event, Event::Error(_)) && !self.previous_is_audible() {
                    self.mixer.previous = None;
                }
                self.emit(event);
            }
        }
        let next = self.marks.iter().find(|m| m.2.is_some());
        let next = next.map_or(NEVER, |m| m.0);
        self.shared.next_event.store(next, Relaxed);
    }

    fn wait_for_work(&mut self) {
        let now = Instant::now();
        let playing = !self.paused && (self.mixer.current.is_some() || !self.marks.is_empty());
        let lag = self.shared.lag.load(Relaxed) as f64 / 2.0 / f64::from(self.mixer.rate.max(1));
        let quiet = || now + Duration::from_secs_f64(lag + PAUSE_MARGIN_SECS);
        let d = &mut self.device;
        d.quiet_at = (!playing).then(|| d.quiet_at.unwrap_or_else(quiet));
        let needed_until = d.waking_since.map(|s| s + KEEP_AWAKE).max(d.quiet_at);
        let needed_for = needed_until.and_then(|at| at.checked_duration_since(now));
        let needed = playing || needed_for.is_some();
        if let Some(output) = self.device.output.as_mut().filter(|o| o.running != needed) {
            output.running = needed;
            if needed {
                if let Err(e) = output.stream.play() {
                    self.emit(Event::Error(e.to_string()));
                }
            } else {
                use cpal::ErrorKind::{BackendError, UnsupportedOperation};
                self.shared.suspending.store(true, Relaxed);
                self.device.ran_until = Some(now);
                let rate = self.mixer.rate;
                let failed = |(r, at): (u32, Instant)| r == rate && at.elapsed() < CLOSE_AFTER;
                let skip = self.device.pause_failed.is_some_and(failed);
                match (!skip).then(|| output.stream.pause()) {
                    Some(Ok(())) => self.device.pause_failed = None,
                    res => {
                        if let Some(Err(e)) = res
                            && cfg!(target_os = "linux")
                            && matches!(e.kind(), UnsupportedOperation | BackendError)
                        {
                            self.device.pause_failed = Some((rate, now));
                        }
                        self.device.close_output(false);
                    }
                }
                self.shared.suspending.store(false, Relaxed);
            }
        }
        let d = &mut self.device;
        let idle = d.idle_since.get_or_insert(now).elapsed();
        let wait = if d.output.is_some() && needed {
            d.idle_since = None;
            needed_for.filter(|_| !playing)
        } else if d.output.is_some() && idle < CLOSE_AFTER {
            Some(CLOSE_AFTER - idle)
        } else {
            d.close_output(false);
            if take(&mut d.cleanup_due) {
                if !self.previous_is_audible() {
                    self.mixer.previous = None;
                }
                self.mixer.warm = None;
                trim();
            }
            None
        };
        wait.map_or_else(thread::park, thread::park_timeout);
    }
}
