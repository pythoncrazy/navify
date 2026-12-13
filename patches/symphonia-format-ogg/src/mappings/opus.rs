// Symphonia
// Copyright (c) 2019-2026 The Project Symphonia Developers.
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::{MapResult, Mapper, PacketParser};

use symphonia_common::xiph::audio::opus;
use symphonia_core::codecs::CodecParameters;
use symphonia_core::codecs::audio::AudioCodecParameters;
use symphonia_core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia_core::errors::Result;
use symphonia_core::formats::Track;
use symphonia_core::io::{BufReader, ReadBytes};
use symphonia_core::units::Duration;

use log::warn;

/// The minimum expected size of an Opus identification packet.
const OGG_OPUS_MIN_IDENTIFICATION_PACKET_SIZE: usize = 19;

/// The signature for an Opus metadata packet.
const OGG_OPUS_COMMENT_SIGNATURE: &[u8] = b"OpusTags";

/// The maximum support Opus OGG mapping version.
const OGG_OPUS_MAPPING_VERSION_MAX: u8 = 0x0f;

pub fn detect(serial: u32, buf: &[u8]) -> Result<Option<Box<dyn Mapper>>> {
    // The identification packet for Opus must be a minimum size.
    if buf.len() < OGG_OPUS_MIN_IDENTIFICATION_PACKET_SIZE {
        return Ok(None);
    }

    let mut reader = BufReader::new(buf);

    let Ok(opus_head) = opus::OpusHead::read(&mut reader, OGG_OPUS_MAPPING_VERSION_MAX)
    else {
        return Ok(None);
    };

    // Populate the codec parameters with the information read from identification header.
    let mut codec_params = AudioCodecParameters::new();

    codec_params
        .for_codec(CODEC_ID_OPUS)
        .with_sample_rate(48_000)
        .with_channels(opus_head.channels)
        .with_extra_data(Box::from(buf));

    // Create the track.
    let mut track = Track::new(serial);

    track
        .with_codec_params(CodecParameters::Audio(codec_params))
        .with_delay(u32::from(opus_head.pre_skip));

    // Instantiate the Opus mapper.
    let mapper = Box::new(OpusMapper { track, need_comment: true });

    Ok(Some(mapper))
}

struct OpusPacketParser;

impl PacketParser for OpusPacketParser {
    fn parse_next_packet_dur(&mut self, packet: &[u8]) -> (Duration, Duration) {
        // See https://www.rfc-editor.org/rfc/rfc6716 page 14. Durations are in samples.
        let Some(&toc) = packet.first() else {
            warn!("opus packet empty");
            return (Duration::ZERO, Duration::ZERO);
        };
        let config = toc >> 3;
        let samples = match config {
            0..=11 => [480u64, 960, 1920, 2880][usize::from(config & 3)],
            12..=15 => 480 << (config & 1),
            _ => 120 << (config & 3),
        };
        let frames = match toc & 3 {
            0 => 1,
            1 | 2 => 2,
            _ => packet.get(1).map_or(0, |b| u64::from(b & 0x3f)),
        };
        let n = samples * frames;
        if n == 0 || n > 5760 {
            warn!("invalid opus packet duration");
            return (Duration::ZERO, Duration::ZERO);
        }
        (Duration::new(n), Duration::ZERO)
    }
}

#[cfg(test)]
#[test]
fn opus_packet_lengths() {
    let samples = |packet: &[u8]| OpusPacketParser.parse_next_packet_dur(packet).0;
    assert_eq!(samples(&[0x83, 0xf0]), Duration::new(5760));
    assert_eq!(samples(&[0x83, 49]), Duration::ZERO);
    assert_eq!(samples(&[0x83]), Duration::ZERO);
    assert_eq!(samples(&[0x19]), Duration::new(5760));
}

struct OpusMapper {
    track: Track,
    need_comment: bool,
}

impl Mapper for OpusMapper {
    fn name(&self) -> &'static str {
        "opus"
    }

    fn track(&self) -> &Track {
        &self.track
    }

    fn track_mut(&mut self) -> &mut Track {
        &mut self.track
    }

    fn make_parser(&self) -> Option<Box<dyn super::PacketParser>> {
        Some(Box::new(OpusPacketParser))
    }

    fn map_packet(&mut self, packet: &[u8]) -> Result<MapResult> {
        if !self.need_comment {
            let (dur, discard) = OpusPacketParser.parse_next_packet_dur(packet);
            Ok(MapResult::StreamData { dur, discard })
        }
        else {
            let mut reader = BufReader::new(packet);

            // Read the header signature.
            let mut sig = [0; 8];
            reader.read_buf_exact(&mut sig)?;

            if sig == *OGG_OPUS_COMMENT_SIGNATURE {
                // This packet should be a metadata packet containing a Vorbis Comment.
                let data = super::comment(&mut reader)?;
                self.need_comment = false;
                Ok(data)
            }
            else {
                warn!("ogg (opus): invalid packet type");
                Ok(MapResult::Unknown)
            }
        }
    }
}
