use super::*;
use std::f32::consts::FRAC_1_SQRT_2;

use rusty_opus::OpusDecoder;
use symphonia::core::audio::{Channels, Position};
use symphonia::core::codecs::audio::{AudioDecoder, well_known::*};
use symphonia::core::errors::{Error, Result};
use symphonia::core::formats::TrackType;
use symphonia::core::packet::Packet;
use symphonia::core::units::Timestamp;

const OPUS_RATE: i32 = 48_000;
const OPUS_MAX_FRAMES: usize = 5760;

pub enum Decoder {
    Opus {
        decoder: Box<OpusDecoder>,
        gain: f32,
    },
    Other {
        decoder: Box<dyn AudioDecoder>,
        vorbis: bool,
        max_trim_end: u64,
        weights: Vec<[f32; 2]>,
    },
    WideFlac,
}

pub struct Codec {
    pub track_id: u32,
    pub time_base: TimeBase,
    pub frames: Option<u64>,
    pub rate: f64,
    pub preroll: f64,
    pub delay: u16,
    pub decoder: Decoder,
    pub samples: Vec<f32>,
}

impl Codec {
    pub fn new(demux: &dyn FormatReader) -> Res<Codec> {
        let (track, params) = demux
            .default_track(TrackType::Audio)
            .and_then(|t| Some((t, t.codec_params.as_ref()?.audio()?)))
            .ok_or("The stream has no audio.")?;
        let rate = params.sample_rate.ok_or("unknown sample rate")?;
        let time_base = track.time_base.or(TimeBase::try_from_recip(rate));
        let rate = f64::from(rate);
        let (preroll, max_trim_end) = match params.codec {
            CODEC_ID_OPUS => (0.08, u64::MAX),
            CODEC_ID_MP3 => (4608.0 / rate, track.padding.unwrap_or(0).into()),
            CODEC_ID_AAC => (4608.0 / rate, u64::MAX),
            _ => (0.0, u64::MAX),
        };
        let (delay, decoder) = if params.codec == CODEC_ID_OPUS {
            let head = params.extra_data.as_deref().unwrap_or_default();
            if head.len() < 19 || head[9] > 2 {
                Err("The Opus stream has more than two channels or a bad header.")?
            }
            let gain = i16::from_le_bytes([head[16], head[17]]);
            let decoder = Decoder::Opus {
                decoder: Box::new(OpusDecoder::new(OPUS_RATE, 2)?),
                gain: 10f32.powf(f32::from(gain) / 5120.0),
            };
            (u16::from_le_bytes([head[10], head[11]]), decoder)
        } else if params.codec == CODEC_ID_FLAC
            && let Some([a, b, ..]) = params.extra_data.as_deref().and_then(|info| info.get(12..))
            && (a & 15, b >> 4) == (3, 15)
        {
            (0, Decoder::WideFlac)
        } else {
            let codecs = symphonia::default::get_codecs();
            let decoder = Decoder::Other {
                decoder: codecs.make_audio_decoder(params, &Default::default())?,
                vorbis: params.codec == CODEC_ID_VORBIS,
                max_trim_end,
                weights: Vec::new(),
            };
            (0, decoder)
        };
        Ok(Codec {
            track_id: track.id,
            time_base: time_base.ok_or("no time base")?,
            frames: track.num_frames,
            rate,
            preroll,
            delay,
            decoder,
            samples: Vec::new(),
        })
    }

    pub fn reset(&mut self) -> Result<()> {
        match &mut self.decoder {
            Decoder::Opus { decoder, .. } => {
                let new = OpusDecoder::new(OPUS_RATE, 2);
                **decoder = new.map_err(|_| Error::DecodeError("opus"))?;
            }
            Decoder::Other { decoder, .. } => decoder.reset(),
            Decoder::WideFlac => {}
        }
        Ok(())
    }

    pub fn secs(&self, ts: Timestamp) -> f64 {
        self.time_base.calc_time_saturating(ts).as_secs_f64()
    }

    pub fn decode(&mut self, mut packet: Packet, pcm: &mut Vec<f32>) -> Result<usize> {
        match &mut self.decoder {
            Decoder::Opus { decoder, gain } => {
                self.samples.resize(OPUS_MAX_FRAMES * 2, 0.0);
                let frames = decoder
                    .decode(&packet.data, OPUS_MAX_FRAMES, &mut self.samples)
                    .map_err(|_| Error::DecodeError("opus"))?;
                let end = frames.saturating_sub(packet.trim_end.get() as usize);
                let start = end.min(packet.trim_start.get() as usize);
                pcm.extend(self.samples[start * 2..end * 2].iter().map(|s| s * *gain));
            }
            Decoder::WideFlac => {
                let frames = decode_wide(&packet.data).ok_or(Error::DecodeError("flac"))?;
                pcm.extend(frames.as_flattened());
            }
            Decoder::Other {
                decoder,
                vorbis,
                max_trim_end,
                weights,
            } => {
                if packet.trim_end.get() > *max_trim_end {
                    packet.trim_end = Default::default();
                }
                let audio = decoder.decode(&packet)?;
                if *vorbis && audio.frames() == 0 {
                    let end = packet.pts.saturating_add(packet.block_dur());
                    let [start, end] = [packet.pts, end].map(|ts| {
                        let time = self.time_base.calc_time_saturating(ts);
                        time.as_secs_f64().max(0.0)
                    });
                    return Ok(((end - start) * self.rate).round() as usize);
                }
                let channels = audio.spec().channels();
                let count = channels.count().max(1);
                if weights.len() != count {
                    *weights = stereo_weights(channels);
                }
                audio.copy_to_vec_interleaved(&mut self.samples);
                pcm.extend(self.samples.chunks_exact(count).flat_map(|frame| {
                    [0, 1].map(|side| {
                        let parts = frame.iter().zip(&*weights);
                        parts.map(|(s, weight)| s * weight[side]).sum::<f32>()
                    })
                }));
            }
        }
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
