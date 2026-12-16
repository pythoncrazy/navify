use super::*;
use std::cell::RefCell;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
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
    tail_start: u64,
    tail: Vec<u8>,
    tail_loading: bool,
    wanted: u64,
    ahead: u64,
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
        let net = Net::default();
        net.buffer().ahead = ahead;
        Arc::new(net)
    }

    pub fn buffer(&self) -> MutexGuard<'_, Buffer> {
        self.buffer.lock().expect("net lock")
    }

    pub fn load_full(&self) {
        if std::mem::replace(&mut self.buffer().ahead, AHEAD) != AHEAD {
            self.moved.notify_one();
        }
    }

    async fn jumped(&self) {
        while !self.buffer().jump {
            self.moved.notified().await;
        }
    }

    async fn live_audio_needed(&self) {
        let too_far = || {
            let buffer = self.buffer();
            let limit = buffer.wanted.saturating_add(AHEAD);
            buffer.len.is_none() && !buffer.jump && buffer.end() > limit
        };
        while too_far() {
            self.moved.notified().await;
        }
    }

    async fn next_range(&self, low: u64) -> Option<(u64, u64)> {
        loop {
            {
                let mut buffer = self.buffer();
                let len = buffer.len?;
                if std::mem::take(&mut buffer.jump) {
                    (buffer.start, buffer.data) = (buffer.wanted, Vec::new());
                }
                let (from, wanted) = (buffer.end(), buffer.wanted);
                let low = low.min(buffer.ahead / 2);
                if from < len && from < wanted.saturating_add(low) {
                    let ahead = if wanted >= from { AHEAD } else { buffer.ahead };
                    return Some((from, len.min(wanted.saturating_add(ahead)) - 1));
                }
            }
            self.moved.notified().await;
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct Span {
    pub start: u64,
    pub end: u64,
    pub total: u64,
}

impl Span {
    pub fn of(response: &Response) -> Option<Span> {
        if response.status() != StatusCode::PARTIAL_CONTENT {
            return None;
        }
        let header = response.headers().get(CONTENT_RANGE)?.to_str().ok()?;
        let (unit, range) = header.split_once(' ')?;
        let (bounds, total) = range.split_once('/')?;
        let (first, last) = bounds.split_once('-')?;
        let [start, last, total] = [first, last, total].map(|n| n.parse::<u64>().ok());
        let (start, end, total) = (start?, last?.checked_add(1)?, total?);
        let valid = unit.eq_ignore_ascii_case("bytes")
            && start < end
            && end <= total
            && response.content_length().is_none_or(|n| n == end - start);
        valid.then_some(Span { start, end, total })
    }
}

pub fn reusable(response: &Response) -> bool {
    let options = response.headers().get_all(CONNECTION).iter();
    response.version() == Version::HTTP_11
        && !options
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .any(|option| option.trim().eq_ignore_ascii_case("close"))
}

async fn keep_spare_connection(http: Client, url: Url) {
    if let Ok(mut response) = http.get(url).header(RANGE, "bytes=0-0").send().await
        && let Some(Span {
            start: 0, end: 1, ..
        }) = Span::of(&response)
    {
        drop(response.chunk().await);
    }
}

pub async fn connect(
    net: &Arc<Net>,
    http: &Client,
    url: &Url,
    ranged: bool,
    tasks: &mut JoinSet<()>,
) -> Res<Response> {
    let (started, ahead) = (Instant::now(), net.buffer().ahead);
    let mut request = http.get(url.clone());
    if ranged {
        request = request.header(RANGE, format!("bytes=0-{}", ahead - 1));
    }
    let response = request
        .send()
        .await
        .and_then(Response::error_for_status)
        .map_err(reqwest::Error::without_url)?;
    if !ranged {
        return Ok(response);
    }
    let (end, len) = match Span::of(&response) {
        Some(Span {
            start: 0,
            end,
            total,
        }) if end <= ahead => (end, total),
        _ if response.status() == StatusCode::PARTIAL_CONTENT => {
            return Err("The server sent an invalid audio range.".into());
        }
        _ => return Ok(response),
    };
    let mut buffer = net.buffer();
    (buffer.latency, buffer.len) = (started.elapsed().as_secs_f64(), Some(len));
    if end < len {
        (buffer.tail_start, buffer.tail_loading) = (len.saturating_sub(TAIL), true);
        tasks.spawn(fetch_tail(net.clone(), http.clone(), url.clone(), len));
        if reusable(&response) {
            tasks.spawn(keep_spare_connection(http.clone(), url.clone()));
        }
    }
    Ok(response)
}

async fn fetch_tail(net: Arc<Net>, http: Client, url: Url, len: u64) {
    let start = len.saturating_sub(TAIL);
    let mut tail = Vec::new();
    let request = http.get(url).header(RANGE, format!("bytes=-{TAIL}"));
    if let Ok(mut response) = request.send().await
        && Span::of(&response)
            == Some(Span {
                start,
                end: len,
                total: len,
            })
    {
        while let Ok(Some(chunk)) = response.chunk().await {
            if (tail.len() + chunk.len()) as u64 > len - start {
                tail.clear();
                break;
            }
            tail.extend_from_slice(&chunk);
        }
    }
    let mut buffer = net.buffer();
    if tail.len() as u64 == len - start {
        buffer.tail = tail;
    }
    buffer.tail_loading = false;
    net.arrived.notify_one();
}

pub async fn fetch(net: Arc<Net>, http: Client, url: Url, first: Response) {
    let (mut first, mut low) = (Some(first), AHEAD);
    while let Err(e) = download(&net, &http, &url, first.take(), &mut low).await {
        let mut buffer = net.buffer();
        let left = buffer.end().saturating_sub(buffer.wanted);
        if !buffer.jump && (buffer.len.is_none() || left < RETRY) {
            buffer.error = Some(e);
            break;
        }
        (low, buffer.byte_rate) = (left / 2, 0.0);
    }
    net.arrived.notify_one();
}

async fn download(
    net: &Net,
    http: &Client,
    url: &Url,
    mut first: Option<Response>,
    low: &mut u64,
) -> Result<(), String> {
    let text = |e: reqwest::Error| e.without_url().to_string();
    loop {
        let mut response = match first.take() {
            Some(response) => response,
            None => {
                let Some((from, to)) = net.next_range(*low).await else {
                    return Ok(());
                };
                let request = http.get(url.clone());
                let request = request.header(RANGE, format!("bytes={from}-{to}"));
                let started = Instant::now();
                let response = tokio::select! {
                    response = request.send() => response,
                    () = net.jumped() => continue,
                };
                net.buffer().latency = started.elapsed().as_secs_f64();
                let response = response
                    .and_then(Response::error_for_status)
                    .map_err(text)?;
                let len = net.buffer().len;
                if !Span::of(&response).is_some_and(|span| {
                    span.start == from && span.end <= to + 1 && Some(span.total) == len
                }) {
                    return Err("The server does not support range requests.".into());
                }
                response
            }
        };
        let size = Span::of(&response).map(|span| span.end - span.start);
        let (started, mut received) = (Instant::now(), 0);
        loop {
            let chunk = tokio::select! {
                chunk = response.chunk() => chunk.map_err(text)?,
                () = net.jumped() => break,
            };
            let Some(chunk) = chunk else {
                if size.is_some_and(|size| received < size) {
                    return Err("The audio range is incomplete.".into());
                }
                break;
            };
            {
                let mut buffer = net.buffer();
                if buffer.jump {
                    break;
                }
                received += chunk.len() as u64;
                if size.is_some_and(|size| received > size) {
                    return Err("The server sent too many audio bytes.".into());
                }
                buffer.data.extend_from_slice(&chunk);
                buffer.byte_rate =
                    received as f64 / (started.elapsed().as_secs_f64() + buffer.latency);
                let old = buffer.wanted.saturating_sub(BEHIND);
                let old = old.saturating_sub(buffer.start);
                let old = old.min(buffer.data.len() as u64);
                if old > BEHIND {
                    buffer.data.drain(..old as usize);
                    buffer.start += old;
                }
                *low = AHEAD;
                net.arrived.notify_one();
                let limit = buffer.wanted.saturating_add(buffer.ahead);
                if buffer.len.is_some() && buffer.end() > limit {
                    break;
                }
            }
            net.live_audio_needed().await;
        }
        let stopped_early = size.is_some_and(|size| received < size);
        let keep = stopped_early && reusable(&response);
        drop(response);
        if keep {
            tokio::spawn(keep_spare_connection(http.clone(), url.clone()));
        }
        let mut buffer = net.buffer();
        buffer.byte_rate = 0.0;
        buffer.eof |= buffer.len.is_none();
        if buffer.eof {
            return Ok(());
        }
    }
}

pub struct Http {
    pub net: Arc<Net>,
    pub pos: u64,
    pub _tasks: JoinSet<()>,
}

impl Read for Http {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let pos = self.pos;
        let mut buffer = self.net.buffer();
        if buffer.len.is_some_and(|len| pos >= len) {
            return Ok(0);
        }
        loop {
            let tail_len = match buffer.tail_loading {
                true => TAIL,
                false => buffer.tail.len() as u64,
            };
            let in_tail = (buffer.tail_start..buffer.tail_start + tail_len).contains(&pos)
                && !(buffer.start..buffer.end()).contains(&pos);
            if !in_tail {
                buffer.wanted = pos;
            }
            let (start, data) = match in_tail {
                true => (buffer.tail_start, &buffer.tail),
                false => (buffer.start, &buffer.data),
            };
            let ready = pos.checked_sub(start);
            let ready = ready.and_then(|skip| data.get(skip as usize..));
            if let Some(ready) = ready.filter(|data| !data.is_empty()) {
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
