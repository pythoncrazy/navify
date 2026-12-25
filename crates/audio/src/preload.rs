use super::*;

const WARM_SECS: u64 = 4;
const WARM_MIN: u64 = 64 << 10;

pub struct Opening {
    worker: JoinHandle<()>,
    result: oneshot::Receiver<Result<Source, String>>,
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
        let (sender, result) = oneshot::channel();
        let (stop, mut turns) = watch::channel(turn);
        let worker = io.0.spawn_blocking(move || {
            if !delay.is_zero() {
                let wait = tokio::time::timeout(delay, turns.changed());
                let _ = worker_io.0.block_on(wait);
            }
            if *turns.borrow() == turn {
                INTERRUPT.set(Some((turns, turn)));
                let opened = open(&worker_io);
                INTERRUPT.set(None);
                let _ = sender.send(opened);
            }
        });
        Opening {
            worker,
            result,
            stop,
            net,
        }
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
            kbps => (u64::from(kbps) * 1000 / 8 * WARM_SECS).clamp(WARM_MIN, WARM_AHEAD),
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
            match wait(&mut opening.result) {
                Ok(result) => opened = result.ok().and_then(Result::ok),
                Err(e) => {
                    *slot = Some(preload);
                    return Some(Err(e.to_string()));
                }
            }
        }
        let mut source = opened.map(Ok).unwrap_or_else(|| {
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
