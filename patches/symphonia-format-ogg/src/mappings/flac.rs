// Symphonia
// Copyright (c) 2019-2026 The Project Symphonia Developers.
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::{MapResult, Parser};

use symphonia_common::xiph::audio::flac::{MetadataBlockHeader, MetadataBlockType, StreamInfo};
use symphonia_core::errors::Result;
use symphonia_core::formats::Track;
use symphonia_core::io::BufReader;
use symphonia_core::meta::MetadataBuilder;
use symphonia_metadata::embedded::flac::{
    FLAC_METADATA_INFO, read_flac_comment_block, read_flac_picture_block,
};

use log::warn;

pub(super) fn detect(track: &mut Track, buf: &[u8]) -> Result<Option<Parser>> {
    if buf.len() != 51 || !buf.starts_with(b"\x7fFLAC\x01") || &buf[9..13] != b"fLaC" {
        return Ok(None);
    }

    let mut reader = BufReader::new(&buf[13..]);
    let header = MetadataBlockHeader::read(&mut reader)?;

    // Ensure the block is a stream information block of a valid size before allocating a buffer
    // for it.
    if header.block_type != MetadataBlockType::StreamInfo
        || !StreamInfo::is_valid_size(u64::from(header.block_len))
    {
        return Ok(None);
    }

    // Populate the codec parameters and track with the information read from the stream
    // information block.
    symphonia_bundle_flac::read_stream_info(&mut reader, header.block_len, track)?;

    Ok(Some(Parser::Flac))
}

/// Map a FLAC metadata block packet. Packet types in the range 0x01 thru 0x7f, and 0x81 thru 0xfe
/// are metadata blocks. Packet types 0x00 and 0x80 are invalid.
pub(super) fn metadata(packet: &[u8]) -> Result<MapResult> {
    if let Some(&t @ (0x00 | 0x80)) = packet.first() {
        warn!("ogg (flac): flac packet type {t} unexpected");
        return Ok(MapResult::Unknown);
    }

    let mut reader = BufReader::new(packet);
    let header = MetadataBlockHeader::read(&mut reader)?;
    let mut builder = MetadataBuilder::new(FLAC_METADATA_INFO);

    match header.block_type {
        MetadataBlockType::VorbisComment => {
            read_flac_comment_block(&mut reader, &mut builder)?;
        }
        MetadataBlockType::Picture => {
            builder.add_visual(read_flac_picture_block(&mut reader)?);
        }
        _ => return Ok(MapResult::Unknown),
    }

    let rev = builder.build();
    Ok(MapResult::SideData((rev, vec![])))
}
