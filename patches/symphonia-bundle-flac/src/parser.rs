// Symphonia
// Copyright (c) 2019-2026 The Project Symphonia Developers.
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use symphonia_common::xiph::audio::flac::StreamInfo;
use symphonia_core::checksum::Crc16Ansi;
use symphonia_core::errors::{Error, Result};
use symphonia_core::io::{BufReader, Monitor, ReadBytes, SeekBuffered};
use symphonia_core::packet::Packet;
use symphonia_core::units::{Duration, Timestamp};
use symphonia_core::util::bits;

use log::warn;

use crate::frame::*;

/// A FLAC packet fragment.
struct Fragment {
    /// The fragment data.
    data: Box<[u8]>,
    /// A running total CRC16 of a packet if it started at the first byte of this fragment.
    crc16: Crc16Ansi,
    /// The running total size of a packet if it started at the first byte of this fragment.
    total_len: usize,
    /// True if the CRC16 of this fragment, excluding the footer, matches the CRC16 in the footer.
    crc_match: bool,
}

impl Fragment {
    /// Create a new packet fragment with the given buffer.
    fn new(data: Box<[u8]>) -> Option<Self> {
        let total_len = data.len();
        if total_len < 2 {
            return None;
        }
        let mut crc16 = Crc16Ansi::new(0);
        let crc_match = Self::check(&mut crc16, &data);
        Some(Self { data, crc16, total_len, crc_match })
    }

    /// Update the CRC16 with the given fragment data. Returns true if the CRC16 of the data,
    /// excluding the two footer bytes, matches the CRC16 in the footer.
    fn check(crc: &mut Crc16Ansi, data: &[u8]) -> bool {
        let (top, footer) = data.split_at(data.len() - 2);
        crc.process_buf_bytes(top);
        let valid = crc.crc() == u16::from_be_bytes([footer[0], footer[1]]);
        crc.process_buf_bytes(footer);
        valid
    }

    /// Append the fragment to the running CRC.
    fn update(&mut self, frag: &Fragment) -> bool {
        self.total_len += frag.data.len();
        Self::check(&mut self.crc16, &frag.data)
    }

    /// Parse the frame header from the fragment.
    fn parse_header(&self) -> Option<FrameHeader> {
        let mut reader = BufReader::new(&self.data);
        let sync = reader.read_be_u16().ok()?;
        read_frame_header(&mut reader, sync).ok()
    }
}

/// Frame resynchronization information.
pub struct ResyncInfo {
    /// The timestamp of the first audio frame in the packet.
    pub ts: Timestamp,
    /// The number of audio frames in the packet.
    pub dur: Duration,
}

impl ResyncInfo {
    /// Get the timestamp of the next frame.
    #[inline]
    pub fn next_ts(&self) -> Timestamp {
        self.ts.checked_add(self.dur).expect("flac timestamp + duration cannot exceed 37 bits")
    }
}

#[derive(Default)]
pub struct PacketParser {
    /// Stream information.
    pub(super) info: StreamInfo,
    /// Queue of fragments to merge to form a packet.
    frags: Vec<Fragment>,
    /// The last valid header.
    last: Option<FrameHeader>,
    /// The sizes of the last packets for the moving average frame size.
    sizes: [usize; 4],
    /// The total number of packets parsed.
    count: usize,
}

impl PacketParser {
    pub fn new(info: StreamInfo) -> Self {
        Self { info, ..Default::default() }
    }

    /// Calculate the resynchronization information for a frame header.
    fn sync(&self, h: &FrameHeader) -> ResyncInfo {
        let ts = match h.block_sequence {
            BlockSequence::BySample(n) => n,
            BlockSequence::ByFrame(n) => {
                let fixed = self.info.block_len_min == self.info.block_len_max;
                let len = if fixed { self.info.block_len_min } else { h.block_num_samples };
                u64::from(n) * u64::from(len)
            }
        };
        ResyncInfo { ts: Timestamp::new(ts as i64), dur: Duration::from(h.block_num_samples) }
    }

    /// Push a fragment onto the packet and try to build a complete packet from it. A frame may
    /// never exceed 16MB as per the FLAC specification, or the maximum frame size stated in the
    /// stream information block. If an average frame size is established, do not exceed it by a
    /// factor of 4. Do not exceed a depth of 4 fragments, either.
    fn packet(&mut self, frag: Fragment, avg: usize) -> Option<Packet> {
        let (header, data) = if frag.crc_match {
            // The fragment has a CRC that matches the expected CRC.
            (frag.parse_header()?, frag.data)
        }
        else if let Some(i) = self.frags.iter_mut().position(|f| f.update(&frag)) {
            // A range of fragments has been found that forms a packet. Merge all fragments from
            // the matching fragment up-to and including the new fragment.
            let header = self.frags[i].parse_header()?;
            let mut data = Vec::with_capacity(self.frags[i].total_len);
            for f in &self.frags[i..] {
                data.extend_from_slice(&f.data);
            }
            data.extend_from_slice(&frag.data);
            (header, data.into_boxed_slice())
        }
        else {
            // A range of fragments has not been found that forms a packet.
            let max = match self.info.frame_byte_len_max {
                0 => FLAC_MAX_FRAME_SIZE,
                n => n as usize,
            };
            let limit = if avg == 0 { max } else { max.min(4 * avg) };
            if self.frags.len() >= 4 || self.frags.first().is_some_and(|f| f.total_len > limit) {
                warn!("dropping fragment: packet exceeds the fragment or size limit");
                self.frags.remove(0);
            }
            self.frags.push(frag);
            return None;
        };

        // Drop all existing fragments.
        self.frags.clear();

        let sync = self.sync(&header);
        self.last = Some(header);
        self.sizes[self.count % 4] = data.len();
        self.count = self.count.wrapping_add(1);

        Some(Packet::new(0, sync.ts, sync.dur, data))
    }

    /// Parse the next packet from the stream.
    pub fn parse(&mut self, reader: &mut (impl ReadBytes + SeekBuffered)) -> Result<Option<Packet>> {
        loop {
            let n = self.count.min(4);
            let avg = self.sizes[..n].iter().sum::<usize>().checked_div(n).unwrap_or(0);

            let result = match self.try_read_fragment(reader, avg) {
                Ok(Some(frag)) => {
                    if let Some(p) = self.packet(frag, avg) {
                        return Ok(Some(p));
                    }
                    continue;
                }
                Ok(None) => {
                    warn!("synchronization lost");
                    self.resync(reader).map(|_| ())
                }
                Err(e) => Err(e),
            };

            match result {
                Ok(()) => continue,
                Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    // If the required information is available, verify that atleast the expected
                    // number of audio frames were demuxed.
                    let truncated = match (self.info.n_samples, self.last.as_ref()) {
                        (Some(total), Some(h)) => (self.sync(h).next_ts().get() as u64) < total,
                        _ => false,
                    };
                    if truncated {
                        return Err(Error::IoError(e));
                    }
                    return Ok(None);
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Resync the reader to the start of the next frame.
    pub fn resync(&mut self, reader: &mut (impl ReadBytes + SeekBuffered)) -> Result<ResyncInfo> {
        loop {
            let sync = sync_frame(reader)?;
            let pos = reader.pos() - 2;

            // Do a strict frame header check with no previous header.
            let header = read_frame_header(reader, sync)
                .ok()
                .filter(|h| strict_frame_header_check(&self.info, h, None));

            if let Some(h) = header {
                // Rewind the reader back to the start of the frame and reset the parser. The
                // reader may already be at the start of the frame after a seek, so reset even
                // when it did not move.
                reader.seek_buffered(pos);
                self.frags.clear();
                self.last = None;
                self.count = 0;
                return Ok(self.sync(&h));
            }

            // If the header check failed, then seek to one byte past the start of the false frame
            // and continue trying to resynchronize.
            reader.seek_buffered(pos + 1);
        }
    }

    /// Tries to read a fragment upto the maximum size of a FLAC frame using the reader and returns
    /// it. If a fragment cannot be read, then the reader has lost synchronization and must be
    /// resynchronized.
    fn try_read_fragment(
        &self,
        reader: &mut (impl ReadBytes + SeekBuffered),
        avg: usize,
    ) -> Result<Option<Fragment>> {
        // The initial number of bytes to read.
        //
        // For this we use the average frame size clamped to a reasonable size with an added bias of
        // the maximum frame header size so that if the frame size is constant we don't do a second
        // read to synchronize to the next frame header.
        let init_read_size = avg.clamp(1024, 32768) + FLAC_MAX_FRAME_HEADER_SIZE;

        // Buffer in which the fragment will be read.
        let mut buf: Vec<u8> = vec![0; init_read_size];

        // Do the initial read.
        //
        // Note: This will always read atleast a single byte, or return an error (i.e., EOF).
        let mut end = reader.read_buf(&mut buf)?;

        if end == 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
        }

        // Invariant: The packet parser was synchronized before starting to read_fragment.
        //
        // If the previous call left the reader on a fragment boundary then we need to skip past one
        // byte so we don't get stuck synchronizing to the same frame header it synchronized to.
        //
        // If the last call could not fully read to the next frame header (due to IO errors, etc.),
        // then by definition there is more data to read belonging the previous call's fragment.
        // Therefore, the next byte should not be a new frame header so it is safe to also skip the
        // first byte.
        let mut pos = 1;

        // Read until the next frame header is found, or an IO error such as EOF.
        let size = 'found: loop {
            // Find the next frame header. Start by searching for the sync preamble.
            while let Some((offset, sync)) = scan_for_sync_preamble(&buf[pos..end]) {
                let size = pos + offset;

                let frame = &buf[size..end];

                // If the frame buffer passes a quick sanity check, then attempt to parse the
                // frame header in its entirety, and perform a strict header check with the last
                // header for monotonicity.
                if is_likely_frame_header(frame) {
                    let valid = read_frame_header(&mut BufReader::new(&frame[2..]), sync)
                        .ok()
                        .filter(|h| strict_frame_header_check(&self.info, h, self.last.as_ref()));

                    if valid.is_some() {
                        // Rewind the reader such that the next read will start on the sync
                        // word of the frame header.
                        reader.seek_buffered_rev(end - size);

                        break 'found size;
                    }
                }

                // Continue scanning one byte after the false-positive preamble.
                pos += offset + 1;
            }

            // If enough data has been read such even a FLAC frame of the maximum size should've
            // been fully read, and the header for the next frame found, then synchronization has
            // been lost.
            if end >= FLAC_MAX_FRAME_SIZE + FLAC_MAX_FRAME_HEADER_SIZE {
                return Ok(None);
            }

            // Calculate the required buffer size after reading a new 1kB chunk of data, and grow
            // the buffer if necessary.
            let next_read_end = end + 1024;
            buf.resize(next_read_end, 0);

            // After reading a new chunk of data, reconsider up-to 16 bytes (the maximum FLAC frame
            // header size) of old data such that if a frame header was partially read in the last
            // iteration it will be considered again in the next iteration.
            pos = end.saturating_sub(FLAC_MAX_FRAME_HEADER_SIZE).max(1);

            // Read the new chunk.
            end += match reader.read_buf(&mut buf[end..next_read_end]) {
                Ok(0) => break 'found end,
                Ok(read) => read,
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break 'found end,
                Err(e) => return Err(e.into()),
            }
        };

        // Truncate the buffer at the start of the new frame header.
        buf.truncate(size);

        Ok(Fragment::new(buf.into_boxed_slice()))
    }
}

fn strict_frame_header_check(
    stream_info: &StreamInfo,
    header: &FrameHeader,
    last_header: Option<&FrameHeader>,
) -> bool {
    let fixed = stream_info.block_len_min == stream_info.block_len_max;
    let sequence = |h: &FrameHeader| match h.block_sequence {
        BlockSequence::BySample(n) => n,
        BlockSequence::ByFrame(n) => u64::from(n),
    };
    let n = sequence(header);
    let channels = match header.channel_assignment {
        ChannelAssignment::Independant(n) => n,
        _ => 2,
    };

    // Sample rate, bits per sample, and the number of channels are fixed for the stream. All
    // blocks should have a block length within the stated bounds, and the sequence number (frame
    // number or sample number) must be monotonic and consistent with the blocking strategy of
    // the stream.
    header.sample_rate.is_none_or(|r| r == stream_info.sample_rate)
        && header.bits_per_sample.is_none_or(|b| b == stream_info.bits_per_sample)
        && header.block_num_samples <= stream_info.block_len_max
        && matches!(header.block_sequence, BlockSequence::ByFrame(_)) == fixed
        && (n == 0 || n > last_header.map_or(0, sequence))
        && channels as usize == stream_info.channels.count()
}

/// Scan for frame synchronization premable, and if one is found, return the position of it in
/// buf.
fn scan_for_sync_preamble(buf: &[u8]) -> Option<(usize, u16)> {
    for (p, chunk) in buf.chunks_exact(8).enumerate() {
        // If there is no possibility of a preamble in this chunk (no 0xff byte), then skip to the
        // next chunk.
        let word = u64::from_ne_bytes(chunk.try_into().expect("eight bytes"));
        if !bits::contains_ones_byte_u64(word) {
            continue;
        }

        // Otherwise, there *may* be a frame synchronization preamble in this chunk, or partially in
        // this chunk.
        let mut sync = 0u16;

        // Starting from the beginning of this chunk, read up-to 9 bytes to find the synchronization
        // preamble. 9 bytes must be read to ensure that if the premable started on the last byte
        // of a chunk, then it will be found.
        for (i, byte) in buf[8 * p..].iter().take(8 + 1).enumerate() {
            sync = (sync << 8) | u16::from(*byte);

            if (sync & 0xfffc) == 0xfff8 {
                let offset = (8 * p) + i - 1;
                return Some((offset, sync));
            }
        }
    }

    // No preamble found.
    None
}

#[test]
fn truncated_fragment_has_no_footer() {
    assert!(Fragment::new(Box::new([])).is_none());
    assert!(Fragment::new(Box::new([1])).is_none());
}
