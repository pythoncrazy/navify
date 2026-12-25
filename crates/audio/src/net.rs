use super::*;
use std::cell::RefCell;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::ops::Range;
use std::sync::{Mutex, MutexGuard};

use reqwest::header::{CONNECTION, CONTENT_RANGE, CONTENT_TYPE, RANGE};
use reqwest::{Response, StatusCode, Version};
use symphonia::core::io::MediaSource;
use tokio::sync::Notify;

const TAIL: u64 = 64 << 10;
const BEHIND: u64 = 1 << 20;
const RETRY: u64 = 64 << 10;
const MAX_RETRIES: u32 = 8;
const NEAR: u64 = 64 << 10;
const NEAR_UNMEASURED: u64 = 16 << 10;
const MATROSKA: &[u8] = &[0x1a, 0x45, 0xdf, 0xa3];
pub const AHEAD: u64 = 4 << 20;
pub const WARM_AHEAD: u64 = 256 << 10;

#[derive(Clone, Copy, Default, PartialEq, PartialOrd)]
pub struct Turn {
    pub play: u64,
    pub seek: u64,
}

type Interrupt = Option<(watch::Receiver<Turn>, Turn)>;

thread_local! {
    pub static INTERRUPT: RefCell<Interrupt> = const { RefCell::new(None) };
}

pub fn stopped() -> bool {
    INTERRUPT.with_borrow(|i| matches!(i, Some((turns, turn)) if *turns.borrow() > *turn))
}

pub fn wait<T>(work: impl Future<Output = T>) -> std::io::Result<T> {
    let rt = Handle::current();
    let Some((mut turns, turn)) = INTERRUPT.with_borrow(Clone::clone) else {
        return Ok(rt.block_on(work));
    };
    rt.block_on(async {
        tokio::select! {
            biased;
            _ = turns.wait_for(|t| *t > turn) => Err(ErrorKind::ConnectionAborted.into()),
            value = work => Ok(value),
        }
    })
}

#[derive(Default)]
pub struct Buffer {
    pub start: u64,
    pub data: Vec<u8>,
    pub len: Option<u64>,
    pub probed: Option<Vec<u8>>,
    pub error: Option<String>,
    pub eof: bool,
    tail: Option<Vec<u8>>,
    wanted: u64,
    ahead: u64,
    refill_below: u64,
    jump: bool,
    byte_rate: f64,
    latency: f64,
    retries: u32,
}

impl Buffer {
    pub fn end(&self) -> u64 {
        self.start + self.data.len() as u64
    }
}

#[derive(Default)]
pub struct Net {
    buffer: Mutex<Buffer>,
    arrived: Notify,
    moved: Notify,
}

impl Net {
    pub fn new(ahead: u64) -> Arc<Net> {
        let net = Arc::<Net>::default();
        let mut buffer = net.buffer();
        (buffer.ahead, buffer.refill_below) = (ahead, AHEAD);
        drop(buffer);
        net
    }

    pub fn buffer(&self) -> MutexGuard<'_, Buffer> {
        self.buffer.lock().expect("net lock")
    }

    pub fn load_full(&self) {
        if std::mem::replace(&mut self.buffer().ahead, AHEAD) != AHEAD {
            self.moved.notify_one();
        }
    }

    async fn wait_until<T>(&self, ready: impl Fn(&mut Buffer) -> Option<T>) -> T {
        loop {
            if let Some(value) = ready(&mut self.buffer()) {
                return value;
            }
            self.moved.notified().await;
        }
    }

    async fn jumped(&self) {
        self.wait_until(|buffer| buffer.jump.then_some(())).await;
    }
}

pub fn content_range(response: &Response) -> Option<(Range<u64>, u64)> {
    let header = response.headers().get(CONTENT_RANGE)?.to_str().ok()?;
    let (unit, range) = header.split_once(' ')?;
    let (range, total) = range.split_once('/')?;
    let (first, last) = range.split_once('-')?;
    let [first, last, total] = [first, last, total].map(|n| n.parse::<u64>().ok());
    let (bytes, total) = (first?..last?.checked_add(1)?, total?);
    let size = bytes.end.checked_sub(bytes.start)?;
    let valid = response.status() == StatusCode::PARTIAL_CONTENT
        && unit.eq_ignore_ascii_case("bytes")
        && (size > 0 && bytes.end <= total)
        && response.content_length().is_none_or(|n| n == size);
    valid.then_some((bytes, total))
}

pub fn reusable(response: &Response) -> bool {
    let values = response.headers().get_all(CONNECTION).iter();
    let mut options = values.flat_map(|value| value.to_str().unwrap_or_default().split(','));
    response.version() == Version::HTTP_11
        && !options.any(|option| option.trim().eq_ignore_ascii_case("close"))
}

#[derive(Clone)]
pub struct Remote {
    pub net: Arc<Net>,
    pub http: Client,
    pub url: Url,
}

pub fn net_error(e: &reqwest::Error) -> String {
    let text = match e.status() {
        Some(status) => return format!("The server returned HTTP {}.", status.as_u16()),
        None if e.is_timeout() => return "The request timed out.".into(),
        None if e.is_connect() => "Could not connect to the server.",
        None if e.is_redirect() => "The server redirected the request.",
        None => "The request failed.",
    };
    let mut cause = e.source();
    while let Some(next) = cause.and_then(Error::source) {
        cause = Some(next);
    }
    cause.map_or_else(|| text.into(), |cause| format!("{text} {cause}."))
}

impl Remote {
    async fn get(&self, range: Option<String>) -> Result<Response, String> {
        let mut request = self.http.get(self.url.clone());
        if let Some(range) = range {
            request = request.header(RANGE, format!("bytes={range}"));
        }
        let response = request.send().await.and_then(Response::error_for_status);
        response.map_err(|e| net_error(&e))
    }

    async fn keep_spare_connection(self) {
        if let Ok(mut response) = self.get(Some("0-0".into())).await
            && content_range(&response).is_some_and(|(bytes, _)| bytes == (0..1))
        {
            drop(response.chunk().await);
        }
    }

    pub async fn connect(&self, ranged: bool) -> Res<Response> {
        let (started, ahead) = (Instant::now(), self.net.buffer().ahead);
        let range = ranged.then(|| format!("0-{}", ahead - 1));
        let response = self.get(range).await?;
        let kind = response.headers().get(CONTENT_TYPE);
        if kind.is_some_and(|kind| kind.as_bytes().starts_with(b"application/json")) {
            let text = response.text().await.map_err(|e| net_error(&e))?;
            return Err(text.into());
        }
        if !ranged || response.status() != StatusCode::PARTIAL_CONTENT {
            return Ok(response);
        }
        let range = content_range(&response).filter(|(b, _)| b.start == 0 && b.end <= ahead);
        let (_, len) = range.ok_or("The server sent an invalid audio range.")?;
        let mut buffer = self.net.buffer();
        (buffer.latency, buffer.len) = (started.elapsed().as_secs_f64(), Some(len));
        Ok(response)
    }

    pub fn fetch_tail(&self, head: &[u8], tasks: &mut JoinSet<()>) {
        let atom = |at: usize| head.get(at..at + 8).map(|a| a.split_at(4));
        let late_moov = |(size, kind): (&[u8], _)| {
            let next = u32::from_be_bytes(size.try_into().expect("4 bytes")) as usize;
            kind == b"ftyp" && atom(next).is_none_or(|(_, kind)| kind != b"moov")
        };
        let reads_end = atom(0).is_some_and(late_moov)
            || head.starts_with(b"OggS")
            || head.starts_with(MATROSKA);
        let mut buffer = self.net.buffer();
        if let Some(len) = buffer.len.filter(|&len| reads_end && len > 2 * TAIL) {
            buffer.tail = Some(Vec::new());
            tasks.spawn(self.clone().tail(len));
        }
    }

    async fn tail(self, len: u64) {
        let (start, mut tail) = (len.saturating_sub(TAIL), None);
        if let Ok(response) = self.get(Some(format!("-{TAIL}"))).await
            && content_range(&response) == Some((start..len, len))
            && let Ok(body) = response.bytes().await
            && body.len() as u64 == len - start
        {
            tail = Some(body.to_vec());
        }
        self.net.buffer().tail = tail;
        self.net.arrived.notify_one();
    }

    pub async fn fetch(self, first: Response) {
        let mut first = Some(first);
        while let Err(e) = self.download(first.take()).await {
            let mut buffer = self.net.buffer();
            let left = buffer.end().saturating_sub(buffer.wanted);
            let thin = left < RETRY && buffer.byte_rate == 0.0;
            if buffer.jump {
                buffer.retries = 0;
            } else {
                buffer.retries += 1;
                if buffer.len.is_none() || thin || buffer.retries > MAX_RETRIES {
                    buffer.error = Some(e);
                    break;
                }
            }
            (buffer.refill_below, buffer.byte_rate) = ((left / 2).max(RETRY), 0.0);
        }
        self.net.arrived.notify_one();
    }

    async fn download(&self, first: Option<Response>) -> Result<(), String> {
        if let Some(response) = first {
            self.receive(response).await?;
        }
        let Some(len) = self.net.buffer().len else {
            return Ok(());
        };
        let next_range = |buffer: &mut Buffer| {
            let jumped = std::mem::take(&mut buffer.jump);
            if jumped {
                (buffer.start, buffer.data, buffer.refill_below) =
                    (buffer.wanted, Vec::new(), AHEAD);
            }
            let (from, wanted) = (buffer.end(), buffer.wanted);
            let refill_below = buffer.refill_below.min(buffer.ahead / 2);
            let stalled = wanted >= from && !jumped;
            let ahead = if stalled { AHEAD } else { buffer.ahead };
            (from < len && from < wanted.saturating_add(refill_below))
                .then(|| (from, len.min(wanted.saturating_add(ahead)) - 1))
        };
        loop {
            let (from, to) = self.net.wait_until(next_range).await;
            let started = Instant::now();
            let response = tokio::select! {
                response = self.get(Some(format!("{from}-{to}"))) => response,
                () = self.net.jumped() => continue,
            };
            self.net.buffer().latency = started.elapsed().as_secs_f64();
            let response = response?;
            if !content_range(&response).is_some_and(|(bytes, total)| {
                bytes.start == from && bytes.end <= to + 1 && total == len
            }) {
                return Err("The server does not support range requests.".into());
            }
            self.receive(response).await?;
        }
    }

    async fn receive(&self, mut response: Response) -> Result<(), String> {
        let size = content_range(&response).map(|(bytes, _)| bytes.end - bytes.start);
        let (started, mut received) = (Instant::now(), 0);
        loop {
            let chunk = tokio::select! {
                chunk = response.chunk() => chunk.map_err(|e| net_error(&e))?,
                () = self.net.jumped() => break,
            };
            let Some(chunk) = chunk else {
                if size.is_some_and(|size| received < size) {
                    return Err("The audio range is incomplete.".into());
                }
                break;
            };
            {
                let mut buffer = self.net.buffer();
                if buffer.jump {
                    break;
                }
                received += chunk.len() as u64;
                if size.is_some_and(|size| received > size) {
                    return Err("The server sent too many audio bytes.".into());
                }
                buffer.data.extend_from_slice(&chunk);
                let seconds = started.elapsed().as_secs_f64() + buffer.latency;
                buffer.byte_rate = received as f64 / seconds;
                let old = buffer.wanted.saturating_sub(BEHIND + buffer.start);
                let old = old.min(buffer.data.len() as u64);
                if old > BEHIND {
                    buffer.data.drain(..old as usize);
                    buffer.start += old;
                }
                buffer.refill_below = AHEAD;
                self.net.arrived.notify_one();
                let limit = buffer.wanted.saturating_add(buffer.ahead);
                if buffer.len.is_some() && buffer.end() > limit {
                    break;
                }
            }
            let live_audio_needed = |buffer: &mut Buffer| {
                let near = buffer.end() <= buffer.wanted.saturating_add(AHEAD);
                (buffer.len.is_some() || buffer.jump || near).then_some(())
            };
            self.net.wait_until(live_audio_needed).await;
        }
        let tail_due = self.net.buffer().tail.as_ref().is_some_and(Vec::is_empty);
        let keep = reusable(&response) && size.is_some_and(|size| received < size);
        drop(response);
        if keep && !tail_due {
            tokio::spawn(self.clone().keep_spare_connection());
        }
        let mut buffer = self.net.buffer();
        (buffer.byte_rate, buffer.eof, buffer.retries) = (0.0, buffer.len.is_none(), 0);
        Ok(())
    }
}

#[derive(Clone)]
pub struct Http {
    pub net: Arc<Net>,
    pub pos: u64,
    pub _tasks: Arc<JoinSet<()>>,
}

impl Read for Http {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let pos = self.pos;
        let mut buffer = self.net.buffer();
        if out.is_empty() || buffer.len.is_some_and(|len| pos >= len) {
            return Ok(0);
        }
        let tail_start = buffer.len.unwrap_or(0).saturating_sub(TAIL);
        loop {
            let in_tail = buffer.tail.is_some()
                && pos >= tail_start
                && !(buffer.start..buffer.end()).contains(&pos);
            if !in_tail {
                buffer.wanted = pos;
            }
            let (start, data) = match &buffer.tail {
                Some(tail) if in_tail => (tail_start, tail),
                _ => (buffer.start, &buffer.data),
            };
            let ready = data.get(pos.wrapping_sub(start) as usize..);
            if let Some(mut ready) = ready.filter(|data| !data.is_empty()) {
                let n = ready.read(out)?;
                let end = buffer.end();
                if !in_tail
                    && end - pos < buffer.ahead / 2
                    && buffer.len.is_none_or(|len| end < len)
                {
                    self.net.moved.notify_one();
                }
                if pos == 0 && out[..n].get(4..8).is_some_and(|tag| tag != b"ftyp") {
                    buffer.probed = None;
                }
                if let Some(probed) = &mut buffer.probed {
                    probed.extend_from_slice(&out[..n]);
                }
                self.pos += n as u64;
                return Ok(n);
            }
            if let Some(e) = &buffer.error {
                return Err(std::io::Error::other(e.clone()));
            }
            if buffer.len.is_none() && pos < buffer.start {
                return Err(ErrorKind::Unsupported.into());
            }
            if buffer.eof {
                return Ok(0);
            }
            if !in_tail {
                let near = match buffer.byte_rate > 0.0 {
                    true => buffer.byte_rate * buffer.latency + NEAR as f64,
                    false => NEAR_UNMEASURED as f64,
                };
                let far = pos.wrapping_sub(buffer.end()) as f64 > near;
                buffer.jump |= buffer.len.is_some() && far;
                self.net.moved.notify_one();
            }
            drop(buffer);
            wait(self.net.arrived.notified())?;
            buffer = self.net.buffer();
        }
    }
}

impl Seek for Http {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let len = self.byte_len().ok_or(ErrorKind::Unsupported);
        self.pos = match pos {
            SeekFrom::Start(pos) => pos,
            SeekFrom::Current(delta) => self.pos.saturating_add_signed(delta),
            SeekFrom::End(delta) => len?.saturating_add_signed(delta),
        };
        Ok(self.pos)
    }
}

impl MediaSource for Http {
    fn is_seekable(&self) -> bool {
        self.byte_len().is_some()
    }

    fn byte_len(&self) -> Option<u64> {
        self.net.buffer().len
    }
}
