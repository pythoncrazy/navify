use super::*;
use std::cell::RefCell;
use std::io::Read;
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
    pub error: Option<String>,
    pub eof: bool,
    pub tail: Option<Vec<u8>>,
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
        if replace(&mut self.buffer().ahead, AHEAD) != AHEAD {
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
    let cause = std::iter::successors(e.source(), |e| (*e).source()).last();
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

    pub async fn connect(&self, ranged: bool) -> Res<Response> {
        let (started, ahead) = (Instant::now(), self.net.buffer().ahead);
        let response = self.get(ranged.then(|| format!("0-{}", ahead - 1))).await?;
        let kind = response.headers().get(CONTENT_TYPE);
        if kind.is_some_and(|k| k.as_bytes().starts_with(b"application/json")) {
            return Err(response.text().await.map_err(|e| net_error(&e))?.into());
        }
        if ranged && response.status() == StatusCode::PARTIAL_CONTENT {
            let range = content_range(&response).filter(|(b, _)| b.start == 0 && b.end <= ahead);
            let (_, len) = range.ok_or("The server sent an invalid audio range.")?;
            let mut buffer = self.net.buffer();
            (buffer.latency, buffer.len) = (started.elapsed().as_secs_f64(), Some(len));
        }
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
        let Some(len) = buffer.len.filter(|&len| reads_end && len > 2 * TAIL) else {
            return;
        };
        buffer.tail = Some(Vec::new());
        let remote = self.clone();
        tasks.spawn(async move {
            let (start, mut tail) = (len.saturating_sub(TAIL), None);
            if let Ok(r) = remote.get(Some(format!("-{TAIL}"))).await
                && content_range(&r) == Some((start..len, len))
                && let Ok(body) = r.bytes().await
                && body.len() as u64 == len - start
            {
                tail = Some(body.to_vec());
            }
            remote.net.buffer().tail = tail;
            remote.net.arrived.notify_one();
        });
    }

    pub async fn fetch(self, first: Response) {
        let mut first = Some(first);
        while let Err(e) = self.download(first.take()).await {
            let mut b = self.net.buffer();
            let left = b.end().saturating_sub(b.wanted);
            let thin = left < RETRY && b.byte_rate == 0.0;
            b.retries = if b.jump { 0 } else { b.retries + 1 };
            if !b.jump && (b.len.is_none() || thin || b.retries > MAX_RETRIES) {
                b.error = Some(e);
                break;
            }
            (b.refill_below, b.byte_rate) = ((left / 2).max(RETRY), 0.0);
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
        let next_range = |b: &mut Buffer| {
            let jumped = take(&mut b.jump);
            if jumped {
                (b.start, b.data, b.refill_below) = (b.wanted, Vec::new(), AHEAD);
            }
            let (from, wanted) = (b.end(), b.wanted);
            let ahead = match wanted >= from && !jumped {
                true => AHEAD,
                false => b.ahead,
            };
            (from < len && from < wanted.saturating_add(b.refill_below.min(b.ahead / 2)))
                .then(|| (from, len.min(wanted.saturating_add(ahead)) - 1))
        };
        loop {
            let (from, to) = self.net.wait_until(next_range).await;
            let started = Instant::now();
            let response = tokio::select! {
                response = self.get(Some(format!("{from}-{to}"))) => response,
                () = self.net.wait_until(|b| b.jump.then_some(())) => continue,
            };
            self.net.buffer().latency = started.elapsed().as_secs_f64();
            let response = response?;
            let valid = content_range(&response)
                .is_some_and(|(b, total)| b.start == from && b.end <= to + 1 && total == len);
            if !valid {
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
                () = self.net.wait_until(|b| b.jump.then_some(())) => break,
            };
            let Some(chunk) = chunk else {
                if size.is_some_and(|size| received < size) {
                    return Err("The audio range is incomplete.".into());
                }
                break;
            };
            let live = {
                let mut b = self.net.buffer();
                if b.jump {
                    break;
                }
                received += chunk.len() as u64;
                if size.is_some_and(|size| received > size) {
                    return Err("The server sent too many audio bytes.".into());
                }
                b.data.extend_from_slice(&chunk);
                b.byte_rate = received as f64 / (started.elapsed().as_secs_f64() + b.latency);
                let old = (b.data.len() as u64).min(b.wanted.saturating_sub(BEHIND + b.start));
                if old > BEHIND {
                    b.data.drain(..old as usize);
                    b.start += old;
                }
                b.refill_below = AHEAD;
                self.net.arrived.notify_one();
                if b.len.is_some() && b.end() > b.wanted.saturating_add(b.ahead) {
                    break;
                }
                b.len.is_none()
            };
            if live {
                let near = |b: &mut Buffer| {
                    (b.jump || b.end() <= b.wanted.saturating_add(AHEAD)).then_some(())
                };
                self.net.wait_until(near).await;
            }
        }
        let tail_due = self.net.buffer().tail.as_ref().is_some_and(Vec::is_empty);
        let keep = !tail_due && reusable(&response) && size.is_some_and(|size| received < size);
        drop(response);
        if keep {
            let remote = self.clone();
            tokio::spawn(async move {
                if let Ok(mut r) = remote.get(Some("0-0".into())).await
                    && content_range(&r).is_some_and(|(bytes, _)| bytes == (0..1))
                {
                    drop(r.chunk().await);
                }
            });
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
            let b = &mut *buffer;
            let in_tail =
                b.tail.is_some() && pos >= tail_start && !(b.start..b.end()).contains(&pos);
            if !in_tail {
                b.wanted = pos;
            }
            let (start, data) = match &b.tail {
                Some(tail) if in_tail => (tail_start, tail),
                _ => (b.start, &b.data),
            };
            let ready = data.get(pos.wrapping_sub(start) as usize..);
            if let Some(mut ready) = ready.filter(|data| !data.is_empty()) {
                let n = ready.read(out)?;
                let end = b.end();
                if !in_tail && end - pos < b.ahead / 2 && b.len.is_none_or(|l| end < l) {
                    self.net.moved.notify_one();
                }
                self.pos += n as u64;
                return Ok(n);
            }
            match (&b.error, b.len, b.eof) {
                (Some(e), _, _) => return Err(std::io::Error::other(e.clone())),
                (None, None, _) if pos < b.start => return Err(ErrorKind::Unsupported.into()),
                (None, _, true) => return Ok(0),
                _ => {}
            }
            if !in_tail {
                let near = match b.byte_rate > 0.0 {
                    true => b.byte_rate * b.latency + NEAR as f64,
                    false => NEAR_UNMEASURED as f64,
                };
                b.jump |= b.len.is_some() && pos.wrapping_sub(b.end()) as f64 > near;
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
