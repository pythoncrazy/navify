// Symphonia
// Copyright (c) 2019-2026 The Project Symphonia Developers.
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::Parser;

use symphonia_common::xiph::audio::opus;
use symphonia_core::codecs::CodecParameters;
use symphonia_core::codecs::audio::AudioCodecParameters;
use symphonia_core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia_core::formats::Track;
use symphonia_core::io::BufReader;

use log::warn;

/// The minimum expected size of an Opus identification packet.
const OGG_OPUS_MIN_IDENTIFICATION_PACKET_SIZE: usize = 19;

/// The maximum support Opus OGG mapping version.
const OGG_OPUS_MAPPING_VERSION_MAX: u8 = 0x0f;

pub(super) fn detect(track: &mut Track, buf: &[u8]) -> Option<Parser> {
    // The identification packet for Opus must be a minimum size.
    if buf.len() < OGG_OPUS_MIN_IDENTIFICATION_PACKET_SIZE {
        return None;
    }

    let opus_head = opus::OpusHead::read(&mut BufReader::new(buf), OGG_OPUS_MAPPING_VERSION_MAX).ok()?;

    // Populate the codec parameters with the information read from identification header.
    let mut codec_params = AudioCodecParameters::new();

    codec_params
        .for_codec(CODEC_ID_OPUS)
        .with_sample_rate(48_000)
        .with_channels(opus_head.channels)
        .with_extra_data(Box::from(buf));

    track
        .with_codec_params(CodecParameters::Audio(codec_params))
        .with_delay(u32::from(opus_head.pre_skip));

    Some(Parser::Opus { need_comment: true })
}

/// The number of samples in an Opus packet, or 0 for an invalid packet. Durations are in samples,
/// see https://www.rfc-editor.org/rfc/rfc6716 page 14.
pub(super) fn samples(packet: &[u8]) -> u64 {
    let Some(&toc) = packet.first() else {
        warn!("opus packet empty");
        return 0;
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
        return 0;
    }
    n
}

#[cfg(test)]
#[test]
fn opus_packet_lengths() {
    assert_eq!(samples(&[0x83, 0xf0]), 5760);
    assert_eq!(samples(&[0x83, 49]), 0);
    assert_eq!(samples(&[0x83]), 0);
    assert_eq!(samples(&[0x19]), 5760);
}
