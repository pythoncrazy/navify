use super::*;
use cpal::{BufferSize, ErrorKind, SampleFormat, SupportedBufferSize, SupportedStreamConfigRange};
use rtrb::{Producer, RingBuffer};

const SILENT: f32 = 1e-4;
pub const RAMP_PER_SECOND: f32 = 1000.0;

pub(crate) fn clamp_range(value: u32, min: u32, max: u32) -> u32 {
    if min <= max {
        value.clamp(min, max)
    } else {
        min
    }
}

pub struct Output {
    pub stream: cpal::Stream,
    pub ring: Producer<f32>,
    pub running: bool,
    rates: Vec<(u32, u32)>,
}

impl Output {
    pub fn nearest_rate(&self, wanted: u32) -> u32 {
        let rates = self
            .rates
            .iter()
            .map(|&(min, max)| clamp_range(wanted, min, max));
        rates.min_by_key(|r| r.abs_diff(wanted)).expect("rates")
    }

    pub fn open(device: &str, wanted: u32, shared: &Arc<Shared>, events: &Events) -> Res<Output> {
        let host = cpal::default_host();
        let device = match device {
            "" => host.default_output_device(),
            id => host.device_by_id(&id.parse()?),
        }
        .ok_or("The audio output device is not available. Select a device in Settings.")?;
        let nearest = |c: &SupportedStreamConfigRange| {
            clamp_range(wanted, c.min_sample_rate(), c.max_sample_rate())
        };
        let all = device.supported_output_configs().into_iter().flatten();
        let mut rates = Vec::new();
        let f32s = all.filter(|c| c.channels() == 2 && c.sample_format() == SampleFormat::F32);
        let best = f32s
            .inspect(|c| rates.push((c.min_sample_rate(), c.max_sample_rate())))
            .min_by_key(|c| nearest(c).abs_diff(wanted))
            .ok_or("The audio output device does not support 32-bit float stereo output.")?;
        let supported = best.with_sample_rate(nearest(&best));
        let (rate, mut config) = (supported.sample_rate(), supported.config());
        shared.rate.store(rate, Relaxed);
        if let SupportedBufferSize::Range { min, max } = *supported.buffer_size() {
            config.buffer_size = BufferSize::Fixed(clamp_range(rate / 20, min, max));
        }
        let (ring, mut samples) = RingBuffer::new(rate as usize * 2);
        let (s, eng) = (shared.clone(), thread::current());
        let (mut read, mut gap, mut volume) = (0u64, 0u64, 0.0f32);
        let (shared, events, engine) = (shared.clone(), events.clone(), eng.clone());
        let stream = device.build_output_stream(
            config,
            move |out: &mut [f32], info: &cpal::OutputCallbackInfo| {
                let time = info.timestamp();
                let delay = time
                    .playback
                    .saturating_duration_since(time.callback)
                    .min(Duration::from_secs(5));
                let (period, before, quarter) = (out.len() as u64, read, rate as usize / 2);
                let lag = ((delay.as_secs_f64() * f64::from(rate)) as u64)
                    .saturating_mul(2)
                    .saturating_add(period);
                let flush_to = s.flush_to.load(Relaxed);
                let (mut cut, stale) = (0, flush_to.saturating_sub(read) as usize);
                if stale > 0 {
                    let old = samples.read_chunk(stale.min(samples.slots()));
                    let old = old.expect("samples in the ring buffer");
                    if gap == 0 {
                        let old = old.as_slices().0;
                        cut = old.len().min(out.len()).min(rate as usize / 100) & !1;
                        for (i, (out, old)) in out[..cut].iter_mut().zip(old).enumerate() {
                            *out = old * volume * (1.0 - (i / 2 * 2) as f32 / cut as f32);
                        }
                    }
                    volume = 0.0;
                    read += old.len() as u64;
                    old.commit_all();
                }
                gap += period;
                let (out, ramp) = (&mut out[cut..], RAMP_PER_SECOND / rate as f32);
                let suspending = s.suspending.load(Relaxed);
                let paused = s.paused.load(Relaxed) || suspending;
                let mut len = out.len();
                if paused && volume < SILENT {
                    (volume, len) = (0.0, 0);
                    if cfg!(target_os = "linux") && suspending {
                        thread::sleep(Duration::from_micros(1));
                    }
                } else if paused {
                    let fade = (SILENT / volume).ln() / (1.0 - ramp).ln();
                    len = len.min(fade.ceil() as usize * 2 + 2);
                }
                let ready = samples.slots();
                if read == flush_to
                    && ready < (len * 2).min(quarter)
                    && s.next_event.load(Relaxed) > read + ready as u64
                {
                    len = 0;
                }
                let played = samples.pop_partial_slice(&mut out[..len]).0.len();
                out[played..].fill(0.0);
                let vol = s.volume.get();
                let target = if !paused && vol.is_finite() {
                    vol.clamp(0.0, 1.0).powi(3)
                } else {
                    0.0
                };
                if (target - volume).abs() < 1e-6 {
                    volume = target;
                    if volume == 0.0 {
                        out[..played].fill(0.0);
                    } else if (volume - 1.0).abs() >= 1e-6 {
                        out[..played].iter_mut().for_each(|v| *v *= volume);
                    }
                } else {
                    for frame in out[..played].as_chunks_mut::<2>().0 {
                        volume += (target - volume) * ramp;
                        *frame = frame.map(|v| v * volume);
                    }
                }
                let silent = (out.len() - played) / 2;
                if silent > 0 {
                    volume = if (target - volume).abs() >= 1e-6 {
                        target + (volume - target) * (1.0 - ramp).powi(silent as i32)
                    } else {
                        target
                    };
                }
                read += played as u64;
                if cut + played > 0 {
                    gap = (out.len() - played) as u64;
                }
                let lag = lag.saturating_sub(gap);
                let heard = read.saturating_sub(lag);
                s.lag.store(lag, Relaxed);
                s.heard.store(heard, Relaxed);
                s.read.store(read, Relaxed);
                if read > before && samples.slots() < quarter || heard >= s.next_event.load(Relaxed)
                {
                    eng.unpark();
                }
            },
            move |e: cpal::Error| {
                use ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
                if !matches!(e.kind(), Xrun | DeviceChanged | RealtimeDenied) {
                    if !shared.broken.swap(true, Relaxed) && !shared.paused.load(Relaxed) {
                        let play = shared.handled_play.load(Relaxed);
                        let _ = events.send((play, Event::Error(e.to_string())));
                    }
                    engine.unpark();
                }
            },
            None,
        )?;
        Ok(Output {
            stream,
            ring,
            running: false,
            rates,
        })
    }
}
