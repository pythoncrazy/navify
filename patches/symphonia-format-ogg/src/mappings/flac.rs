// Symphonia
// Copyright (c) 2019-2026 The Project Symphonia Developers.
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::common::SideData;

use super::{MapResult, Mapper, PacketParser};

use symphonia_common::xiph::audio::flac::{MetadataBlockHeader, MetadataBlockType, StreamInfo};
use symphonia_core::codecs::CodecParameters;
use symphonia_core::codecs::audio::well_known::CODEC_ID_FLAC;
use symphonia_core::codecs::audio::{AudioCodecParameters, VerificationCheck};
use symphonia_core::errors::Result;
use symphonia_core::formats::Track;
use symphonia_core::io::{BufReader, ReadBytes};
use symphonia_core::meta::MetadataBuilder;
use symphonia_core::units::Duration;
use symphonia_metadata::embedded::flac::{
    FLAC_METADATA_INFO, read_flac_comment_block, read_flac_picture_block,
};

use log::warn;

pub fn detect(serial: u32, buf: &[u8]) -> Result<Option<Box<dyn Mapper>>> {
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

    let extra_data = reader.read_boxed_slice_exact(header.block_len as usize)?;
    let stream_info = StreamInfo::read(&mut BufReader::new(&extra_data))?;

    // Populate the codec parameters with the information read from the stream information block.
    let mut codec_params = AudioCodecParameters::new();

    codec_params
        .for_codec(CODEC_ID_FLAC)
        .with_extra_data(extra_data)
        .with_sample_rate(stream_info.sample_rate)
        .with_bits_per_sample(stream_info.bits_per_sample)
        .with_channels(stream_info.channels);

    if let Some(md5) = stream_info.md5 {
        codec_params.with_verification_code(VerificationCheck::Md5(md5));
    }

    // Create the track.
    let mut track = Track::new(serial);

    if let Some(num_frames) = stream_info.n_samples {
        track.with_num_frames(num_frames);
        // Duration equals the number of frames because the timebase is always 1 / sample rate.
        track.with_duration(Duration::from(num_frames));
    }

    track.with_codec_params(CodecParameters::Audio(codec_params));

    // Instantiate the FLAC mapper.
    let mapper = Box::new(FlacMapper { track });

    Ok(Some(mapper))
}

struct FlacPacketParser;

impl PacketParser for FlacPacketParser {
    fn parse_next_packet_dur(&mut self, packet: &[u8]) -> (Duration, Duration) {
        let n = symphonia_bundle_flac::packet_samples(packet).unwrap_or(0);
        (Duration::from(u64::from(n)), Duration::ZERO)
    }
}

struct FlacMapper {
    track: Track,
}

impl Mapper for FlacMapper {
    fn name(&self) -> &'static str {
        "flac"
    }

    fn track(&self) -> &Track {
        &self.track
    }

    fn track_mut(&mut self) -> &mut Track {
        &mut self.track
    }

    fn make_parser(&self) -> Option<Box<dyn super::PacketParser>> {
        Some(Box::new(FlacPacketParser))
    }

    fn map_packet(&mut self, packet: &[u8]) -> Result<MapResult> {
        let mut reader = BufReader::new(packet);
        match reader.read_u8()? {
            // A packet type of 0xff is an audio packet.
            0xff => {
                let (dur, discard) = FlacPacketParser.parse_next_packet_dur(packet);
                return Ok(MapResult::StreamData { dur, discard });
            }
            // Packet types 0x00 and 0x80 are invalid.
            t @ (0x00 | 0x80) => {
                warn!("ogg (flac): flac packet type {t} unexpected");
                return Ok(MapResult::Unknown);
            }
            _ => (),
        }

        // Packet types in the range 0x01 thru 0x7f, and 0x81 thru 0xfe are metadata blocks.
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
        Ok(MapResult::SideData { data: SideData::Metadata { rev, side_data: vec![] } })
    }
}
