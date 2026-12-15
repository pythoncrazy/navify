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

const CHUNK: usize = 512;
const CLOSE: Duration = Duration::from_secs(30);
const TAIL: u64 = 64 * 1024;
const AHEAD: u64 = 4 << 20;
const BACK: u64 = 1 << 20;
const LEAD: f64 = 30.0;
const IDLE: u64 = 256 << 10;
const RETRY: u64 = 64 << 10;
const WAKE: f64 = 0.5;
const HOLD: Duration = Duration::from_secs(3);

type Io = (Handle, Client);
type Stop = (watch::Receiver<[u64; 2]>, [u64; 2]);

struct Opening {
    worker: Option<JoinHandle<()>>,
    result: oneshot::Receiver<Result<Source, String>>,
    stop: watch::Sender<[u64; 2]>,
}

impl Drop for Opening {
    fn drop(&mut self) {
        let worker = self.worker.take().expect("open thread");
        self.stop.send_replace([1, 0]);
        worker.thread().unpark();
        worker.join().expect("open thread");
    }
}

thread_local! {
    static STOP: RefCell<Option<Stop>> = const { RefCell::new(None) };
}

fn stopped() -> bool {
    STOP.with_borrow(|s| s.as_ref().is_some_and(|(rx, at)| *rx.borrow() > *at))
}

fn wait<T>(rt: &Handle, work: impl Future<Output = T>) -> std::io::Result<T> {
    let Some((mut stop, at)) = STOP.with_borrow(Clone::clone) else {
        return Ok(rt.block_on(work));
    };
    rt.block_on(async {
        tokio::select! {
            biased;
            _ = stop.wait_for(|v| *v > at) => Err(ErrorKind::ConnectionAborted.into()),
            value = work => Ok(value),
        }
    })
}

impl Opening {
    fn worker(&self) -> &JoinHandle<()> {
        self.worker.as_ref().expect("open thread")
    }

    fn new(open: impl FnOnce() -> Result<Source, String> + Send + 'static) -> Self {
        let (tx, result) = oneshot::channel();
        let (stop, rx) = watch::channel([0; 2]);
        let worker = thread::spawn(move || {
            STOP.set(Some((rx, [0; 2])));
            let _ = tx.send(open());
        });
        Self {
            worker: Some(worker),
            result,
            stop,
        }
    }
}
type Res<T> = Result<T, Box<dyn Error>>;
type Pre = Option<(Track, Option<Opening>, Arc<Net>, f32)>;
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

enum Cmd {
    Play(Track, f32, [u64; 2]),
    Next(Option<Track>),
    Warm(Track, f32),
    Seek(f32, [u64; 2]),
    Gain(f32),
    Device(String),
    Stop,
    Quit,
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

#[derive(Default)]
struct Shared {
    volume: AtomicU32,
    crossfade: AtomicU32,
    pos: AtomicU32,
    paused: AtomicBool,
    suspending: AtomicBool,
    broken: AtomicBool,
    heard: AtomicU64,
    lag: AtomicU64,
    flush: AtomicU64,
    base: AtomicU64,
    rate: AtomicU32,
    mark: AtomicU64,
    plays: AtomicU64,
    seq: AtomicU64,
}

fn get(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Relaxed))
}

impl Shared {
    fn now(&self) -> f32 {
        let [heard, base] = [&self.heard, &self.base].map(|a| a.load(Relaxed));
        let ahead = heard.saturating_sub(base);
        get(&self.pos) + ahead as f32 / 2.0 / self.rate.load(Relaxed).max(1) as f32
    }

    fn set_pos(&self, secs: f32, base: u64) {
        self.base.store(base, Relaxed);
        self.pos.store(secs.to_bits(), Relaxed);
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

#[derive(Default)]
struct Net0 {
    start: u64,
    data: Vec<u8>,
    tail: (u64, Vec<u8>),
    tailing: bool,
    seen: Option<Vec<u8>>,
    len: Option<u64>,
    want: u64,
    ahead: u64,
    jump: bool,
    rate: f64,
    ttfb: f64,
    err: Option<String>,
    eof: bool,
}

impl Net0 {
    fn end(&self) -> u64 {
        self.start + self.data.len() as u64
    }
}

#[derive(Default)]
struct Net(Mutex<Net0>, Notify, Notify);

impl Net {
    fn new(ahead: u64) -> Arc<Net> {
        let net = Net::default();
        net.st().ahead = ahead;
        Arc::new(net)
    }

    fn st(&self) -> MutexGuard<'_, Net0> {
        self.0.lock().expect("net lock")
    }

    fn full(&self) {
        if std::mem::replace(&mut self.st().ahead, AHEAD) != AHEAD {
            self.2.notify_one();
        }
    }
}

fn range(r: &Response) -> Option<(u64, u64, u64)> {
    if r.status() != reqwest::StatusCode::PARTIAL_CONTENT {
        return None;
    }
    let v = r.headers().get(CONTENT_RANGE)?.to_str().ok()?;
    let (unit, v) = v.split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (span, total) = v.split_once('/')?;
    let (lo, hi) = span.split_once('-')?;
    let (lo, hi, total) = (
        lo.parse::<u64>().ok()?,
        hi.parse::<u64>().ok()?,
        total.parse::<u64>().ok()?,
    );
    let end = hi.checked_add(1)?;
    (lo < end && end <= total && r.content_length().is_none_or(|n| n == end - lo))
        .then_some((lo, end, total))
}

fn reusable(r: &Response) -> bool {
    r.version() == Version::HTTP_11
        && !r
            .headers()
            .get_all(CONNECTION)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .any(|token| token.trim().eq_ignore_ascii_case("close"))
}

async fn spare(http: Client, url: Url) {
    if let Ok(mut r) = http.get(url).header(RANGE, "bytes=0-0").send().await
        && let Some((0, 1, _)) = range(&r)
    {
        drop(r.chunk().await);
    }
}

async fn fetch(net: Arc<Net>, http: Client, url: Url, first: Response) {
    let (mut first, mut low) = (Some(first), AHEAD);
    let text = |e: reqwest::Error| e.without_url().to_string();
    let jump = || async {
        while !net.st().jump {
            net.2.notified().await;
        }
    };
    while let Err(e) = async {
        loop {
            let mut resp = match first.take() {
                Some(r) => r,
                None => {
                    let (from, to) = loop {
                        {
                            let mut st = net.st();
                            let Some(len) = st.len else { return Ok(()) };
                            if std::mem::take(&mut st.jump) {
                                (st.start, st.data) = (st.want, Vec::new());
                            }
                            let near = low.min(st.ahead / 2);
                            if st.end() < len && st.end() < st.want.saturating_add(near) {
                                let to = st.want.saturating_add(
                                    [st.ahead, AHEAD][usize::from(st.want >= st.end())],
                                );
                                break (st.end(), len.min(to) - 1);
                            }
                        }
                        net.2.notified().await;
                    };
                    let (t, r) = (Instant::now(), http.get(url.clone()));
                    let r = tokio::select! {
                        r = r.header(RANGE, format!("bytes={from}-{to}")).send() => r,
                        () = jump() => continue,
                    };
                    net.st().ttfb = t.elapsed().as_secs_f64();
                    let r = r.and_then(Response::error_for_status).map_err(text)?;
                    if !matches!(range(&r), Some((lo, end, total)) if lo == from
                        && end <= to + 1
                        && Some(total) == net.st().len)
                    {
                        return Err("The server does not support range requests.".into());
                    }
                    r
                }
            };
            let bytes = range(&resp).map(|(lo, end, _)| end - lo);
            let (t, mut n) = (Instant::now(), 0u64);
            let ahead = || {
                let st = net.st();
                st.len.is_none() && !st.jump && st.end() > st.want.saturating_add(AHEAD)
            };
            loop {
                let c = tokio::select! {
                    c = resp.chunk() => c.map_err(text)?,
                    () = jump() => break,
                };
                let Some(c) = c else {
                    if bytes.is_some_and(|size| n < size) {
                        return Err("The audio range is incomplete.".into());
                    }
                    break;
                };
                let stop = {
                    let mut st = net.st();
                    if st.jump {
                        break;
                    }
                    n += c.len() as u64;
                    if bytes.is_some_and(|size| n > size) {
                        return Err("The server sent too many audio bytes.".into());
                    }
                    st.data.extend_from_slice(&c);
                    st.rate = n as f64 / (t.elapsed().as_secs_f64() + st.ttfb);
                    let cut = st.want.saturating_sub(BACK).saturating_sub(st.start);
                    let cut = cut.min(st.data.len() as u64);
                    if cut > BACK {
                        st.data.drain(..cut as usize);
                        st.start += cut;
                    }
                    low = AHEAD;
                    net.1.notify_one();
                    st.len
                        .is_some_and(|_| st.end() > st.want.saturating_add(st.ahead))
                };
                if stop {
                    break;
                }
                while ahead() {
                    net.2.notified().await;
                }
            }
            let warm = bytes.is_some_and(|size| n < size) && reusable(&resp);
            drop(resp);
            if warm {
                tokio::spawn(spare(http.clone(), url.clone()));
            }
            let mut st = net.st();
            st.rate = 0.0;
            st.eof |= st.len.is_none();
            if st.eof {
                return Ok::<_, String>(());
            }
        }
    }
    .await
    {
        let mut st = net.st();
        let left = st.end().saturating_sub(st.want);
        if !st.jump && (st.len.is_none() || left < RETRY) {
            st.err = Some(e);
            break;
        }
        (low, st.rate) = (left / 2, 0.0);
    }
    net.1.notify_one();
}

struct Http {
    net: Arc<Net>,
    pos: u64,
    _task: JoinSet<()>,
}

impl Read for Http {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let pos = self.pos;
        let mut st = self.net.st();
        if st.len.is_some_and(|l| pos >= l) {
            return Ok(0);
        }
        loop {
            let span = [st.tail.1.len() as u64, TAIL][usize::from(st.tailing)];
            let tail =
                pos >= st.tail.0 && pos - st.tail.0 < span && !(st.start..st.end()).contains(&pos);
            if !tail {
                st.want = pos;
            }
            let (at, d) = [(st.start, &st.data), (st.tail.0, &st.tail.1)][usize::from(tail)];
            let d = pos.checked_sub(at).and_then(|i| d.get(i as usize..));
            if let Some(d) = d.filter(|d| !d.is_empty()) {
                let n = buf.len().min(d.len());
                buf[..n].copy_from_slice(&d[..n]);
                let end = st.end();
                if !tail && end - pos < st.ahead / 2 && st.len.is_none_or(|l| end < l) {
                    self.net.2.notify_one();
                }
                if pos == 0 && buf.get(4..8) != Some(b"ftyp") {
                    st.seen = None;
                }
                if let Some(seen) = &mut st.seen {
                    seen.extend_from_slice(&buf[..n]);
                }
                self.pos += n as u64;
                return Ok(n);
            }
            if let Some(e) = &st.err {
                return Err(std::io::Error::other(e.clone()));
            }
            if st.len.is_none() && pos < st.start {
                return Err(ErrorKind::Unsupported.into());
            }
            if st.eof {
                return Ok(0);
            }
            if !tail {
                let near = [16384.0, st.rate * st.ttfb + 65536.0][usize::from(st.rate > 0.0)];
                let far = pos.wrapping_sub(st.end()) as f64 > near;
                st.jump |= st.len.is_some() && far;
                self.net.2.notify_one();
            }
            drop(st);
            wait(&Handle::current(), self.net.1.notified())?;
            st = self.net.st();
        }
    }
}

impl Seek for Http {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let len = self.byte_len().ok_or(ErrorKind::Unsupported);
        self.pos = match pos {
            SeekFrom::Start(p) => p,
            SeekFrom::Current(d) => self.pos.saturating_add_signed(d),
            SeekFrom::End(d) => len?.saturating_add_signed(d),
        };
        Ok(self.pos)
    }
}

impl MediaSource for Http {
    fn is_seekable(&self) -> bool {
        self.byte_len().is_some()
    }

    fn byte_len(&self) -> Option<u64> {
        self.net.st().len
    }
}

type Decode = Box<dyn FnMut(Option<Packet>, &mut Vec<f32>) -> Result<usize, SymError> + Send>;
type Codec = (u32, TimeBase, Option<u64>, f64, f64, u16, Decode);

fn codec(demux: &dyn FormatReader) -> Res<Codec> {
    let t = demux.default_track(TrackType::Audio);
    let a = t.and_then(|t| Some((t, t.codec_params.as_ref()?.audio()?)));
    let (t, p) = a.ok_or("The stream has no audio.")?;
    let head = p.extra_data.as_deref().unwrap_or_default();
    let sr = p.sample_rate.ok_or("unknown sample rate")?;
    let tb = TimeBase::try_from_recip(sr);
    let tb = t.time_base.or(tb).ok_or("no time base")?;
    let opus = p.codec == CODEC_ID_OPUS;
    if opus && (head.len() < 19 || head[9] > 2) {
        Err("The Opus stream has more than two channels or a bad header.")?
    }
    let le = |i: usize| u16::from_le_bytes([head[i], head[i + 1]]);
    let pre = if opus { le(10) } else { 0 };
    let dec: Decode = match opus {
        true => {
            let gain = 10f32.powf(le(16) as i16 as f32 / 5120.0);
            let (mut d, mut buf) = (OpusDecoder::new(48_000, 2)?, vec![0f32; 5760 * 2]);
            Box::new(move |p, out| {
                let e = |_| SymError::DecodeError("opus");
                let Some(p) = p else {
                    d = OpusDecoder::new(48_000, 2).map_err(e)?;
                    return Ok(0);
                };
                let n = d.decode(&p.data, 5760, &mut buf).map_err(e)?;
                let e = n.saturating_sub(p.trim_end.get() as usize);
                let s = (p.trim_start.get() as usize).min(e);
                out.extend(buf[s * 2..e * 2].iter().map(|s| s * gain));
                Ok(0)
            })
        }
        false => {
            let mut d =
                symphonia::default::get_codecs().make_audio_decoder(p, &Default::default())?;
            let vorbis = p.codec == CODEC_ID_VORBIS;
            let pad = (p.codec == CODEC_ID_MP3).then(|| t.padding.unwrap_or(0));
            let (mut buf, mut w) = (Vec::<f32>::new(), Vec::<[f32; 2]>::new());
            Box::new(move |p, out| {
                let Some(mut p) = p else {
                    d.reset();
                    return Ok(0);
                };
                if pad.is_some_and(|n| p.trim_end.get() > n.into()) {
                    p.trim_end = Default::default();
                }
                let b = d.decode(&p)?;
                if vorbis && b.frames() == 0 {
                    let secs = |ts| tb.calc_time_saturating(ts).as_secs_f64().max(0.0);
                    let span = secs(p.pts.saturating_add(p.block_dur())) - secs(p.pts);
                    return Ok((span * f64::from(sr)).round() as usize);
                }
                let ch = b.spec().channels().count().max(1);
                if w.len() != ch {
                    const L: u64 = 1 | 1 << 4 | 1 << 6 | 1 << 9 | 1 << 12 | 1 << 15;
                    const R: u64 = 2 | 1 << 5 | 1 << 7 | 1 << 10 | 1 << 14 | 1 << 17;
                    const C: u64 = 1 << 2 | 1 << 8 | 1 << 11 | 1 << 13 | 1 << 16;
                    let side = |b: u64| {
                        let k = if b & 3 != 0 { 1.0 } else { FRAC_1_SQRT_2 };
                        let l = b & (L | 1 << 19 | 1 << 22 | 1 << 24) != 0;
                        let r = b & (R | 1 << 20 | 1 << 23 | 1 << 25) != 0;
                        let c = b & (C | 1 << 21) != 0;
                        [k * f32::from(l || c), k * f32::from(r || c)]
                    };
                    w = match b.spec().channels() {
                        Channels::Positioned(p) if ch > 2 => {
                            p.iter().map(|q| side(q.bits())).collect()
                        }
                        _ => (0..ch)
                            .map(|i| [f32::from(ch == 1 || i == 0), f32::from(ch == 1 || i == 1)])
                            .collect(),
                    };
                    let sum = |j: usize| w.iter().map(|x| x[j]).sum::<f32>();
                    let n = 1.0 / sum(0).max(sum(1)).max(1.0);
                    w.iter_mut().for_each(|x| *x = x.map(|v| v * n));
                }
                b.copy_to_vec_interleaved(&mut buf);
                out.extend(buf.chunks_exact(ch).flat_map(|f| {
                    let mix = |j: usize| f.iter().zip(&w).map(|(s, x)| s * x[j]).sum::<f32>();
                    [mix(0), mix(1)]
                }));
                Ok(0)
            })
        }
    };
    let sr = f64::from(sr);
    let roll = match p.codec {
        CODEC_ID_OPUS => 0.08,
        CODEC_ID_MP3 | CODEC_ID_AAC => 4608.0 / sr,
        _ => 0.0,
    };
    Ok((t.id, tb, t.num_frames, sr, roll, pre, dec))
}

struct Source {
    track: Track,
    demux: Box<dyn FormatReader>,
    tid: u32,
    net: Arc<Net>,
    dec: Decode,
    rs: Option<Async<f32>>,
    orate: u32,
    tb: TimeBase,
    rate: f64,
    delay: f64,
    trim: bool,
    roll: f64,
    toc: Vec<u8>,
    dur: f64,
    base: f64,
    done: u64,
    skip: usize,
    aim: Option<f64>,
    lead: usize,
    owed: f64,
    eof: bool,
    pcm: Vec<f32>,
    off: usize,
    out: Vec<f32>,
}

impl Source {
    fn open(
        mut track: Track,
        io: &Io,
        rate: u32,
        offset: f32,
        net: Arc<Net>,
    ) -> Result<Source, String> {
        let (rt, http) = io;
        let url = track.url.clone();
        let offset = [offset, 0.0][usize::from(track.transcoded && track.duration <= 0.0)];
        (|| -> Res<Source> {
            let mut url: Url = track.url.parse().map_err(|_| "invalid stream url")?;
            if track.transcoded && offset >= 1.0 {
                url.query_pairs_mut()
                    .append_pair("timeOffset", &(offset as u32).to_string());
            }
            let mut task = JoinSet::new();
            let head = wait(rt, async {
                let (t, get) = (Instant::now(), http.get(url.clone()));
                let ahead = net.st().ahead;
                let get = match track.transcoded {
                    true => get,
                    false => get.header(RANGE, format!("bytes=0-{}", ahead - 1)),
                };
                let head = get
                    .send()
                    .await
                    .and_then(Response::error_for_status)
                    .map_err(reqwest::Error::without_url)?;
                if track.transcoded {
                    return Ok::<_, Box<dyn Error>>(head);
                }
                let (end, len) = match range(&head) {
                    Some((0, end, len)) if end <= ahead => (end, len),
                    _ if head.status() == reqwest::StatusCode::PARTIAL_CONTENT => {
                        return Err("The server sent an invalid audio range.".into());
                    }
                    _ => return Ok(head),
                };
                let mut st = net.st();
                (st.ttfb, st.len) = (t.elapsed().as_secs_f64(), Some(len));
                if end < len {
                    let at = len.saturating_sub(TAIL);
                    (st.tail.0, st.tailing) = (at, true);
                    let net = net.clone();
                    let tail = http
                        .get(url.clone())
                        .header(RANGE, format!("bytes=-{TAIL}"));
                    task.spawn(async move {
                        let mut bytes = Vec::new();
                        if let Ok(mut tail) = tail.send().await
                            && range(&tail) == Some((at, len, len))
                        {
                            while let Ok(Some(chunk)) = tail.chunk().await {
                                if bytes.len() + chunk.len() > (len - at) as usize {
                                    bytes.clear();
                                    break;
                                }
                                bytes.extend_from_slice(&chunk);
                            }
                        }
                        let mut st = net.st();
                        if bytes.len() as u64 == len - at {
                            st.tail.1 = bytes;
                        }
                        st.tailing = false;
                        net.1.notify_one();
                    });
                    if reusable(&head) {
                        task.spawn(spare(http.clone(), url.clone()));
                    }
                }
                Ok(head)
            })??;
            let raw = !std::mem::replace(&mut track.transcoded, net.st().len.is_none());
            if raw && track.transcoded && offset >= 1.0 {
                drop(head);
                return Ok(Source::open(track, io, rate, offset, net)?);
            }
            net.st().seen = Some(Vec::new());
            task.spawn_on(fetch(net.clone(), http.clone(), url, head), rt);
            let src = Http {
                net: net.clone(),
                pos: 0,
                _task: task,
            };
            let mut mss = MediaSourceStream::new(Box::new(src), Default::default());
            let ogg = mss.is_seekable()
                && mss.byte_len().is_some_and(|n| n >= 4)
                && mss.read_quad_bytes()? == *b"OggS";
            mss.seek_buffered(0);
            let demux: Box<dyn FormatReader> = if ogg {
                Box::new(symphonia::default::formats::OggReader::try_new(
                    mss,
                    Default::default(),
                )?)
            } else {
                let probe = symphonia::default::get_probe();
                probe.probe(&Hint::new(), mss, Default::default(), Default::default())?
            };
            let (tid, tb, frames, sr, roll, pre, dec) = codec(&*demux)?;
            let base = [0.0, offset as f64][usize::from(track.transcoded)];
            let seen = net.st().seen.take();
            let mp4 = demux.format_info().short_name == "isomp4";
            let mkv = demux.format_info().short_name == "matroska";
            let edit = (mp4 && TimeBase::try_from_recip(sr as u32) == Some(tb)).then_some(seen);
            let edit = edit.flatten().and_then(|seen| {
                let find = |tag: &[u8], len| seen.windows(len).find(|w| w.starts_with(tag));
                if let Some(w) = find(b"iTunSMPB\0\0\0", 80) {
                    let text = w.iter().position(|&c| c == b' ')?;
                    let mut v = std::str::from_utf8(&w[text..]).ok()?.split_whitespace();
                    let mut hex = |n| u64::from_str_radix(v.nth(n)?, 16).ok();
                    return hex(1).zip(hex(1));
                }
                let int =
                    |w: &[u8], i| Some(u32::from_be_bytes(w[i..i + 4].try_into().ok()?).into());
                let w = find(b"\0\0\0\x1celst\0\0\0\0\0\0\0\x01", 28)?;
                let (span, at): (u64, u64) = (int(w, 16)?, int(w, 20)?);
                let scale = int(find(b"\0\0\0\x6cmvhd\0\0\0\0", 24)?, 20)?.max(1);
                Some((at, (span as f64 / scale as f64 * sr) as u64))
            });
            let edit = edit.zip(frames).filter(|((at, n), all)| *n > 0 && at < all);
            let edit = edit.map(|((at, n), all)| (at, Some(all.min(at + n))));
            let trim = edit.is_some();
            let (pre, frames) = edit.unwrap_or((pre.into(), frames));
            let dur = frames.map_or(track.duration as f64, |n| {
                base.trunc() + n.saturating_sub(pre) as f64 / sr
            });
            let toc = (demux.format_info().short_name == "mp3").then(|| net.st());
            let toc = toc.and_then(|st| {
                let mut tags = st.data.windows(116);
                let tag = tags.find(|w| w.starts_with(b"Xing\0\0\0"))?;
                (tag[7] & 7 == 7 && dur > 0.0).then(|| tag[16..].to_vec())
            });
            let mut s = Source {
                orate: if rate == 0 { sr as u32 } else { rate },
                track,
                demux,
                tid,
                net,
                dec,
                rs: None,
                tb,
                rate: sr,
                delay: if mkv { 0.0 } else { pre as f64 / sr },
                trim,
                roll,
                toc: toc.unwrap_or_default(),
                dur,
                base,
                done: 0,
                skip: pre as usize + (base.fract() * sr).round() as usize,
                aim: (mkv && pre == 0).then(|| base.fract()),
                lead: 0,
                owed: 0.0,
                eof: false,
                pcm: Vec::new(),
                off: 0,
                out: Vec::new(),
            };
            if !s.track.transcoded && offset > 0.0 {
                s.seek(offset)?;
            }
            Ok(s)
        })()
        .map_err(|e| e.to_string().replace(&url, "<stream>"))
    }

    fn seek(&mut self, secs: f32) -> Res<()> {
        let target = secs as f64 + self.delay;
        let st = self.net.st();
        let len = st.len.unwrap_or(0);
        let need =
            len.min(((len as f64 * secs as f64 / self.dur) as u64).saturating_add(256 << 10));
        let have = usize::from(st.start == 0 && st.end() >= need);
        drop(st);
        let mode = [SeekMode::Coarse, SeekMode::Accurate][have];
        let half = |i: usize, b: &u8| f64::from(*b) + i.min(1) as f64 / 2.0;
        let byte = |i: usize| self.toc.get(i).map_or(256.0, |b| half(i, b)) / 256.0;
        let at = ((target - self.roll) / self.dur * 100.0).clamp(0.0, 99.99);
        let (i, part) = (at as usize, at.fract());
        let shift = match self.toc.is_empty() || have == 1 {
            true => 0.0,
            false => (byte(i) * (1.0 - part) + byte(i + 1) * part - at / 100.0) * self.dur,
        };
        let target = target + shift;
        let (track_id, mut past) = (self.tid, self.dur > 0.0 && secs as f64 >= self.dur);
        let t = self.demux.tracks().iter().find(|t| t.id == track_id);
        let start = t.ok_or("invalid track")?.start_ts;
        let mut base = secs as f64;
        let mkv = self.demux.format_info().short_name == "matroska";
        let mut go = |back: f64| {
            let time = Time::try_from_secs_f64((target - self.roll - back).max(0.0));
            let ts = time.and_then(|t| self.tb.calc_timestamp(t));
            let ts = ts.ok_or(SymError::SeekError(SeekErrorKind::OutOfRange))?;
            let to = SeekTo::Timestamp {
                ts: ts.max(start),
                track_id,
            };
            let to = self.demux.seek(mode, to)?;
            Ok(self.tb.calc_time_saturating(to.actual_ts).as_secs_f64())
        };
        if !past {
            let mut to = go([0.0, 6.0][usize::from(mkv)]);
            if mkv && to.as_ref().is_ok_and(|at| *at > target + 0.1) {
                to = go(33.0);
            }
            self.aim = mkv.then_some(target);
            match to {
                Ok(at) if mkv && at > target + 0.1 => Err("The seek went past its target.")?,
                Ok(at) => {
                    self.skip = ((target - at.max(0.0)) * self.rate).round().max(0.0) as usize;
                    base = base.max(at - shift - self.delay);
                }
                Err(SymError::SeekError(SeekErrorKind::OutOfRange)) => past = true,
                Err(e) => Err(e)?,
            }
        }
        (self.dec)(None, &mut self.pcm)?;
        (self.rs, self.off, self.base, self.done, self.eof) = (None, 0, base, 0, past);
        self.pcm.clear();
        self.out.clear();
        Ok(())
    }

    fn moved(mut self, io: &Io, rate: u32, secs: f32) -> Result<Source, String> {
        let seq = self.net.st().len.is_none();
        if seq && self.dur > 0.0 && secs as f64 >= self.dur {
            let r = self.seek(self.dur as f32);
            return r.map(|()| self).map_err(|e| e.to_string());
        }
        if !seq && (self.seek(secs).is_ok() || stopped()) {
            return Ok(self);
        }
        let t = Track {
            transcoded: seq,
            ..self.track.clone()
        };
        Source::open(t, io, rate, secs, Net::new(AHEAD)).or_else(|e| match stopped() {
            true => Ok(self),
            false => Err(e),
        })
    }

    fn pos(&self) -> f32 {
        (self.base + self.done as f64 / self.rate) as f32
    }

    fn fill(&mut self, out: &mut [f32], rate: u32) -> Res<usize> {
        if rate != self.orate {
            (self.orate, self.rs) = (rate, None);
        }
        if self.orate as f64 == self.rate {
            self.rs = None;
        } else if self.rs.is_none() {
            let p = SincInterpolationParameters::new(128, WindowFunction::Blackman2)
                .interpolation(SincInterpolationType::Linear);
            let ratio = self.orate as f64 / self.rate;
            let rs = Async::new_sinc(ratio, 1.0, &p, CHUNK, 2, FixedAsync::Output)?;
            (self.lead, self.owed) = (rs.output_delay(), 0.0);
            self.rs = Some(rs);
        }
        let (gain, mut k) = (self.track.gain, 0);
        while k < out.len() {
            if self.out.is_empty() {
                let need = self.rs.as_ref().map_or(CHUNK, |r| r.input_frames_next()) * 2;
                if self.pcm.len() - self.off < need {
                    self.pcm.drain(..self.off);
                    self.off = 0;
                }
                while !self.eof && self.pcm.len() < need {
                    let p = match self.demux.next_packet() {
                        Err(SymError::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => None,
                        Err(SymError::ResetRequired) => {
                            let (tid, tb, _, sr, _, pre, dec) = codec(&*self.demux)?;
                            if sr != self.rate {
                                Err("The stream changed its sample rate.")?
                            }
                            (self.tid, self.tb, self.dec, self.skip) = (tid, tb, dec, pre.into());
                            continue;
                        }
                        r => r?,
                    };
                    let Some(p) = p else {
                        self.eof = true;
                        break;
                    };
                    if p.track_id != self.tid {
                        continue;
                    }
                    let n = self.pcm.len();
                    if let Some(to) = self.aim {
                        let at = self.tb.calc_time_saturating(p.pts).as_secs_f64();
                        self.skip = ((to - at) * self.rate).round().max(0.0) as usize;
                    }
                    match (self.dec)(Some(p), &mut self.pcm) {
                        Err(SymError::DecodeError(_) | SymError::IoError(_)) => continue,
                        r => self.skip = self.skip.saturating_sub(r?),
                    }
                    let k = (self.skip * 2).min(self.pcm.len() - n);
                    self.pcm.drain(n..n + k);
                    self.skip -= k / 2;
                    self.aim = self.aim.filter(|_| self.pcm.len() == n);
                    let left = (self.dur - self.base) * self.rate - self.done as f64;
                    let end = self.off + left.round().max(0.0) as usize * 2;
                    if self.trim && self.pcm.len() >= end {
                        self.pcm.truncate(end);
                        self.eof = true;
                    }
                }
                if let Some(rs) = &mut self.rs {
                    let avail = (self.pcm.len() - self.off) / 2;
                    if self.eof && avail == 0 && self.owed < 1.0 {
                        break;
                    }
                    let partial = avail < need / 2;
                    let idx = partial.then(|| Indexing::new().partial_len(avail));
                    self.out.resize(CHUNK * 2, 0.0);
                    let (nin, nout) = rs.process_into_buffer(
                        &InterleavedSlice::new(&self.pcm[self.off..], 2, avail)?,
                        &mut InterleavedSlice::new_mut(&mut self.out, 2, CHUNK)?,
                        idx.as_ref(),
                    )?;
                    let nin = nin.min(avail);
                    self.owed += nin as f64 * rs.resample_ratio();
                    (self.off, self.done) = (self.off + nin * 2, self.done + nin as u64);
                    let (drop, cap) = (self.lead.min(nout), self.owed.round().max(0.0) as usize);
                    let keep = (nout - drop).min(if partial { cap } else { nout });
                    (self.lead, self.owed) = (self.lead - drop, self.owed - keep as f64);
                    self.out.truncate((drop + keep) * 2);
                    self.out.drain(..drop * 2);
                    continue;
                }
            }
            let src = [&self.pcm[self.off..], &self.out][usize::from(!self.out.is_empty())];
            let m = src.len().min(out.len() - k);
            if m == 0 {
                break;
            }
            for (o, s) in out[k..k + m].iter_mut().zip(src) {
                *o = s * gain;
            }
            k += m;
            if self.out.is_empty() {
                (self.off, self.done) = (self.off + m, self.done + m as u64 / 2);
            } else {
                self.out.drain(..m);
            }
        }
        Ok(k / 2)
    }
}

#[derive(Default)]
struct Mixer {
    rate: u32,
    cur: Option<Source>,
    inc: Option<Source>,
    old: Option<Source>,
    fade: (usize, usize),
    pre: Pre,
    warm: Pre,
    bad: Option<String>,
    b: Vec<f32>,
}

impl Mixer {
    fn early(t: &Track, io: &Io, rate: u32, at: f32, warm: bool) -> Pre {
        let (io, net, track) = (io.clone(), t.net(), t.clone());
        let n = net.clone();
        let h = Opening::new(move || {
            let _runtime = io.0.enter();
            if warm {
                thread::park_timeout(Duration::from_millis(80));
            }
            Source::open(track, &io, rate, at, n)
        });
        Some((t.clone(), Some(h), net, at))
    }

    fn take_pre(pre: &mut Pre, io: &Io, rate: u32) -> Option<Result<Source, String>> {
        let (t, h, net, at) = pre.take()?;
        net.full();
        let s = match h {
            Some(mut h) => {
                h.worker().thread().unpark();
                match wait(&io.0, &mut h.result) {
                    Ok(r) => Some(r.unwrap_or_else(|_| Err("The audio worker stopped.".into()))),
                    Err(e) => {
                        *pre = Some((t, Some(h), net, at));
                        return Some(Err(e.to_string()));
                    }
                }
            }
            None => None,
        };
        let s = s.unwrap_or_else(|| Source::open(t.clone(), io, rate, at, Net::new(AHEAD)));
        Some(s.map(|s| Source { track: t, ..s }))
    }

    fn seek(&mut self, io: &Io, secs: f32) -> Result<(), String> {
        let c = self.inc.take().or(self.cur.take());
        self.cur = c.map(|c| c.moved(io, self.rate, secs)).transpose()?;
        Ok(())
    }

    fn step(&mut self, io: &Io, out: &mut [f32], cf: f32) -> Res<(usize, Option<Event>)> {
        let rate = self.rate;
        let Some(cur) = &mut self.cur else {
            return Ok((0, None));
        };
        let rem = cur.dur - cur.pos() as f64;
        let soon = rem <= LEAD + cf as f64;
        if let Some((t, None, ..)) = &self.pre
            && (soon || !t.transcoded)
        {
            self.pre = Self::early(t, io, rate, 0.0, false);
        }
        if let Some(p) = self.pre.as_ref().filter(|_| soon) {
            p.2.full();
        }
        let ready = self.pre.as_ref().and_then(|p| p.1.as_ref());
        let ready = ready.is_some_and(|h| h.worker().is_finished());
        let mut ev = None;
        let next = self.pre.as_ref().map(|p| p.0.duration as f64 / 2.0);
        let len = (cf as f64).min(cur.dur / 2.0);
        let len = len.min(next.filter(|&d| d > 0.0).unwrap_or(len));
        let fade = cf > 0.0 && cur.dur > 0.0 && rem <= len;
        if fade && self.inc.is_none() && ready {
            match Self::take_pre(&mut self.pre, io, rate) {
                Some(Ok(s)) => {
                    ev = Some(Event::Started(s.track.id.clone()));
                    self.fade = (0, (rem.max(0.05) * rate as f64) as usize);
                    self.inc = Some(s);
                }
                e => self.bad = e.and_then(Result::err).filter(|_| !stopped()),
            }
        }
        let n = cur.fill(out, rate)?;
        out[n * 2..].fill(0.0);
        if let Some(inc) = &mut self.inc {
            self.b.resize(out.len(), 0.0);
            let m = inc.fill(&mut self.b, rate)?;
            self.b[m * 2..].fill(0.0);
            let (pos, len) = self.fade;
            let (oc, bc) = (out.as_chunks_mut::<2>().0, self.b.as_chunks::<2>().0);
            for (i, (o, b)) in oc.iter_mut().zip(bc).enumerate() {
                let (s, c) = (((pos + i) as f32 / len as f32).min(1.0) * FRAC_PI_2).sin_cos();
                o.iter_mut().zip(b).for_each(|(o, b)| *o = *o * c + b * s);
            }
            self.fade.0 += out.len() / 2;
            if self.fade.0 >= len {
                self.old = std::mem::replace(&mut self.cur, self.inc.take());
            }
            return Ok((n.max(m), ev));
        }
        if n == out.len() / 2 {
            return Ok((n, ev));
        }
        self.old = self.cur.take();
        let bad = self.bad.take().map(Err);
        match bad.or_else(|| Self::take_pre(&mut self.pre, io, rate)) {
            Some(Ok(mut s)) => {
                let m = match s.fill(&mut out[n * 2..], rate) {
                    Err(_) if stopped() => 0,
                    m => m?,
                };
                let id = s.track.id.clone();
                self.cur = Some(s);
                Ok((n + m, Some(Event::Started(id))))
            }
            Some(Err(_)) if stopped() => {
                self.cur = self.old.take();
                Ok((n, None))
            }
            Some(Err(e)) => Ok((n, Some(Event::Error(e)))),
            None => Ok((n, Some(Event::Ended))),
        }
    }
}

#[doc(hidden)]
pub fn render(io: Io, tracks: Vec<Track>, rate: u32, at: f32, cf: f32) -> Res<Vec<f32>> {
    let _runtime = io.0.enter();
    let (mut mix, mut it) = (Mixer::default(), tracks.into_iter());
    mix.rate = rate;
    let first = it.next().ok_or("no tracks")?;
    mix.cur = Some(Source::open(first, &io, rate, at, Net::new(AHEAD))?);
    let pre = |t: Track| {
        let n = t.net();
        (t, None, n, 0.0)
    };
    mix.pre = it.next().map(pre);
    let (mut out, mut buf) = (Vec::new(), vec![0.0; CHUNK * 2]);
    while mix.cur.is_some() {
        while let Some((_, Some(h), ..)) = &mix.pre
            && !h.worker().is_finished()
        {
            thread::sleep(Duration::from_millis(1));
        }
        let (n, ev) = mix.step(&io, &mut buf, cf)?;
        match ev {
            Some(Event::Error(e)) => Err(e)?,
            Some(Event::Started(_)) => mix.pre = it.next().map(pre),
            _ => {}
        }
        out.extend_from_slice(&buf[..n * 2]);
    }
    Ok(out)
}

fn open(id: &str, want: u32, sh: &Arc<Shared>, tx: &Events) -> Res<(Stream, Producer<f32>, u32)> {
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

fn engine(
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

#[cfg(test)]
mod tests;
