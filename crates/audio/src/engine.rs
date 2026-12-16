use super::*;

pub(super) const CLOSE: Duration = Duration::from_secs(30);
pub(super) const LEAD: f64 = 30.0;
pub(super) const WAKE: f64 = 0.5;
pub(super) const HOLD: Duration = Duration::from_secs(3);
pub(super) type Pre = Option<(Track, Option<Opening>, Arc<Net>, f32)>;
pub(super) type Events = UnboundedSender<(u64, Event)>;
pub(super) enum Cmd {
    Play(Track, f32, [u64; 2]),
    Next(Option<Track>),
    Warm(Track, f32),
    Seek(f32, [u64; 2]),
    Gain(f32),
    Device(String),
    Stop,
    Quit,
}

#[derive(Default)]
pub(super) struct Shared {
    pub(super) volume: AtomicU32,
    pub(super) crossfade: AtomicU32,
    pos: AtomicU32,
    pub(super) paused: AtomicBool,
    suspending: AtomicBool,
    broken: AtomicBool,
    heard: AtomicU64,
    lag: AtomicU64,
    flush: AtomicU64,
    base: AtomicU64,
    rate: AtomicU32,
    pub(super) mark: AtomicU64,
    pub(super) plays: AtomicU64,
    seq: AtomicU64,
}

pub(super) fn get(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Relaxed))
}

impl Shared {
    pub(super) fn now(&self) -> f32 {
        let [heard, base] = [&self.heard, &self.base].map(|a| a.load(Relaxed));
        let ahead = heard.saturating_sub(base);
        get(&self.pos) + ahead as f32 / 2.0 / self.rate.load(Relaxed).max(1) as f32
    }

    pub(super) fn set_pos(&self, secs: f32, base: u64) {
        self.base.store(base, Relaxed);
        self.pos.store(secs.to_bits(), Relaxed);
    }
}

pub(super) fn open(
    id: &str,
    want: u32,
    sh: &Arc<Shared>,
    tx: &Events,
) -> Res<(Stream, Producer<f32>, u32)> {
    let host = cpal::default_host();
    let dev = match id {
        "" => host.default_output_device(),
        id => host.device_by_id(&id.parse()?),
    }
    .ok_or("The audio output device is not available. Select a device in Settings.")?;
    let fit =
        |c: &cpal::SupportedStreamConfigRange| want.clamp(c.min_sample_rate(), c.max_sample_rate());
    let sup = dev
        .supported_output_configs()
        .into_iter()
        .flatten()
        .filter(|c| c.channels() == 2 && c.sample_format() == cpal::SampleFormat::F32)
        .min_by_key(|c| fit(c).abs_diff(want))
        .map(|c| c.with_sample_rate(fit(&c)))
        .ok_or("The audio output device does not support 32-bit float stereo output.")?;
    let rate = sup.sample_rate();
    sh.rate.store(rate, Relaxed);
    let buffer_size = match *sup.buffer_size() {
        cpal::SupportedBufferSize::Range { min, max } => {
            cpal::BufferSize::Fixed((rate / 20).clamp(min, max))
        }
        cpal::SupportedBufferSize::Unknown => cpal::BufferSize::Default,
    };
    let (prod, mut cons) = RingBuffer::<f32>::new(rate as usize * 2);
    let (sh, etx, me, half) = (sh.clone(), tx.clone(), thread::current(), rate as usize / 2);
    let (sh2, me2) = (sh.clone(), me.clone());
    let (mut read, mut gap, mut vol, ramp) = (0u64, 0u64, 0f32, 1000.0 / rate as f32);
    let config = cpal::StreamConfig {
        channels: 2,
        sample_rate: rate,
        buffer_size,
    };
    let stream = dev.build_output_stream(
        config,
        move |out: &mut [f32], info: &cpal::OutputCallbackInfo| {
            let t = info.timestamp();
            let delay = t.playback.saturating_duration_since(t.callback);
            let lag = (delay.as_secs_f64() * f64::from(rate)) as u64 * 2 + out.len() as u64;
            let flush = sh.flush.load(Relaxed);
            let stale = flush.saturating_sub(read) as usize;
            gap += out.len() as u64;
            let before = read;
            let mut head = 0;
            if stale > 0
                && let Ok(c) = cons.read_chunk(stale.min(cons.slots()))
            {
                let old = [&[], c.as_slices().0][usize::from(gap == out.len() as u64)];
                head = old.len().min(out.len()).min(rate as usize / 100) & !1;
                for (i, (o, s)) in out[..head].iter_mut().zip(old).enumerate() {
                    *o = s * vol * (1.0 - (i / 2 * 2) as f32 / head as f32);
                }
                vol = 0.0;
                read += c.len() as u64;
                c.commit_all();
            }
            let out = &mut out[head..];
            let paused = sh.paused.load(Relaxed) || sh.suspending.load(Relaxed);
            let mut len = out.len();
            if paused {
                let fade = ((1e-4 / vol).ln() / (1.0 - ramp).ln()).ceil() as usize * 2 + 2;
                len = len.min(fade);
                if vol < 1e-4 {
                    (vol, len) = (0.0, 0);
                    if cfg!(target_os = "linux") && sh.suspending.load(Relaxed) {
                        thread::sleep(Duration::from_micros(1));
                    }
                }
            }
            let ready = cons.slots();
            if read == flush
                && ready < (len * 2).min(half)
                && sh.mark.load(Relaxed) > read + ready as u64
            {
                len = 0;
            }
            let n = cons.pop_partial_slice(&mut out[..len]).0.len();
            out[n..].fill(0.0);
            let target = [get(&sh.volume).powi(3), 0.0][usize::from(paused)];
            for f in out.as_chunks_mut::<2>().0 {
                vol += (target - vol) * ramp;
                *f = [f[0] * vol, f[1] * vol];
            }
            read += n as u64;
            if head + n > 0 {
                gap = (out.len() - n) as u64;
            }
            let lag = lag.saturating_sub(gap);
            let heard = read.saturating_sub(lag);
            sh.lag.store(lag, Relaxed);
            sh.heard.store(heard, Relaxed);
            if read > before && cons.slots() < half || heard >= sh.mark.load(Relaxed) {
                me.unpark();
            }
        },
        move |e: cpal::Error| {
            use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
            if matches!(e.kind(), Xrun | DeviceChanged | RealtimeDenied) {
                return;
            }
            if !sh2.broken.swap(true, Relaxed) && !sh2.paused.load(Relaxed) {
                let _ = etx.send((sh2.seq.load(Relaxed), Event::Error(e.to_string())));
            }
            me2.unpark();
        },
        None,
    )?;
    Ok((stream, prod, rate))
}

pub(super) fn engine(
    rx: Receiver<Cmd>,
    tx: Events,
    sh: Arc<Shared>,
    io: Io,
    turns: watch::Receiver<[u64; 2]>,
) {
    let _runtime = io.0.enter();
    let mut mix = Mixer::default();
    let mut out: Option<(Stream, Producer<f32>)> = None;
    let (mut written, mut running, mut idle, mut dev, mut asked) =
        (0u64, false, None::<Instant>, String::new(), 0u32);
    let (mut opened, mut calm, mut rebase) = (None::<Instant>, None::<Instant>, false);
    let (mut used, mut stale, mut dead) = (false, false, false);
    let (mut pause_failed, mut awake) = (None::<(u32, Instant)>, None::<Instant>);
    let mut buf = vec![0f32; CHUNK * 2];
    let mut marks = VecDeque::<(u64, Option<f32>, Option<Event>)>::new();
    let mut turn = [0; 2];
    let arm = |at| STOP.set(Some((turns.clone(), at)));
    let emit = |e: Event| {
        let n = sh.seq.load(Relaxed);
        if n == sh.plays.load(Relaxed) {
            let _ = tx.send((n, e));
        }
    };
    let fail = |e: String| emit(Event::Error(e));
    loop {
        let (mut play, mut seek, mut prep) = (None, None, 0u32);
        let lost = out.is_none() && !sh.paused.load(Relaxed) && !marks.is_empty();
        let mut held = lost.then(|| Cmd::Seek(sh.now(), turn));
        loop {
            let mut cmd = match held.take().map_or_else(|| rx.try_recv(), Ok) {
                Ok(c) => c,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            };
            let ev: Vec<&Event> = marks.iter().filter_map(|m| m.2.as_ref()).collect();
            let ready = mix.inc.is_some() || mix.old.is_some();
            let back = ready && matches!(ev[..], [Event::Started(_)] | [Event::Ended]);
            if back
                && let Cmd::Next(t) = &cmd
                && let Some(c) = mix.inc.as_mut().or(mix.cur.as_mut())
            {
                if let Some(t) = t.as_ref().filter(|t| t.url == c.track.url) {
                    c.track.gain = t.gain;
                    continue;
                }
                let lag = sh.lag.load(Relaxed) as f32 / 2.0 / mix.rate as f32;
                held = Some(std::mem::replace(&mut cmd, Cmd::Seek(sh.now() + lag, turn)));
            }
            if let Cmd::Seek(s, _) = &mut cmd {
                if back {
                    let next = mix.inc.take();
                    let next = next.or_else(|| std::mem::replace(&mut mix.cur, mix.old.take()));
                    if let Some(next) = next {
                        let (t, net, io, rate) =
                            (next.track.clone(), next.net.clone(), io.clone(), mix.rate);
                        let h = Opening::new(move || {
                            let _runtime = io.0.enter();
                            next.moved(&io, rate, 0.0)
                        });
                        mix.pre = Some((t, Some(h), net, 0.0));
                    }
                } else {
                    if ev.iter().any(|e| matches!(e, Event::Started(_))) {
                        *s = 0.0;
                    }
                    marks.drain(..).filter_map(|m| m.2).for_each(&emit);
                }
            }
            if matches!(cmd, Cmd::Play(..) | Cmd::Seek(..) | Cmd::Stop) {
                sh.mark.store(u64::MAX, Relaxed);
                sh.flush.store(written, Relaxed);
                marks.clear();
                (rebase, stale) = (true, false);
            }
            match cmd {
                Cmd::Play(t, at, to) => {
                    turn = to;
                    sh.seq.store(to[0], Relaxed);
                    dead = false;
                    let pre = [&mut mix.pre, &mut mix.warm]
                        .into_iter()
                        .find_map(|p| p.take_if(|p| p.3 == at && p.0.url == t.url));
                    let mut was = [mix.cur.take(), mix.old.take()];
                    let same = |s: &mut Source| {
                        !t.transcoded && s.track.url == t.url && s.net.st().err.is_none()
                    };
                    let hit = was.iter_mut().find_map(|s| s.take_if(|s| same(s)));
                    mix.old = was.into_iter().flatten().find(|s| s.net.st().len.is_some());
                    (mix.inc, mix.bad, play, seek) = (None, None, Some((t, at, pre, hit)), None);
                    sh.set_pos(at, u64::MAX);
                }
                Cmd::Next(t) => match (&mut mix.pre, t) {
                    (Some(p), Some(t)) if p.0.url == t.url => p.0 = t,
                    (_, t) => {
                        let n = t.as_ref().map(Track::net);
                        (mix.pre, mix.bad) = (t.zip(n).map(|(t, n)| (t, None, n, 0.0)), None)
                    }
                },
                Cmd::Warm(t, at) => {
                    prep = t.rate;
                    let cur = mix.cur.as_ref().map(|c| &c.track.url);
                    let held = [&mix.pre, &mix.warm].map(|p| p.as_ref().map(|p| &p.0.url));
                    let known = held.into_iter().chain([cur]).any(|u| u == Some(&t.url));
                    if !t.transcoded && !t.url.is_empty() && !known {
                        mix.warm = Mixer::early(&t, &io, mix.rate, at, true);
                    }
                }
                Cmd::Gain(g) => {
                    if let Some((t, ..)) = &mut play {
                        t.gain = g;
                    } else if let Some(c) = mix.inc.as_mut().or(mix.cur.as_mut()) {
                        c.track.gain = g;
                    }
                }
                Cmd::Device(d) => {
                    (dev, out, dead) = (d, None, false);
                    (pause_failed, awake, opened) = (None, None, None);
                    held = (!marks.is_empty()).then(|| Cmd::Seek(sh.now(), turn));
                }
                Cmd::Seek(s, to) => {
                    turn = to;
                    sh.set_pos(s, u64::MAX);
                    match &mut play {
                        Some(p) => (p.1, p.2) = (s, None),
                        None => seek = Some(s),
                    }
                }
                Cmd::Stop => {
                    (mix.cur, mix.inc, mix.old, mix.pre, mix.warm) = Default::default();
                    (play, seek) = (None, None);
                    sh.set_pos(0.0, u64::MAX);
                }
                Cmd::Quit => return,
            }
        }
        arm(turn);
        if let Some(s) = seek {
            mix.seek(&io, s).unwrap_or_else(fail);
        }
        let (paused, fresh) = (sh.paused.load(Relaxed), play.is_some());
        if sh.broken.load(Relaxed) {
            (out, awake, opened) = (None, None, None);
            sh.broken.store(false, Relaxed);
            if !paused {
                (mix.cur, mix.inc) = (None, None);
                marks.clear();
            }
        }
        loop {
            let want = match (&play, &mix.cur) {
                (Some(p), _) => p.0.rate,
                (None, Some(c)) => c.rate as u32,
                _ => prep,
            };
            let wake = prep > 0 && !dead && marks.is_empty();
            if want > 0 && out.is_none() && (!paused || wake) {
                asked = want;
                match open(&dev, asked, &sh, &tx) {
                    Ok((s, p, rate)) => {
                        s.play().map_err(|e| e.to_string()).unwrap_or_else(fail);
                        (written, running, idle, out, mix.rate) =
                            (0, true, None, Some((s, p)), rate);
                        let slept = awake.is_none_or(|t| t.elapsed() > HOLD);
                        opened = opened.or(slept.then(Instant::now));
                        (rebase, used) = (true, true);
                        sh.heard.store(0, Relaxed);
                        sh.flush.store(0, Relaxed);
                        stale = !fresh;
                    }
                    Err(_) if !fresh && (paused || mix.cur.is_none()) => dead = true,
                    Err(e) => {
                        (mix.cur, mix.inc, play) = (None, None, None);
                        fail(e.to_string());
                    }
                }
            }
            let Some((t, at, pre, hit)) = play.take() else {
                break;
            };
            if sh.seq.load(Relaxed) != sh.plays.load(Relaxed) {
                break;
            }
            arm([turn[0], u64::MAX]);
            let s = match (hit, pre) {
                (Some(s), _) => Source { track: t, ..s }.moved(&io, mix.rate, at),
                (None, None) => Source::open(t, &io, mix.rate, at, Net::new(AHEAD)),
                (None, mut pre) => Mixer::take_pre(&mut pre, &io, mix.rate)
                    .expect("an early source")
                    .map(|s| Source { track: t, ..s }),
            };
            mix.cur = s.map_err(fail).ok();
            arm(turn);
            if mix.cur.as_ref().is_some_and(|c| c.rate as u32 != asked) {
                (out, awake) = (None, Some(Instant::now()));
            }
        }
        if !paused && std::mem::take(&mut stale) {
            let at = get(&sh.pos);
            let c = mix.inc.as_ref().or(mix.cur.as_ref());
            if c.is_some_and(|c| c.pos() != at) {
                mix.seek(&io, at).unwrap_or_else(fail);
            }
        }
        if !paused
            && !stopped()
            && let Some((_, p)) = &mut out
            && let Some(c) = mix.inc.as_ref().or(mix.cur.as_ref())
        {
            if let Some(w) = opened.take() {
                let lead = (WAKE - w.elapsed().as_secs_f64()).max(0.0) * f64::from(mix.rate);
                let lead = p.write_chunk(lead as usize * 2);
                let lead = lead.expect("ring buffer has room");
                written += lead.len() as u64;
                lead.commit_all();
            }
            if std::mem::take(&mut rebase) {
                sh.set_pos(c.pos(), written);
            }
        }
        if let Some((_, prod)) = &mut out {
            while !paused && mix.cur.is_some() && prod.slots() >= buf.len() && !stopped() {
                let step = mix.step(&io, &mut buf, get(&sh.crossfade));
                if step.is_err() && stopped() {
                    break;
                }
                let (n, ev) = step.unwrap_or_else(|e| {
                    (mix.cur, mix.inc) = (None, None);
                    (0, Some(Event::Error(e.to_string())))
                });
                prod.push_entire_slice(&buf[..n * 2])
                    .expect("ring buffer has room");
                written += n as u64 * 2;
                let pos = mix.inc.as_ref().or(mix.cur.as_ref()).map(Source::pos);
                marks.push_back((written, pos, ev));
            }
        }
        let heard = sh.heard.load(Relaxed);
        while marks.front().is_some_and(|m| m.0 <= heard) {
            let (at, p, e) = marks.pop_front().expect("a mark");
            if let Some(p) = p {
                sh.set_pos(p, at);
            }
            e.into_iter().for_each(&emit);
        }
        let next = marks.iter().find(|m| m.2.is_some());
        sh.mark.store(next.map_or(u64::MAX, |m| m.0), Relaxed);
        let live = !paused && (mix.cur.is_some() || !marks.is_empty());
        let lag = sh.lag.load(Relaxed) as f64 / 2.0 / f64::from(mix.rate.max(1)) + 0.06;
        let quiet = || Some(Instant::now() + Duration::from_secs_f64(lag));
        calm = calm.or_else(quiet).filter(|_| !live);
        let hold = opened.and_then(|w| HOLD.checked_sub(w.elapsed()));
        let wait = hold.max(calm.and_then(|c| c.checked_duration_since(Instant::now())));
        let want = live || wait.is_some();
        if let Some((s, _)) = &out
            && want != running
        {
            running = want;
            if want {
                s.play().map_err(|e| e.to_string()).unwrap_or_else(fail);
            } else {
                sh.suspending.store(true, Relaxed);
                awake = Some(Instant::now());
                let recent =
                    pause_failed.is_some_and(|(rate, at)| rate == mix.rate && at.elapsed() < CLOSE);
                if recent {
                    out = None;
                } else if let Err(e) = s.pause() {
                    if cfg!(target_os = "linux")
                        && matches!(
                            e.kind(),
                            cpal::ErrorKind::UnsupportedOperation | cpal::ErrorKind::BackendError
                        )
                    {
                        pause_failed = Some((mix.rate, Instant::now()));
                    }
                    out = None;
                } else {
                    pause_failed = None;
                }
                sh.suspending.store(false, Relaxed);
            }
        }
        let left = idle.get_or_insert_with(Instant::now).elapsed();
        match (&out, want, wait.filter(|_| !live)) {
            (Some(_), true, w) => {
                idle = None;
                w.map_or_else(thread::park, thread::park_timeout);
            }
            (Some(_), false, _) if left < CLOSE => thread::park_timeout(CLOSE - left),
            _ => {
                out = None;
                if std::mem::take(&mut used) {
                    mix.warm = None;
                    trim();
                }
                (idle, opened) = (None, None);
                thread::park();
            }
        }
    }
}
