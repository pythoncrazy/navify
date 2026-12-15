// Symphonia
// Copyright (c) 2019-2026 The Project Symphonia Developers.
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::io::{self, Seek, SeekFrom};

use symphonia_common::xiph::audio::opus;
use symphonia_core::codecs::CodecParameters;
use symphonia_core::codecs::audio::AudioCodecParameters;
use symphonia_core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia_core::formats::Track;
use symphonia_core::io::{
    BufReader, MediaSource, MediaSourceStream, ReadBytes, ScopedStream, SeekBuffered,
};

use log::warn;

use super::Parser;
use crate::page::{OGG_PAGE_MAX_SIZE, Page};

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

pub(crate) fn skip_art(reader: &mut MediaSourceStream<'_>, serial: u32) -> io::Result<bool> {
    let start = reader.pos();
    let Some(len) = reader
        .byte_len()
        .filter(|&n| reader.is_seekable() && n.saturating_sub(start) >= 128 << 10)
    else {
        return Ok(false);
    };
    let mut probe = || -> io::Result<Option<u64>> {
        let mut header = [0u8; 27];
        reader.read_buf_exact(&mut header)?;
        let matches = |h: &[u8; 27]| h.starts_with(b"OggS\0") && h[14..18] == serial.to_le_bytes();
        if !matches(&header) || header[5] != 0 || header[26] == 0 {
            return Ok(None);
        }
        let seq = u32::from_le_bytes(header[18..22].try_into().expect("page number"));
        let n = usize::from(header[26]);
        let mut laces = [0u8; 255];
        reader.read_buf_exact(&mut laces[..n])?;
        if laces[..n].iter().any(|&v| v != 255)
            || reader.read_u64()? != u64::from_le_bytes(*b"OpusTags")
        {
            return Ok(None);
        }
        let size = n as u64 * 255;
        let mut end = 12 + u64::from(reader.read_u32()?);
        if end + 4 > size {
            return Ok(None);
        }
        reader.ignore_bytes(end - 12)?;
        let count = reader.read_u32()?;
        end += 4;
        let mut skip = 0;
        for _ in 0..count {
            if end + 4 > size {
                break;
            }
            reader.ignore_bytes(skip)?;
            skip = u64::from(reader.read_u32()?);
            end += 4 + skip;
        }
        if end < size {
            return Ok(None);
        }
        let min_pages = 2 + (end - size) / (255 * 255);
        let offset = end + end / 255 + 1 + 27 * min_pages;
        if offset < 128 << 10 || offset + 27 > len - start {
            return Ok(None);
        }
        reader.seek(SeekFrom::Start(start + offset))?;
        let mut scan = ScopedStream::new(&mut *reader, OGG_PAGE_MAX_SIZE as u64);
        let audio = loop {
            let pos = Page::read_header(&mut scan, &mut header)?;
            if !matches(&header) || header[5] != 1 {
                break pos;
            }
        };
        let next = seq.wrapping_add((end / size) as u32).wrapping_add(1);
        Ok((matches(&header) && header[5] & !4 == 0 && header[18..22] == next.to_le_bytes())
            .then_some(audio))
    };
    let audio = match probe() {
        Ok(audio) => audio,
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => None,
        Err(e) => return Err(e),
    };
    let pos = audio.unwrap_or(start);
    if reader.pos().abs_diff(pos) >= isize::MAX as u64 || reader.seek_buffered(pos) != pos {
        reader.seek(SeekFrom::Start(pos))?;
    }
    Ok(audio.is_some())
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

#[cfg(test)]
#[test]
fn empty_tags_do_not_hide_audio() {
    let mut data = b"OggS\0".to_vec();
    data.resize(27, 0);
    data.extend(b"OpusTags");
    data.extend([0; 8]);
    data.resize(150_000, 0);
    let mut reader = MediaSourceStream::new(Box::new(io::Cursor::new(data)), Default::default());
    assert!(!skip_art(&mut reader, 0).expect("read tags"));
    assert_eq!(reader.pos(), 0);
}

#[cfg(test)]
#[test]
fn a_large_comment_can_have_more_tags_before_the_audio() {
    let mut bytes = b"OggS\0".to_vec();
    bytes.resize(26, 0);
    bytes.extend([2, 255, 255]);
    bytes.extend(b"OpusTags");
    bytes.extend(0u32.to_le_bytes());
    bytes.extend(2u32.to_le_bytes());
    bytes.extend((260u32 * 510 - 20).to_le_bytes());
    bytes.resize(260 * 539 + 28, 0);
    bytes.extend(6u32.to_le_bytes());
    bytes.extend(b"NAME=x");
    let at = bytes.len() as u64;
    let mut header = [0u8; 27];
    header[..4].copy_from_slice(b"OggS");
    for seq in [262u32, 261] {
        header[18..22].copy_from_slice(&seq.to_le_bytes());
        let data = [bytes.as_slice(), &header].concat();
        let mut reader = MediaSourceStream::new(Box::new(io::Cursor::new(data)), Default::default());
        assert_eq!(skip_art(&mut reader, 0).expect("read tags"), seq == 261);
        assert_eq!(reader.pos(), if seq == 261 { at } else { 0 });
    }
    bytes.truncate(260 * 539 + 28 - 27);
    header[18..22].copy_from_slice(&260u32.to_le_bytes());
    bytes.extend(header);
    header[18..22].copy_from_slice(&261u32.to_le_bytes());
    bytes.extend(header);
    let mut reader = MediaSourceStream::new(Box::new(io::Cursor::new(bytes)), Default::default());
    assert!(!skip_art(&mut reader, 0).expect("different page sizes"));
    assert_eq!(reader.pos(), 0);
}

#[cfg(test)]
#[test]
fn the_last_tag_page_does_not_hide_the_audio() {
    for art in (1_800_000u32..1_808_200).step_by(500) {
        let mut tags = b"OpusTags\0\0\0\0\x01\0\0\0".to_vec();
        tags.extend(art.to_le_bytes());
        tags.resize(20 + art as usize, 0);
        let (mut bytes, mut seq) = (Vec::new(), 1u32);
        let mut page = |flags, body: &[u8], last: bool| {
            bytes.extend([b"OggS\0".as_slice(), &[flags], &[0; 12], &seq.to_le_bytes(), &[0; 4]].concat());
            let n = body.len() / 255 + usize::from(last);
            bytes.push(n as u8);
            bytes.extend((0..n).map(|i| (body.len() - i * 255).min(255) as u8));
            bytes.extend(body);
            seq += 1;
            bytes.len() as u64
        };
        let mut at = 0;
        for (i, body) in tags.chunks(8160).enumerate() {
            at = page(u8::from(i > 0), body, body.len() < 8160);
        }
        page(0, &[0; 4000], true);
        let mut reader = MediaSourceStream::new(Box::new(io::Cursor::new(bytes)), Default::default());
        assert!(skip_art(&mut reader, 0).expect("read tags"), "cover of {art} bytes");
        assert_eq!(reader.pos(), at);
    }
}
