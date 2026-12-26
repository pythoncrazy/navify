use super::*;
use cpal::SampleFormat::{F32, I16, I32, U16};
use cpal::{
    BufferSize, ErrorKind, FromSample, SampleFormat, SizedSample, SupportedBufferSize,
    SupportedStreamConfigRange,
};
use rtrb::{Consumer, Producer, RingBuffer};

const SILENT: f32 = 1e-4;
pub const RAMP_PER_SECOND: f32 = 1000.0;
const FORMATS: [SampleFormat; 4] = [F32, I32, I16, U16];

fn clamp_range(value: u32, min: u32, max: u32) -> u32 {
    value.clamp(min, max.max(min))
}

fn build_stream<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    shared: Arc<Shared>,
    events: Events,
    mut samples: Consumer<f32>,
) -> Res<cpal::Stream> {
    let (rate, channels) = (config.sample_rate, usize::from(config.channels));
    assert!(channels >= 2);
    let (s, eng) = (shared.clone(), thread::current());
    let (mut read, mut gap, mut volume) = (0u64, 0u64, 0.0f32);
    let (mut buf, engine) = (Vec::with_capacity(rate as usize / 5), eng.clone());
    Ok(device.build_output_stream(
        config,
        move |out: &mut [T], info: &cpal::OutputCallbackInfo| {
            let time = info.timestamp();
            let delay = time.playback.saturating_duration_since(time.callback);
            let delay = delay.min(Duration::from_secs(5));
            let stereo_len = (out.len() / channels) * 2;
            buf.resize(buf.len().max(stereo_len), 0.0);
            let stereo = &mut buf[..stereo_len];
            let (period, before, quarter) = (stereo_len as u64, read, rate as usize / 2);
            let lag = ((delay.as_secs_f64() * f64::from(rate)) as u64).saturating_mul(2) + period;
            let flush_to = s.flush_to.load(Acquire);
            let (mut cut, stale) = (0, flush_to.saturating_sub(read) as usize);
            if stale > 0 {
                let old = samples.read_chunk(stale.min(samples.slots()));
                let old = old.expect("ring");
                if gap == 0 {
                    let old = old.as_slices().0;
                    cut = old.len().min(stereo.len()).min(rate as usize / 100) & !1;
                    for (i, (dst, old)) in stereo[..cut].iter_mut().zip(old).enumerate() {
                        *dst = old * volume * (1.0 - (i / 2 * 2) as f32 / cut as f32);
                    }
                }
                volume = 0.0;
                read += old.len() as u64;
                old.commit_all();
            }
            gap += period;
            let (rest, ramp) = (&mut stereo[cut..], RAMP_PER_SECOND / rate as f32);
            let suspending = s.suspending.load(Relaxed);
            let paused = s.paused.load(Relaxed) || suspending;
            let mut len = rest.len();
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
            let played = samples.pop_partial_slice(&mut rest[..len]).0.len();
            rest[played..].fill(0.0);
            let vol = clean(s.volume.get(), 0.0, 1.0, 0.0).powi(3);
            let target = if paused { 0.0 } else { vol };
            apply_gain(&mut rest[..played], &mut volume, target, ramp);
            if played < rest.len() && (target - volume).abs() >= 1e-6 {
                let silent = ((rest.len() - played) / 2) as i32;
                volume = target + (volume - target) * (1.0 - ramp).powi(silent);
            }
            read += played as u64;
            if cut + played > 0 {
                gap = (rest.len() - played) as u64;
            }
            let (lrs, outs) = (stereo.as_chunks::<2>().0, out.chunks_exact_mut(channels));
            for (&[l, r], dst) in lrs.iter().zip(outs) {
                (dst[0], dst[1]) = (T::from_sample(l), T::from_sample(r));
                dst[2..].fill(T::EQUILIBRIUM);
            }
            let lag = lag.saturating_sub(gap);
            let heard = read.saturating_sub(lag);
            s.lag.store(lag, Relaxed);
            s.heard.store(heard, Relaxed);
            s.read.store(read, Relaxed);
            if read > before && samples.slots() < quarter || heard >= s.next_event.load(Relaxed) {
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
    )?)
}

pub struct Output {
    pub stream: cpal::Stream,
    pub ring: Producer<f32>,
    pub running: bool,
    rates: Vec<(u32, u32)>,
}

impl Output {
    pub fn nearest_rate(&self, wanted: u32) -> u32 {
        let rates = self.rates.iter().map(|&(a, b)| clamp_range(wanted, a, b));
        rates.min_by_key(|r| r.abs_diff(wanted)).expect("rates")
    }

    pub fn open(device: &str, wanted: u32, shared: &Arc<Shared>, events: &Events) -> Res<Output> {
        let host = cpal::default_host();
        let device = match device {
            "" => host.default_output_device(),
            id => host.device_by_id(&id.parse()?),
        }
        .ok_or("The audio output device is not available. Select a device in Settings.")?;
        let rank = |f| FORMATS.iter().position(|&k| k == f);
        let near = |c: &SupportedStreamConfigRange| {
            clamp_range(wanted, c.min_sample_rate(), c.max_sample_rate())
        };
        let all = device.supported_output_configs().into_iter().flatten();
        let configs: Vec<_> = all
            .filter(|c| c.channels() >= 2 && rank(c.sample_format()).is_some())
            .collect();
        let key = |c: &SupportedStreamConfigRange| (c.channels(), rank(c.sample_format()));
        let best = *configs
            .iter()
            .min_by_key(|c| (key(c), near(c).abs_diff(wanted)))
            .ok_or("The audio output device does not support stereo output.")?;
        let same = configs.into_iter().filter(|c| key(c) == key(&best));
        let rates = same
            .map(|c| (c.min_sample_rate(), c.max_sample_rate()))
            .collect();
        let rate = near(&best);
        let supported = best.with_sample_rate(rate);
        let mut config = supported.config();
        shared.rate.store(rate, Relaxed);
        if let SupportedBufferSize::Range { min, max } = *supported.buffer_size() {
            config.buffer_size = BufferSize::Fixed(clamp_range(rate / 20, min, max));
        }
        let (ring, samples) = RingBuffer::new(rate as usize * 2);
        let (s, e) = (shared.clone(), events.clone());
        let stream = match best.sample_format() {
            F32 => build_stream::<f32>(&device, config, s, e, samples),
            I32 => build_stream::<i32>(&device, config, s, e, samples),
            I16 => build_stream::<i16>(&device, config, s, e, samples),
            U16 => build_stream::<u16>(&device, config, s, e, samples),
            _ => unreachable!(),
        }?;
        let running = false;
        Ok(Output {
            stream,
            ring,
            running,
            rates,
        })
    }
}
