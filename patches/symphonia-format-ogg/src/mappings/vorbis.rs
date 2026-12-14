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

pub fn skip_codebook(bs: &mut BitReaderRtl<'_>) -> Result<()> {
    // Verify codebook synchronization word.
    let sync = bs.read_bits_leq32(24)?;

    if sync != 0x564342 {
        return decode_error("ogg (vorbis): invalid codebook sync");
    }

    // Read codebook number of dimensions and entries.
    let codebook_dimensions = bs.read_bits_leq32(16)? as u16;
    let codebook_entries = bs.read_bits_leq32(24)?;
    let is_length_ordered = bs.read_bool()?;

    if codebook_entries == 0 || codebook_dimensions == 0 {
        return decode_error("ogg (vorbis): empty codebook");
    }

    if !is_length_ordered {
        // Codeword list is not length ordered.
        let is_sparse = bs.read_bool()?;

        if is_sparse {
            // Sparsely packed codeword entry list.
            for _ in 0..codebook_entries {
                if bs.read_bool()? {
                    let _ = bs.read_bits_leq32(5)?;
                }
            }
        }
        else {
            bs.ignore_bits(codebook_entries * 5)?;
        }
    }
    else {
        // Codeword list is length ordered.
        let mut cur_entry = 0;
        let mut _cur_len = bs.read_bits_leq32(5)? + 1;

        loop {
            let num_bits =
                if codebook_entries > cur_entry { ilog(codebook_entries - cur_entry) } else { 0 };

            let num = bs.read_bits_leq32(num_bits)?;

            cur_entry += num;

            if cur_entry > codebook_entries {
                return decode_error("ogg (vorbis): invalid codebook");
            }

            if cur_entry == codebook_entries {
                break;
            }
        }
    }

    // Read and unpack vector quantization (VQ) lookup table.
    let lookup_type = bs.read_bits_leq32(4)?;

    match lookup_type & 0xf {
        0 => (),
        1 | 2 => {
            let _min_value = bs.read_bits_leq32(32)?;
            let _delta_value = bs.read_bits_leq32(32)?;
            let value_bits = bs.read_bits_leq32(4)? + 1;
            let _sequence_p = bs.read_bool()?;

            // Lookup type is either 1 or 2 as per outer match.
            let dimensions = u32::from(codebook_dimensions);
            let values = if lookup_type == 1 {
                Some(lookup1_values(codebook_entries, dimensions))
            }
            else {
                codebook_entries.checked_mul(dimensions)
            };
            let Some(bits) = values.and_then(|v| v.checked_mul(value_bits)) else {
                return decode_error("ogg (vorbis): codebook too large");
            };

            // Multiplicands
            bs.ignore_bits(bits)?;
        }
        _ => return decode_error("ogg (vorbis): invalid codeword lookup type"),
    }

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
    // The number of partitions. 5-bit value, 0..31 range.
    let floor1_partitions = bs.read_bits_leq32(5)? as usize;

    // Parition list of up-to 32 partitions (floor1_partitions), with each partition indicating
    // a 4-bit class (0..16) identifier.
    let mut floor1_partition_class_list = [0; 32];
    let mut floor1_classes_dimensions = [0; 16];

    if floor1_partitions > 0 {
        let mut max_class = 0; // 4-bits, 0..15

        for class_idx in &mut floor1_partition_class_list[..floor1_partitions] {
            *class_idx = bs.read_bits_leq32(4)? as u8;
            max_class = max_class.max(*class_idx);
        }

        let num_classes = usize::from(1 + max_class);

        for dimensions in floor1_classes_dimensions[..num_classes].iter_mut() {
            *dimensions = bs.read_bits_leq32(3)? as u8 + 1;

            let subclass_bits = bs.read_bits_leq32(2)?;

            if subclass_bits != 0 {
                let _main_book = bs.read_bits_leq32(8)?;
            }

            let num_subclasses = 1 << subclass_bits;

            // Sub-class books
            bs.ignore_bits(num_subclasses * 8)?;
        }
    }

    let _floor1_multiplier = bs.read_bits_leq32(2)?;

    let rangebits = bs.read_bits_leq32(4)?;

    for &class_idx in &floor1_partition_class_list[..floor1_partitions] {
        let class_dimensions = u32::from(floor1_classes_dimensions[class_idx as usize]);
        // TODO? No more than 65 elements are allowed.
        bs.ignore_bits(class_dimensions * rangebits)?;
    }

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
