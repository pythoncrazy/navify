use super::*;
use std::f32::consts::FRAC_1_SQRT_2;

use rusty_opus::OpusDecoder;
use symphonia::core::audio::{Channels, Position};
use symphonia::core::codecs::audio::{AudioDecoder, well_known::*};
use symphonia::core::errors::{Error, Result};
use symphonia::core::formats::TrackType;
use symphonia::core::packet::Packet;

const OPUS_RATE: i32 = 48_000;
const OPUS_MAX_FRAMES: usize = 5760;

pub trait Decode: Send {
    fn reset(&mut self) -> Result<()>;
    fn decode(&mut self, packet: Packet, pcm: &mut Vec<f32>) -> Result<usize>;
}

pub struct Codec {
    pub track_id: u32,
    pub time_base: TimeBase,
    pub frames: Option<u64>,
    pub rate: f64,
    pub preroll: f64,
    pub delay: u16,
    pub decoder: Box<dyn Decode>,
}

impl Codec {
    pub fn new(demux: &dyn FormatReader) -> Res<Codec> {
        let (track, params) = demux
            .default_track(TrackType::Audio)
            .and_then(|t| Some((t, t.codec_params.as_ref()?.audio()?)))
            .ok_or("The stream has no audio.")?;
        let rate = params.sample_rate.ok_or("unknown sample rate")?;
        let time_base = track
            .time_base
            .or(TimeBase::try_from_recip(rate))
            .ok_or("no time base")?;
        let rate = f64::from(rate);
        let (preroll, delay, decoder): (_, _, Box<dyn Decode>) = if params.codec == CODEC_ID_OPUS {
            let head = params.extra_data.as_deref().unwrap_or_default();
            if head.len() < 19 || head[9] > 2 {
                Err("The Opus stream has more than two channels or a bad header.")?
            }
            let gain = i16::from_le_bytes([head[16], head[17]]);
            let decoder = Opus {
                decoder: OpusDecoder::new(OPUS_RATE, 2)?,
                gain: 10f32.powf(f32::from(gain) / 5120.0),
                samples: vec![0.0; OPUS_MAX_FRAMES * 2],
            };
            let delay = u16::from_le_bytes([head[10], head[11]]);
            (0.08, delay, Box::new(decoder))
        } else {
            let codecs = symphonia::default::get_codecs();
            let decoder = Other {
                decoder: codecs.make_audio_decoder(params, &Default::default())?,
                vorbis: params.codec == CODEC_ID_VORBIS,
                mp3_padding: (params.codec == CODEC_ID_MP3).then(|| track.padding.unwrap_or(0)),
                time_base,
                rate,
                weights: Vec::new(),
                samples: Vec::new(),
            };
            let preroll = match params.codec {
                CODEC_ID_MP3 | CODEC_ID_AAC => 4608.0 / rate,
                _ => 0.0,
            };
            (preroll, 0, Box::new(decoder))
        };
        Ok(Codec {
            track_id: track.id,
            time_base,
            frames: track.num_frames,
            rate,
            preroll,
            delay,
            decoder,
        })
    }
}

struct Opus {
    decoder: OpusDecoder,
    gain: f32,
    samples: Vec<f32>,
}

impl Decode for Opus {
    fn reset(&mut self) -> Result<()> {
        self.decoder = OpusDecoder::new(OPUS_RATE, 2).map_err(|_| Error::DecodeError("opus"))?;
        Ok(())
    }

    fn decode(&mut self, packet: Packet, pcm: &mut Vec<f32>) -> Result<usize> {
        let frames = self
            .decoder
            .decode(&packet.data, OPUS_MAX_FRAMES, &mut self.samples)
            .map_err(|_| Error::DecodeError("opus"))?;
        let end = frames.saturating_sub(packet.trim_end.get() as usize);
        let start = end.min(packet.trim_start.get() as usize);
        let samples = &self.samples[start * 2..end * 2];
        pcm.extend(samples.iter().map(|s| s * self.gain));
        Ok(0)
    }
}

struct Other {
    decoder: Box<dyn AudioDecoder>,
    vorbis: bool,
    mp3_padding: Option<u32>,
    time_base: TimeBase,
    rate: f64,
    weights: Vec<[f32; 2]>,
    samples: Vec<f32>,
}

impl Decode for Other {
    fn reset(&mut self) -> Result<()> {
        self.decoder.reset();
        Ok(())
    }

    fn decode(&mut self, mut packet: Packet, pcm: &mut Vec<f32>) -> Result<usize> {
        if self
            .mp3_padding
            .is_some_and(|n| packet.trim_end.get() > n.into())
        {
            packet.trim_end = Default::default();
        }
        let audio = self.decoder.decode(&packet)?;
        if self.vorbis && audio.frames() == 0 {
            let end = packet.pts.saturating_add(packet.block_dur());
            let [start, end] = [packet.pts, end].map(|ts| {
                let time = self.time_base.calc_time_saturating(ts);
                time.as_secs_f64().max(0.0)
            });
            return Ok(((end - start) * self.rate).round() as usize);
        }
        let channels = audio.spec().channels();
        let count = channels.count().max(1);
        if self.weights.len() != count {
            self.weights = stereo_weights(channels);
        }
        audio.copy_to_vec_interleaved(&mut self.samples);
        pcm.extend(self.samples.chunks_exact(count).flat_map(|frame| {
            [0, 1].map(|side| {
                let parts = frame.iter().zip(&self.weights);
                parts.map(|(s, weight)| s * weight[side]).sum::<f32>()
            })
        }));
        Ok(0)
    }
}

fn stereo_weights(channels: &Channels) -> Vec<[f32; 2]> {
    let weights: Vec<_> = match (channels, channels.count()) {
        (_, 0 | 1) => return vec![[1.0; 2]],
        (Channels::Positioned(positions), 3..) => positions
            .iter_names()
            .map(|(name, position)| {
                let front = Position::FRONT_LEFT | Position::FRONT_RIGHT;
                let weight = match position {
                    Position::LFE1 | Position::LFE2 => 0.0,
                    p if front.contains(p) => 1.0,
                    _ => FRAC_1_SQRT_2,
                };
                ["RIGHT", "LEFT"].map(|other| match name.contains(other) {
                    true => 0.0,
                    false => weight,
                })
            })
            .collect(),
        (_, count) => (0..count)
            .map(|i| [f32::from(i == 0), f32::from(i == 1)])
            .collect(),
    };
    let sum = |side: usize| weights.iter().map(|w| w[side]).sum::<f32>();
    let scale = 1.0 / sum(0).max(sum(1)).max(1.0);
    weights.iter().map(|w| w.map(|v| v * scale)).collect()
}
