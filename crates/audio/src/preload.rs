use super::*;

const WARM_SECS: u64 = 4;
const WARM_MIN: u64 = 64 << 10;

pub struct Opening {
    worker: JoinHandle<()>,
    result: oneshot::Receiver<Result<Source, String>>,
    stop: watch::Sender<Turn>,
    wake: Sender<()>,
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
        let (stop, turns) = watch::channel(turn);
        let (wake, delay_wake) = channel();
        let worker = io.0.spawn_blocking(move || {
            if !delay.is_zero() {
                let _ = delay_wake.recv_timeout(delay);
            }
            if *turns.borrow() > turn {
                return;
            }
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    INTERRUPT.set(None);
                }
            }
            let _reset = Reset;
            INTERRUPT.set(Some((turns, turn)));
            let _ = sender.send(open(&worker_io));
        });
        Opening {
            worker,
            result,
            stop,
            wake,
            net,
        }
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        self.stop.send_replace(Turn { play: 1, seek: 0 });
        let _ = self.wake.send(());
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
            let _ = opening.wake.send(());
            match wait(&mut opening.result) {
                Ok(result) => opened = result.ok().and_then(Result::ok),
                Err(e) => {
                    *slot = Some(preload);
                    return Some(Err(e.to_string()));
                }
            }
        }
        let source = opened.map(Ok).unwrap_or_else(|| {
            Source::open(preload.track.clone(), io, preload.at, Net::new(AHEAD))
        });
        if source.is_err() && stopped() {
            *slot = Some(Preload::new(preload.track.clone(), preload.at));
        }
        Some(source.map(|source| source.with_track(preload.track)))
    }
}
