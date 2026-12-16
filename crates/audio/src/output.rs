use super::*;
use cpal::{BufferSize, ErrorKind, SampleFormat, SupportedBufferSize, SupportedStreamConfigRange};
use rtrb::{Consumer, Producer, RingBuffer};

const SILENT: f32 = 1e-4;

pub struct Output {
    pub stream: cpal::Stream,
    pub ring: Producer<f32>,
    pub rate: u32,
    pub running: bool,
}

impl Output {
    pub fn open(
        device: &str,
        wanted_rate: u32,
        shared: &Arc<Shared>,
        events: &Events,
    ) -> Res<Output> {
        let host = cpal::default_host();
        let device = match device {
            "" => host.default_output_device(),
            id => host.device_by_id(&id.parse()?),
        }
        .ok_or("The audio output device is not available. Select a device in Settings.")?;
        let nearest = |c: &SupportedStreamConfigRange| {
            wanted_rate.clamp(c.min_sample_rate(), c.max_sample_rate())
        };
        let supported = device
            .supported_output_configs()
            .into_iter()
            .flatten()
            .filter(|c| c.channels() == 2 && c.sample_format() == SampleFormat::F32)
            .min_by_key(|c| nearest(c).abs_diff(wanted_rate))
            .map(|c| c.with_sample_rate(nearest(&c)))
            .ok_or("The audio output device does not support 32-bit float stereo output.")?;
        let rate = supported.sample_rate();
        shared.rate.store(rate, Relaxed);
        let config = cpal::StreamConfig {
            channels: 2,
            sample_rate: rate,
            buffer_size: match *supported.buffer_size() {
                SupportedBufferSize::Range { min, max } => {
                    BufferSize::Fixed((rate / 20).clamp(min, max))
                }
                SupportedBufferSize::Unknown => BufferSize::Default,
            },
        };
        let (ring, samples) = RingBuffer::new(rate as usize * 2);
        let mut speaker = Speaker {
            shared: shared.clone(),
            engine: thread::current(),
            samples,
            rate,
            read: 0,
            gap: 0,
            volume: 0.0,
        };
        let (shared, events, engine) = (shared.clone(), events.clone(), thread::current());
        let stream = device.build_output_stream(
            config,
            move |out: &mut [f32], info: &cpal::OutputCallbackInfo| {
                let time = info.timestamp();
                speaker.fill(out, time.playback.saturating_duration_since(time.callback));
            },
            move |e: cpal::Error| {
                use ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
                if matches!(e.kind(), Xrun | DeviceChanged | RealtimeDenied) {
                    return;
                }
                if !shared.broken.swap(true, Relaxed) && !shared.paused.load(Relaxed) {
                    let play = shared.handled_play.load(Relaxed);
                    let _ = events.send((play, Event::Error(e.to_string())));
                }
                engine.unpark();
            },
            None,
        )?;
        Ok(Output {
            stream,
            ring,
            rate,
            running: true,
        })
    }
}

struct Speaker {
    shared: Arc<Shared>,
    engine: Thread,
    samples: Consumer<f32>,
    rate: u32,
    read: u64,
    gap: u64,
    volume: f32,
}

impl Speaker {
    fn fill(&mut self, out: &mut [f32], delay: Duration) {
        let period = out.len() as u64;
        let lag = (delay.as_secs_f64() * f64::from(self.rate)) as u64 * 2 + period;
        let (before, half_ring) = (self.read, self.rate as usize / 2);
        let flush_to = self.shared.flush_to.load(Relaxed);
        let cut = self.cut(out, flush_to);
        self.gap += period;
        let out = &mut out[cut..];

        let ramp = 1000.0 / self.rate as f32;
        let suspending = self.shared.suspending.load(Relaxed);
        let paused = self.shared.paused.load(Relaxed) || suspending;
        let mut len = out.len();
        if paused && self.volume < SILENT {
            (self.volume, len) = (0.0, 0);
            if cfg!(target_os = "linux") && suspending {
                thread::sleep(Duration::from_micros(1));
            }
        } else if paused {
            let fade = (SILENT / self.volume).ln() / (1.0 - ramp).ln();
            len = len.min(fade.ceil() as usize * 2 + 2);
        }
        let ready = self.samples.slots();
        if self.read == flush_to
            && ready < (len * 2).min(half_ring)
            && self.shared.next_event.load(Relaxed) > self.read + ready as u64
        {
            len = 0;
        }

        let played = self.samples.pop_partial_slice(&mut out[..len]).0.len();
        out[played..].fill(0.0);
        let target = match paused {
            true => 0.0,
            false => self.shared.volume.get().powi(3),
        };
        for frame in out.as_chunks_mut::<2>().0 {
            self.volume += (target - self.volume) * ramp;
            *frame = frame.map(|s| s * self.volume);
        }

        self.read += played as u64;
        if cut + played > 0 {
            self.gap = (out.len() - played) as u64;
        }
        let lag = lag.saturating_sub(self.gap);
        let heard = self.read.saturating_sub(lag);
        self.shared.lag.store(lag, Relaxed);
        self.shared.heard.store(heard, Relaxed);
        if self.read > before && self.samples.slots() < half_ring
            || heard >= self.shared.next_event.load(Relaxed)
        {
            self.engine.unpark();
        }
    }

    fn cut(&mut self, out: &mut [f32], flush_to: u64) -> usize {
        let stale = flush_to.saturating_sub(self.read) as usize;
        if stale == 0 {
            return 0;
        }
        let old = self.samples.read_chunk(stale.min(self.samples.slots()));
        let old = old.expect("samples in the ring buffer");
        let mut len = 0;
        if self.gap == 0 {
            let old = old.as_slices().0;
            len = old.len().min(out.len()).min(self.rate as usize / 100) & !1;
            for (i, (out, old)) in out[..len].iter_mut().zip(old).enumerate() {
                *out = old * self.volume * (1.0 - (i / 2 * 2) as f32 / len as f32);
            }
        }
        self.volume = 0.0;
        self.read += old.len() as u64;
        old.commit_all();
        len
    }
}
