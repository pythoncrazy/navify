// Symphonia
// Copyright (c) 2019-2026 The Project Symphonia Developers.
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::{MapResult, Parser};

use symphonia_common::xiph::audio::vorbis::*;
use symphonia_core::codecs::CodecParameters;
use symphonia_core::codecs::audio::AudioCodecParameters;
use symphonia_core::codecs::audio::well_known::CODEC_ID_VORBIS;
use symphonia_core::errors::{Result, decode_error};
use symphonia_core::formats::Track;
use symphonia_core::io::{BitReaderRtl, BufReader, ReadBitsRtl};
use symphonia_core::units::Duration;

use log::warn;

/// The packet type for a comment header.
const VORBIS_PACKET_TYPE_COMMENT: u8 = 3;
/// The packet type for a setup header.
const VORBIS_PACKET_TYPE_SETUP: u8 = 5;

#[derive(Clone, Copy, Default)]
pub struct Vorbis {
    modes_block_flags: u64,
    pub(crate) num_modes: u8,
    bs0_exp: u8,
    bs1_exp: u8,
    pub prev_bs_exp: Option<u8>,
    n_channels: u8,
    pub has_setup_header: bool,
}

impl Vorbis {
    /// Parse the duration and the number of frames to discard for the next packet.
    pub fn duration(&mut self, packet: &[u8]) -> (Duration, Duration) {
        if self.num_modes == 0 {
            return (Duration::ZERO, Duration::ZERO);
        }

        // First bit must be 0 to indicate an audio packet.
        let Some(&first) = packet.first().filter(|b| **b & 1 == 0) else {
            return (Duration::ZERO, Duration::ZERO);
        };

        // Read the mode number and determine the current block size.
        let bits = ilog(u32::from(self.num_modes) - 1);
        let mode = (first >> 1) & ((1u8 << bits) - 1);
        if mode >= self.num_modes {
            return (Duration::ZERO, Duration::ZERO);
        }

        let long = self.modes_block_flags & (1u64 << mode) != 0;
        let exp = if long { self.bs1_exp } else { self.bs0_exp };
        let cur = 1u64 << exp;

        // Calculate the duration and number of frames to discard. Without a previous block, all
        // lapped frames are discarded.
        match self.prev_bs_exp.replace(exp) {
            Some(prev) => (Duration::new(((1u64 << prev) + cur) >> 2), Duration::ZERO),
            None => (Duration::new(cur >> 1), Duration::new(cur >> 1)),
        }
    }

    /// Get the maximum duration between two random access points. A Vorbis decoder will discard
    /// the first half of lapped samples when reset. Therefore, the worst-case random access
    /// period is half the length of the longest block.
    pub fn max_rap_period(&self) -> Duration {
        let period = if self.num_modes == 0 { 0 } else { 1u64 << (self.bs1_exp - 1) };
        Duration::new(period)
    }

    /// Map a header packet. All Vorbis packets indicate the packet type in the first byte. Odd
    /// numbered packet types are header packets.
    pub fn header(&mut self, track: &mut Track, packet: &[u8]) -> Result<MapResult> {
        let Some(data) = packet.get(1..).and_then(|v| v.strip_prefix(b"vorbis")) else {
            return decode_error("ogg (vorbis): header packet signature invalid");
        };
        let mut reader = BufReader::new(data);

        match packet[0] {
            VORBIS_PACKET_TYPE_COMMENT => super::comment(&mut reader),
            VORBIS_PACKET_TYPE_SETUP => {
                if self.has_setup_header {
                    return decode_error("ogg (vorbis): duplicate setup header");
                }

                // Safety: Audio codec parameters are always available if mapper is instantiated.
                let params = track
                    .codec_params
                    .as_mut()
                    .and_then(|p| p.audio_mut())
                    .expect("Vorbis audio parameters");

                // Append the setup header to the extra data.
                let mut extra = params.extra_data.take().expect("Vorbis header").into_vec();
                extra.extend_from_slice(packet);
                params.with_extra_data(extra.into_boxed_slice());

                // Try to read the setup header. The decoder still tries the setup if the timing
                // information can not be parsed.
                match read_setup(&mut reader, self.n_channels) {
                    Ok((num_modes, modes_block_flags)) => {
                        self.num_modes = num_modes;
                        self.modes_block_flags = modes_block_flags;
                    }
                    Err(e) => warn!("ogg (vorbis): setup header timing invalid ({e})"),
                }
                self.has_setup_header = true;

                Ok(MapResult::Unknown)
            }
            packet_type => {
                warn!("ogg (vorbis): packet type {packet_type} unexpected");
                Ok(MapResult::Unknown)
            }
        }
    }
}

pub(super) fn detect(track: &mut Track, buf: &[u8]) -> Option<Parser> {
    // The identification header packet must have the correct size, packet type, signature,
    // version, and framing bit.
    if buf.len() != 30 || !buf.starts_with(b"\x01vorbis\0\0\0\0") || buf[29] != 1 {
        return None;
    }

    // The number of channels, sample rate, and block sizes must be valid.
    let n_channels = buf[11];
    let sample_rate = u32::from_le_bytes(buf[12..16].try_into().expect("four sample rate bytes"));
    let (bs0_exp, bs1_exp) = (buf[28] & 15, buf[28] >> 4);

    if n_channels == 0 || sample_rate == 0 || bs0_exp < 6 || bs1_exp > 13 || bs0_exp > bs1_exp {
        return None;
    }

    // Populate the codec parameters with the information above.
    let mut codec_params = AudioCodecParameters::new();

    codec_params
        .for_codec(CODEC_ID_VORBIS)
        .with_sample_rate(sample_rate)
        .with_extra_data(Box::from(buf));

    if let Some(channels) = vorbis_channels_to_channels(n_channels) {
        codec_params.with_channels(channels);
    }

    track.with_codec_params(CodecParameters::Audio(codec_params));

    Some(Parser::Vorbis(Vorbis { n_channels, bs0_exp, bs1_exp, ..Default::default() }))
}

fn read_setup(reader: &mut BufReader<'_>, n_channels: u8) -> Result<(u8, u64)> {
    // The remaining portion of the setup header packet is read bitwise.
    let mut bs = BitReaderRtl::new(reader.read_buf_bytes_available_ref());

    // Skip the codebooks.
    for _ in 0..=bs.read_bits_leq32(8)? {
        skip_codebook(&mut bs)?;
    }

    // Skip the time-domain transforms (placeholders in Vorbis 1).
    for _ in 0..=bs.read_bits_leq32(6)? {
        if bs.read_bits_leq32(16)? != 0 {
            return decode_error("ogg (vorbis): invalid time domain transform");
        }
    }

    // Skip the floors.
    for _ in 0..=bs.read_bits_leq32(6)? {
        match bs.read_bits_leq32(16)? {
            0 => skip_floor0_setup(&mut bs)?,
            1 => skip_floor1_setup(&mut bs)?,
            _ => return decode_error("ogg (vorbis): invalid floor type"),
        }
    }

    // Skip the residues.
    for _ in 0..=bs.read_bits_leq32(6)? {
        bs.ignore_bits(16)?;
        skip_residue_setup(&mut bs)?;
    }

    // Skip the channel mappings.
    for _ in 0..=bs.read_bits_leq32(6)? {
        if bs.read_bits_leq32(16)? != 0 {
            return decode_error("ogg (vorbis): invalid mapping type");
        }
        skip_mapping_type0_setup(&mut bs, n_channels)?;
    }

    // Read the modes.
    let num_modes = bs.read_bits_leq32(6)? as u8 + 1;
    let mut modes_block_flags = 0;

    for i in 0..num_modes {
        modes_block_flags |= u64::from(bs.read_bool()?) << i;
        // Only window and transform type 0 are allowed in Vorbis 1 (section 4.2.4).
        if bs.read_bits_leq32(32)? != 0 {
            return decode_error("ogg (vorbis): invalid mode window or transform");
        }
        bs.ignore_bits(8)?;
    }

    // Framing flag must be set.
    if !bs.read_bool()? {
        return decode_error("ogg (vorbis): setup header framing flag unset");
    }

    Ok((num_modes, modes_block_flags))
}

fn skip_codebook(bs: &mut BitReaderRtl<'_>) -> Result<()> {
    if bs.read_bits_leq32(24)? != 0x564342 {
        return decode_error("ogg (vorbis): invalid codebook sync");
    }
    let dimensions = bs.read_bits_leq32(16)?;
    let entries = bs.read_bits_leq32(24)?;
    if entries == 0 || dimensions == 0 {
        return decode_error("ogg (vorbis): empty codebook");
    }
    if bs.read_bool()? {
        bs.ignore_bits(5)?;
        let mut left = entries;
        while left > 0 {
            let count = bs.read_bits_leq32(ilog(left))?;
            let Some(rest) = left.checked_sub(count) else {
                return decode_error("ogg (vorbis): invalid codebook");
            };
            left = rest;
        }
    }
    else if bs.read_bool()? {
        for _ in 0..entries {
            if bs.read_bool()? {
                bs.ignore_bits(5)?;
            }
        }
    }
    else {
        bs.ignore_bits(entries * 5)?;
    }
    let values = match bs.read_bits_leq32(4)? {
        0 => return Ok(()),
        1 => Some(lookup1_values(entries, dimensions)),
        2 => entries.checked_mul(dimensions),
        _ => return decode_error("ogg (vorbis): invalid codeword lookup type"),
    };
    bs.ignore_bits(32)?;
    bs.ignore_bits(32)?;
    let width = bs.read_bits_leq32(4)? + 1;
    bs.ignore_bit()?;
    let Some(bits) = values.and_then(|n| n.checked_mul(width)) else {
        return decode_error("ogg (vorbis): codebook too large");
    };
    bs.ignore_bits(bits)?;
    Ok(())
}

fn skip_floor0_setup(bs: &mut BitReaderRtl<'_>) -> Result<()> {
    // floor0_order
    // floor0_rate
    // floor0_bark_map_size
    // floor0_amplitude_bits
    // floor0_amplitude_offset
    bs.ignore_bits(8 + 16 + 16 + 6 + 8)?;
    let floor0_number_of_books = bs.read_bits_leq32(4)? + 1;
    bs.ignore_bits(floor0_number_of_books * 8)?;
    Ok(())
}

fn skip_floor1_setup(bs: &mut BitReaderRtl<'_>) -> Result<()> {
    let count = bs.read_bits_leq32(5)? as usize;
    let mut partitions = [0u8; 31];
    let partitions = &mut partitions[..count];
    let mut classes = 0;
    for class in partitions.iter_mut() {
        *class = bs.read_bits_leq32(4)? as u8;
        classes = classes.max(usize::from(*class) + 1);
    }
    let mut dimensions = [0; 16];
    for d in &mut dimensions[..classes] {
        *d = bs.read_bits_leq32(3)? + 1;
        let bits = bs.read_bits_leq32(2)?;
        let books = (1 << bits) + u32::from(bits != 0);
        bs.ignore_bits(books * 8)?;
    }
    bs.ignore_bits(2)?;
    let width = bs.read_bits_leq32(4)?;
    let values: u32 = partitions.iter().map(|&i| dimensions[usize::from(i)]).sum();
    bs.ignore_bits(values * width)?;
    Ok(())
}

fn skip_residue_setup(bs: &mut BitReaderRtl<'_>) -> Result<()> {
    // residue_begin
    // residue_end
    // residue_partition_size
    bs.ignore_bits(24 + 24 + 24)?;
    let residue_classifications = bs.read_bits_leq32(6)? as u8 + 1;

    // residue_classbook
    bs.ignore_bits(8)?;

    let mut num_codebooks = 0;

    for _ in 0..residue_classifications {
        let low_bits = bs.read_bits_leq32(3)? as u8;
        let high_bits = if bs.read_bool()? { bs.read_bits_leq32(5)? as u8 } else { 0 };
        let is_used = (high_bits << 3) | low_bits;
        num_codebooks += is_used.count_ones();
    }

    bs.ignore_bits(num_codebooks * 8)?;

    Ok(())
}

fn skip_mapping_type0_setup(bs: &mut BitReaderRtl<'_>, audio_channels: u8) -> Result<()> {
    let num_submaps = if bs.read_bool()? { bs.read_bits_leq32(4)? + 1 } else { 1 };

    if bs.read_bool()? {
        // Skip the magnitude and angle channel numbers of each channel coupling.
        let steps = bs.read_bits_leq32(8)? + 1;
        bs.ignore_bits(steps * 2 * ilog(u32::from(audio_channels - 1)))?;
    }

    if bs.read_bits_leq32(2)? != 0 {
        return decode_error("ogg (vorbis): reserved mapping bits non-zero");
    }

    // If the number of submaps is > 1 read the multiplex numbers from the bitstream, otherwise
    // they're all 0.
    if num_submaps > 1 {
        // Mux to use per channel.
        bs.ignore_bits(u32::from(audio_channels) * 4)?;
    }

    // Reserved, floor, and residue to use per submap.
    bs.ignore_bits(num_submaps * (8 + 8 + 8))?;

    Ok(())
}

#[inline(always)]
pub fn ilog(x: u32) -> u32 {
    32 - x.leading_zeros()
}

fn lookup1_values(entries: u32, dimensions: u32) -> u32 {
    let (mut lo, mut hi) = (1, entries + 1);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if mid.checked_pow(dimensions).is_some_and(|n| n <= entries) {
            lo = mid;
        }
        else {
            hi = mid;
        }
    }
    lo
}

#[cfg(test)]
#[test]
fn codebook_roots() {
    assert_eq!(lookup1_values(625, 4), 5);
    assert_eq!(lookup1_values(624, 4), 4);
    assert_eq!(lookup1_values(0xffffff, 65535), 1);
}
