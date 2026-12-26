use super::*;

pub const STALE_ERROR: Duration = Duration::from_secs(2);

pub struct Opening {
    worker: JoinHandle<Option<(Result<Source, String>, Instant)>>,
    stop: watch::Sender<Turn>,
    pub net: Arc<Net>,
}

impl Opening {
    fn new(
        io: &Io,
        net: Arc<Net>,
        delay: Duration,
        open: impl FnOnce(&Io) -> Result<Source, String> + Send + 'static,
    ) -> Opening {
        let (worker_io, turn) = (io.clone(), Turn::default());
        let (stop, mut turns) = watch::channel(turn);
        let worker = io.0.spawn_blocking(move || {
            if !delay.is_zero() {
                let wait = tokio::time::timeout(delay, turns.changed());
                let _ = worker_io.0.block_on(wait);
            }
            (*turns.borrow() == turn).then_some(())?;
            INTERRUPT.set(Some((turns, turn)));
            let opened = open(&worker_io);
            INTERRUPT.set(None);
            Some((opened, Instant::now()))
        });
        Opening { worker, stop, net }
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        self.stop.send_replace(Turn { play: 1, seek: 0 });
        self.worker.abort();
    }
}

pub struct Preload {
    pub track: Track,
    pub at: f32,
    pub opening: Option<Opening>,
}

impl Preload {
    pub fn new(track: Track, at: f32) -> Preload {
        let opening = None;
        Preload { track, at, opening }
    }

    pub fn rewind(source: Source, io: &Io) -> Preload {
        let (track, net, at) = (source.track.clone(), source.net.clone(), 0.0);
        let opening = Some(Opening::new(io, net, Duration::ZERO, move |io| {
            source.moved_to(io, 0.0)
        }));
        Preload { track, at, opening }
    }

    pub fn start(&mut self, io: &Io, delay: Duration) {
        if self.opening.is_some() {
            return;
        }
        let net = Net::new(match self.track.kbps {
            0 => WARM_AHEAD,
            kbps => (u64::from(kbps) * 500).clamp(64 << 10, WARM_AHEAD),
        });
        let (track, at, stream) = (self.track.clone(), self.at, net.clone());
        self.opening = Some(Opening::new(io, net, delay, move |io| {
            Source::open(track, io, at, stream)
        }));
    }

    pub fn is_open(&self) -> bool {
        self.opening.iter().any(|o| o.worker.is_finished())
    }

    pub fn take(slot: &mut Option<Preload>, io: &Io) -> Option<Result<Source, String>> {
        let mut preload = slot.take()?;
        let mut opened = None;
        if let Some(opening) = &mut preload.opening {
            opening.net.load_full();
            opening.stop.send_modify(|_| {});
            match wait(&mut opening.worker) {
                Ok(result) => match result.ok().flatten() {
                    Some((Ok(source), _)) => opened = Some(Ok(source)),
                    Some((Err(e), at)) if at.elapsed() <= STALE_ERROR => opened = Some(Err(e)),
                    _ => {}
                },
                Err(e) => {
                    *slot = Some(preload);
                    return Some(Err(e.to_string()));
                }
            }
        }
        let mut source = opened.unwrap_or_else(|| {
            Source::open(preload.track.clone(), io, preload.at, Net::new(AHEAD))
        });
        if let Ok(s) = &mut source {
            s.track = preload.track;
        } else if stopped() {
            *slot = Some(Preload::new(preload.track, preload.at));
        }
        Some(source)
    }
}
