use super::*;
use rusty_opus::OpusDecoder;
use std::f32::consts::FRAC_1_SQRT_2;
use symphonia::core::audio::{Channels, Position};
use symphonia::core::codecs::audio::{AudioDecoder, well_known::*};
use symphonia::core::errors::{Error, Result};
use symphonia::core::formats::{TrackType, well_known::FORMAT_ID_ISOMP4};

const OPUS_RATE: i32 = 48_000;
const OPUS_MAX_FRAMES: usize = 5760;
const MPEG_PREROLL: f64 = 4608.0;

pub enum Decoder {
    Opus(Box<OpusDecoder>, f32),
    WideFlac(WideScratch),
    Other(Box<dyn AudioDecoder>),
}

pub struct Codec {
    pub track_id: u32,
    pub time_base: TimeBase,
    pub frames: Option<u64>,
    pub rate: f64,
    pub preroll: f64,
    pub delay: u16,
    pub decoder: Decoder,
    max_trim_end: u64,
    samples: Vec<f32>,
    weights: Vec<[f32; 2]>,
}

impl Codec {
    pub fn new(demux: &dyn FormatReader) -> Res<Codec> {
        let track = demux.default_track(TrackType::Audio);
        let audio = track.and_then(|t| Some((t, t.codec_params.as_ref()?.audio()?)));
        let (track, params) = audio.ok_or("The stream has no audio.")?;
        let rate = params
            .sample_rate
            .filter(|&r| r > 0)
            .ok_or("unknown sample rate")?;
        let time_base = track.time_base.or(TimeBase::try_from_recip(rate));
        let rate = f64::from(rate);
        let (preroll, max_trim_end) = match params.codec {
            CODEC_ID_OPUS => (0.08, u64::MAX),
            CODEC_ID_MP3 => (MPEG_PREROLL / rate, track.padding.unwrap_or(0).into()),
            CODEC_ID_AAC => (MPEG_PREROLL / rate, u64::MAX),
            _ => (0.0, u64::MAX),
        };
        let mut delay = 0;
        let decoder = if params.codec == CODEC_ID_OPUS {
            let head = params.extra_data.as_deref().unwrap_or_default();
            if head.len() < 19 || head[9] > 2 {
                Err("The Opus stream has more than two channels or a bad header.")?
            }
            let field = |at: usize| match demux.format_info().format == FORMAT_ID_ISOMP4 {
                true => u16::from_be_bytes([head[at], head[at + 1]]),
                false => u16::from_le_bytes([head[at], head[at + 1]]),
            };
            delay = field(10);
            let gain = 10f32.powf(f32::from(field(16) as i16) / 5120.0);
            Decoder::Opus(Box::new(OpusDecoder::new(OPUS_RATE, 2)?), gain)
        } else if params.codec == CODEC_ID_FLAC
            && let Some([a, b, ..]) = params.extra_data.as_deref().and_then(|info| info.get(12..))
            && (a & 15, b >> 4) == (3, 15)
        {
            Decoder::WideFlac(WideScratch::default())
        } else {
            let codecs = symphonia::default::get_codecs();
            Decoder::Other(codecs.make_audio_decoder(params, &Default::default())?)
        };
        Ok(Codec {
            track_id: track.id,
            time_base: time_base.ok_or("no time base")?,
            frames: track.num_frames,
            rate,
            preroll,
            delay,
            decoder,
            max_trim_end,
            samples: Vec::new(),
            weights: Vec::new(),
        })
    }

    pub fn reset(&mut self) {
        match &mut self.decoder {
            Decoder::Opus(d, _) => **d = OpusDecoder::new(OPUS_RATE, 2).expect("valid Opus"),
            Decoder::Other(d) => d.reset(),
            Decoder::WideFlac(_) => {}
        }
    }

    pub fn secs(&self, ts: Timestamp) -> f64 {
        self.time_base.calc_time_saturating(ts).as_secs_f64()
    }

    pub fn decode(&mut self, mut packet: Packet, pcm: &mut Vec<f32>) -> Result<usize> {
        match &mut self.decoder {
            Decoder::Opus(decoder, gain) => {
                self.samples.resize(OPUS_MAX_FRAMES * 2, 0.0);
                let frames = decoder.decode(&packet.data, OPUS_MAX_FRAMES, &mut self.samples);
                let frames = frames.map_err(|_| Error::DecodeError("opus"))?;
                let end = frames.saturating_sub(packet.trim_end.get() as usize);
                let start = end.min(packet.trim_start.get() as usize);
                pcm.extend(self.samples[start * 2..end * 2].iter().map(|s| s * *gain));
            }
            Decoder::WideFlac(scratch) => {
                scratch
                    .decode_into(&packet.data, pcm)
                    .ok_or(Error::DecodeError("flac"))?;
            }
            Decoder::Other(decoder) => {
                if packet.trim_end.get() > self.max_trim_end {
                    packet.trim_end = Default::default();
                }
                let vorbis = decoder.codec_params().codec == CODEC_ID_VORBIS;
                let audio = decoder.decode(&packet)?;
                if vorbis && audio.frames() == 0 {
                    let end = packet.pts.saturating_add(packet.block_dur());
                    let [start, end] = [packet.pts, end].map(|ts| self.secs(ts).max(0.0));
                    return Ok(((end - start) * self.rate).round() as usize);
                }
                let channels = audio.spec().channels();
                let count = channels.count().max(1);
                if self.weights.len() != count {
                    let weights: Vec<_> = match (channels, count) {
                        (_, 0 | 1) => vec![[1.0; 2]],
                        (Channels::Positioned(positions), 3..) => positions
                            .iter_names()
                            .map(|(name, position)| {
                                let weight = match position {
                                    Position::LFE1 | Position::LFE2 => 0.0,
                                    Position::FRONT_LEFT | Position::FRONT_RIGHT => 1.0,
                                    _ => FRAC_1_SQRT_2,
                                };
                                ["RIGHT", "LEFT"]
                                    .map(|other| if name.contains(other) { 0.0 } else { weight })
                            })
                            .collect(),
                        (_, count) => (0..count)
                            .map(|i| [f32::from(i == 0), f32::from(i == 1)])
                            .collect(),
                    };
                    let sum = |side: usize| weights.iter().map(|w| w[side]).sum::<f32>();
                    let scale = 1.0 / sum(0).max(sum(1)).max(1.0);
                    self.weights = weights.iter().map(|w| w.map(|v| v * scale)).collect();
                }
                audio.copy_to_vec_interleaved(&mut self.samples);
                if self.weights == [[1.0, 0.0], [0.0, 1.0]] {
                    pcm.extend_from_slice(&self.samples);
                } else {
                    for frame in self.samples.chunks_exact(count) {
                        let pair = frame.iter().zip(&self.weights);
                        let lr = pair.fold([0.0; 2], |[l, r], (s, w)| [l + s * w[0], r + s * w[1]]);
                        pcm.extend(lr);
                    }
                }
            }
        }
        Ok(0)
    }
}
