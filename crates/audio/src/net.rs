use super::*;
use std::cell::RefCell;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::ops::Range;
use std::sync::{Mutex, MutexGuard};

use reqwest::header::{CONNECTION, CONTENT_RANGE, RANGE};
use reqwest::{Response, StatusCode, Version};
use symphonia::core::io::MediaSource;
use tokio::sync::Notify;

const TAIL: u64 = 64 << 10;
const BEHIND: u64 = 1 << 20;
const RETRY: u64 = 64 << 10;
pub const AHEAD: u64 = 4 << 20;
pub const WARM_AHEAD: u64 = 256 << 10;

#[derive(Clone, Copy, Default, PartialEq, PartialOrd)]
pub struct Turn {
    pub play: u64,
    pub seek: u64,
}

#[derive(Clone)]
pub struct Interrupt {
    pub turns: watch::Receiver<Turn>,
    pub turn: Turn,
}

thread_local! {
    pub static INTERRUPT: RefCell<Option<Interrupt>> = const { RefCell::new(None) };
}

pub fn stopped() -> bool {
    INTERRUPT.with_borrow(|i| i.as_ref().is_some_and(|i| *i.turns.borrow() > i.turn))
}

pub fn wait<T>(rt: &Handle, work: impl Future<Output = T>) -> std::io::Result<T> {
    let Some(Interrupt { mut turns, turn }) = INTERRUPT.with_borrow(Clone::clone) else {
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
        let buffer = Buffer {
            ahead,
            refill_below: AHEAD,
            ..Buffer::default()
        };
        Arc::new(Net {
            buffer: Mutex::new(buffer),
            ..Net::default()
        })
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
    let mut options = response.headers().get_all(CONNECTION).iter();
    response.version() == Version::HTTP_11
        && !options.any(|value| {
            let mut options = value.to_str().unwrap_or_default().split(',');
            options.any(|option| option.trim().eq_ignore_ascii_case("close"))
        })
}

#[derive(Clone)]
pub struct Remote {
    pub net: Arc<Net>,
    pub http: Client,
    pub url: Url,
}

impl Remote {
    async fn get(&self, range: Option<String>) -> reqwest::Result<Response> {
        let mut request = self.http.get(self.url.clone());
        if let Some(range) = range {
            request = request.header(RANGE, format!("bytes={range}"));
        }
        let response = request.send().await;
        response
            .and_then(Response::error_for_status)
            .map_err(reqwest::Error::without_url)
    }

    async fn keep_spare_connection(self) {
        if let Ok(mut response) = self.get(Some("0-0".into())).await
            && content_range(&response).is_some_and(|(bytes, _)| bytes == (0..1))
        {
            drop(response.chunk().await);
        }
    }

    pub async fn connect(&self, ranged: bool, tasks: &mut JoinSet<()>) -> Res<Response> {
        let (started, ahead) = (Instant::now(), self.net.buffer().ahead);
        let range = ranged.then(|| format!("0-{}", ahead - 1));
        let response = self.get(range).await?;
        let (end, len) = match content_range(&response) {
            _ if !ranged => return Ok(response),
            Some((bytes, len)) if bytes.start == 0 && bytes.end <= ahead => (bytes.end, len),
            _ if response.status() == StatusCode::PARTIAL_CONTENT => {
                return Err("The server sent an invalid audio range.".into());
            }
            _ => return Ok(response),
        };
        let mut buffer = self.net.buffer();
        (buffer.latency, buffer.len) = (started.elapsed().as_secs_f64(), Some(len));
        if end < len {
            buffer.tail = Some(Vec::new());
            tasks.spawn(self.clone().fetch_tail(len));
            if reusable(&response) {
                tasks.spawn(self.clone().keep_spare_connection());
            }
        }
        Ok(response)
    }

    async fn fetch_tail(self, len: u64) {
        let (start, mut tail) = (len.saturating_sub(TAIL), None);
        if let Ok(response) = self.get(Some(format!("-{TAIL}"))).await
            && content_range(&response) == Some((start..len, len))
            && let Ok(body) = response.bytes().await
        {
            tail = Some(body.to_vec()).filter(|body| body.len() as u64 == len - start);
        }
        self.net.buffer().tail = tail;
        self.net.arrived.notify_one();
    }

    pub async fn fetch(self, first: Response) {
        let mut first = Some(first);
        while let Err(e) = self.download(first.take()).await {
            let mut buffer = self.net.buffer();
            let left = buffer.end().saturating_sub(buffer.wanted);
            if !buffer.jump && (buffer.len.is_none() || left < RETRY) {
                buffer.error = Some(e);
                break;
            }
            (buffer.refill_below, buffer.byte_rate) = (left / 2, 0.0);
        }
        self.net.arrived.notify_one();
    }

    async fn download(&self, first: Option<Response>) -> Result<(), String> {
        if let Some(response) = first {
            self.receive(response).await?;
        }
        while let Some((from, to)) = self.next_range().await {
            let started = Instant::now();
            let response = tokio::select! {
                response = self.get(Some(format!("{from}-{to}"))) => response,
                () = self.net.jumped() => continue,
            };
            self.net.buffer().latency = started.elapsed().as_secs_f64();
            let response = response.map_err(|e| e.to_string())?;
            let len = self.net.buffer().len;
            if !content_range(&response).is_some_and(|(bytes, total)| {
                bytes.start == from && bytes.end <= to + 1 && Some(total) == len
            }) {
                return Err("The server does not support range requests.".into());
            }
            self.receive(response).await?;
        }
        Ok(())
    }

    async fn next_range(&self) -> Option<(u64, u64)> {
        let range = |buffer: &mut Buffer| {
            let Some(len) = buffer.len else {
                return Some(None);
            };
            if std::mem::take(&mut buffer.jump) {
                (buffer.start, buffer.data) = (buffer.wanted, Vec::new());
            }
            let (from, wanted) = (buffer.end(), buffer.wanted);
            let refill_below = buffer.refill_below.min(buffer.ahead / 2);
            let ahead = if wanted >= from { AHEAD } else { buffer.ahead };
            (from < len && from < wanted.saturating_add(refill_below))
                .then(|| Some((from, len.min(wanted.saturating_add(ahead)) - 1)))
        };
        self.net.wait_until(range).await
    }

    async fn receive(&self, mut response: Response) -> Result<(), String> {
        let size = content_range(&response).map(|(bytes, _)| bytes.end - bytes.start);
        let (started, mut received) = (Instant::now(), 0);
        loop {
            let chunk = tokio::select! {
                chunk = response.chunk() => chunk.map_err(|e| e.without_url().to_string())?,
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
        let stopped_early = size.is_some_and(|size| received < size);
        let keep = stopped_early && reusable(&response);
        drop(response);
        if keep {
            tokio::spawn(self.clone().keep_spare_connection());
        }
        let mut buffer = self.net.buffer();
        (buffer.byte_rate, buffer.eof) = (0.0, buffer.len.is_none());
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
            let ready = pos
                .checked_sub(start)
                .and_then(|skip| data.get(skip as usize..))
                .filter(|data| !data.is_empty());
            if let Some(ready) = ready {
                let n = out.len().min(ready.len());
                out[..n].copy_from_slice(&ready[..n]);
                let end = buffer.end();
                if !in_tail
                    && end - pos < buffer.ahead / 2
                    && buffer.len.is_none_or(|len| end < len)
                {
                    self.net.moved.notify_one();
                }
                if pos == 0 && out.get(4..8) != Some(b"ftyp") {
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
                    true => buffer.byte_rate * buffer.latency + 65536.0,
                    false => 16384.0,
                };
                let far = pos.wrapping_sub(buffer.end()) as f64 > near;
                buffer.jump |= buffer.len.is_some() && far;
                self.net.moved.notify_one();
            }
            drop(buffer);
            wait(&Handle::current(), self.net.arrived.notified())?;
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
