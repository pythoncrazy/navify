use super::*;

pub(super) const TAIL: u64 = 64 * 1024;
pub(super) const AHEAD: u64 = 4 << 20;
pub(super) const BACK: u64 = 1 << 20;
pub(super) const IDLE: u64 = 256 << 10;
pub(super) const RETRY: u64 = 64 << 10;
pub(super) type Stop = (watch::Receiver<[u64; 2]>, [u64; 2]);
pub(super) struct Opening {
    worker: Option<JoinHandle<()>>,
    pub(super) result: oneshot::Receiver<Result<Source, String>>,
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
    pub(super) static STOP: RefCell<Option<Stop>> = const { RefCell::new(None) };
}

pub(super) fn stopped() -> bool {
    STOP.with_borrow(|s| s.as_ref().is_some_and(|(rx, at)| *rx.borrow() > *at))
}

pub(super) fn wait<T>(rt: &Handle, work: impl Future<Output = T>) -> std::io::Result<T> {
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
    pub(super) fn worker(&self) -> &JoinHandle<()> {
        self.worker.as_ref().expect("open thread")
    }

    pub(super) fn new(open: impl FnOnce() -> Result<Source, String> + Send + 'static) -> Self {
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

#[derive(Default)]
pub(super) struct Net0 {
    pub(super) start: u64,
    pub(super) data: Vec<u8>,
    pub(super) tail: (u64, Vec<u8>),
    pub(super) tailing: bool,
    pub(super) seen: Option<Vec<u8>>,
    pub(super) len: Option<u64>,
    want: u64,
    pub(super) ahead: u64,
    jump: bool,
    rate: f64,
    pub(super) ttfb: f64,
    pub(super) err: Option<String>,
    pub(super) eof: bool,
}

impl Net0 {
    pub(super) fn end(&self) -> u64 {
        self.start + self.data.len() as u64
    }
}

#[derive(Default)]
pub(super) struct Net(pub(super) Mutex<Net0>, pub(super) Notify, pub(super) Notify);

impl Net {
    pub(super) fn new(ahead: u64) -> Arc<Net> {
        let net = Net::default();
        net.st().ahead = ahead;
        Arc::new(net)
    }

    pub(super) fn st(&self) -> MutexGuard<'_, Net0> {
        self.0.lock().expect("net lock")
    }

    pub(super) fn full(&self) {
        if std::mem::replace(&mut self.st().ahead, AHEAD) != AHEAD {
            self.2.notify_one();
        }
    }
}

pub(super) fn range(r: &Response) -> Option<(u64, u64, u64)> {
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

pub(super) fn reusable(r: &Response) -> bool {
    r.version() == Version::HTTP_11
        && !r
            .headers()
            .get_all(CONNECTION)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .any(|token| token.trim().eq_ignore_ascii_case("close"))
}

pub(super) async fn spare(http: Client, url: Url) {
    if let Ok(mut r) = http.get(url).header(RANGE, "bytes=0-0").send().await
        && let Some((0, 1, _)) = range(&r)
    {
        drop(r.chunk().await);
    }
}

pub(super) async fn fetch(net: Arc<Net>, http: Client, url: Url, first: Response) {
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

pub(super) struct Http {
    pub(super) net: Arc<Net>,
    pub(super) pos: u64,
    pub(super) _task: JoinSet<()>,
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
