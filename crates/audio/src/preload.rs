use super::*;

struct Opening {
    worker: Option<JoinHandle<()>>,
    result: oneshot::Receiver<Result<Source, String>>,
    turns: watch::Sender<Turn>,
    net: Arc<Net>,
}

impl Opening {
    fn new(
        io: &Io,
        net: Arc<Net>,
        open: impl FnOnce(&Io) -> Result<Source, String> + Send + 'static,
    ) -> Opening {
        let (sender, result) = oneshot::channel();
        let turn = Turn::default();
        let (turns, receiver) = watch::channel(turn);
        let io = io.clone();
        let worker = thread::spawn(move || {
            let _runtime = io.0.enter();
            INTERRUPT.set(Some(Interrupt {
                turns: receiver,
                turn,
            }));
            let _ = sender.send(open(&io));
        });
        Opening {
            worker: Some(worker),
            result,
            turns,
            net,
        }
    }

    fn worker(&self) -> &JoinHandle<()> {
        self.worker.as_ref().expect("open thread")
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        let worker = self.worker.take().expect("open thread");
        self.turns.send_replace(Turn { play: 1, seek: 0 });
        worker.thread().unpark();
        worker.join().expect("open thread");
    }
}

pub struct Preload {
    pub track: Track,
    pub at: f32,
    opening: Option<Opening>,
}

impl Preload {
    pub fn new(track: Track, at: f32) -> Preload {
        Preload {
            track,
            at,
            opening: None,
        }
    }

    pub fn rewind(source: Source, io: &Io, rate: u32) -> Preload {
        let (track, net) = (source.track.clone(), source.net.clone());
        let opening = Opening::new(io, net, move |io| source.moved_to(io, rate, 0.0));
        Preload {
            opening: Some(opening),
            ..Preload::new(track, 0.0)
        }
    }

    pub fn start(&mut self, io: &Io, rate: u32, delay: Duration) {
        if self.opening.is_some() {
            return;
        }
        let net = Net::new(match self.track.kbps {
            0 => WARM_AHEAD,
            kbps => (u64::from(kbps) * 500).clamp(64 << 10, WARM_AHEAD),
        });
        let (track, at, stream) = (self.track.clone(), self.at, net.clone());
        self.opening = Some(Opening::new(io, net, move |io| {
            thread::park_timeout(delay);
            Source::open(track, io, rate, at, stream)
        }));
    }

    pub fn is_open(&self) -> bool {
        let opening = self.opening.as_ref();
        opening.is_some_and(|o| o.worker().is_finished())
    }

    pub fn is_opening(&self) -> bool {
        self.opening.is_some() && !self.is_open()
    }

    pub fn load_full(&self) {
        if let Some(opening) = &self.opening {
            opening.net.load_full();
        }
    }

    pub fn take(slot: &mut Option<Preload>, io: &Io, rate: u32) -> Option<Result<Source, String>> {
        let mut preload = slot.take()?;
        preload.load_full();
        let source = match &mut preload.opening {
            None => Source::open(preload.track.clone(), io, rate, preload.at, Net::new(AHEAD)),
            Some(opening) => {
                opening.worker().thread().unpark();
                match wait(&io.0, &mut opening.result) {
                    Ok(result) => {
                        result.unwrap_or_else(|_| Err("The audio worker stopped.".into()))
                    }
                    Err(e) => {
                        *slot = Some(preload);
                        return Some(Err(e.to_string()));
                    }
                }
            }
        };
        Some(source.map(|source| source.with_track(preload.track)))
    }
}
