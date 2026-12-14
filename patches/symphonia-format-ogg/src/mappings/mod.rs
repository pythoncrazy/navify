// Symphonia
// Copyright (c) 2019-2026 The Project Symphonia Developers.
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::common::SideData;

use symphonia_core::errors::{Result, decode_error};
use symphonia_core::formats::Track;
use symphonia_core::io::BufReader;
use symphonia_core::meta::MetadataBuilder;
use symphonia_core::units::Duration;
use symphonia_metadata::embedded::vorbis::{VORBIS_COMMENT_METADATA_INFO, read_vorbis_comment};

mod flac;
mod opus;
mod vorbis;

pub(super) use opus::skip_art;

/// A `Mapper` implements packet-handling for the codec of one logical stream.
pub struct Mapper {
    pub track: Track,
    pub parser: Parser,
}

/// A `Parser` decodes the timestamp and duration for a packet, and keeps the codec state needed
/// for it.
#[derive(Clone, Copy)]
pub enum Parser {
    Flac,
    Opus { need_comment: bool },
    Vorbis(vorbis::Vorbis),
    Unknown,
}

impl Parser {
    /// Soft-reset the parser after a discontinuity in packets.
    pub fn reset(&mut self) {
        if let Self::Vorbis(v) = self {
            v.prev_bs_exp = None;
        }
    }

    /// Parse the duration and the number of frames to discard for the next packet.
    pub fn duration(&mut self, packet: &[u8]) -> (Duration, Duration) {
        let n = match self {
            Self::Opus { .. } => opus::samples(packet),
            Self::Flac => u64::from(symphonia_bundle_flac::packet_samples(packet).unwrap_or(0)),
            Self::Vorbis(v) => return v.duration(packet),
            Self::Unknown => 0,
        };
        (Duration::new(n), Duration::ZERO)
    }

    /// Get the maximum duration between two random access points.
    pub fn max_rap_period(&self) -> Duration {
        match self {
            Self::Vorbis(v) => v.max_rap_period(),
            _ => Duration::ZERO,
        }
    }
}

/// Result of a packet map operation.
pub enum MapResult {
    /// The packet contained side data.
    SideData(SideData),
    /// The packet contained stream data.
    StreamData { dur: Duration, discard: Duration },
    /// The packet contained setup or unknown data.
    Unknown,
}

/// Detect a `Mapper` for a logical stream given the identification packet of the stream.
pub fn detect(serial: u32, buf: &[u8]) -> Result<Mapper> {
    let mut track = Track::new(serial);
    let parser = if let Some(p) = flac::detect(&mut track, buf)? {
        p
    }
    else if let Some(p) = vorbis::detect(&mut track, buf) {
        p
    }
    else {
        opus::detect(&mut track, buf).unwrap_or(Parser::Unknown)
    };
    Ok(Mapper { track, parser })
}

impl Mapper {
    /// Map a packet.
    pub fn map_packet(&mut self, packet: &[u8]) -> Result<MapResult> {
        match &mut self.parser {
            Parser::Unknown => return Ok(MapResult::Unknown),
            Parser::Flac if packet.first() != Some(&0xff) => return flac::metadata(packet),
            Parser::Vorbis(v) if packet.first().is_none_or(|b| b & 1 != 0) => {
                return v.header(&mut self.track, packet);
            }
            Parser::Opus { need_comment } if *need_comment => {
                let Some(tags) = packet.strip_prefix(b"OpusTags") else {
                    return decode_error("ogg (opus): invalid comment header");
                };
                let data = comment(&mut BufReader::new(tags))?;
                *need_comment = false;
                return Ok(data);
            }
            _ => {}
        }
        let (dur, discard) = self.parser.duration(packet);
        Ok(MapResult::StreamData { dur, discard })
    }

    /// Get a fresh parser for inspecting packet timing, or `None` if the stream has not read the
    /// setup needed for it.
    pub fn parser(&self) -> Option<Parser> {
        let mut p = self.parser;
        if matches!(p, Parser::Vorbis(v) if v.num_modes == 0) {
            return None;
        }
        p.reset();
        Some(p)
    }
}

/// Read a Vorbis comment packet into a metadata revision side data result.
fn comment(reader: &mut BufReader<'_>) -> Result<MapResult> {
    let mut builder = MetadataBuilder::new(VORBIS_COMMENT_METADATA_INFO);
    let mut side_data = Default::default();
    read_vorbis_comment(reader, &mut builder, &mut side_data)?;
    let rev = builder.build();
    Ok(MapResult::SideData((rev, side_data)))
}
