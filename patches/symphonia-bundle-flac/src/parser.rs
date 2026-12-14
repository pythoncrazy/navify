// Symphonia
// Copyright (c) 2019-2026 The Project Symphonia Developers.
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::io::ErrorKind;

use symphonia_common::xiph::audio::flac::StreamInfo;
use symphonia_core::checksum::Crc16Ansi;
use symphonia_core::errors::{Error, Result, decode_error};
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
}

impl Fragment {
    /// Create a new packet fragment with the given buffer.
    fn new(data: Box<[u8]>) -> Option<Self> {
        let total_len = data.len();
        if total_len < 2 {
            return None;
        }
        let mut crc16 = Crc16Ansi::new(0);
        crc16.process_buf_bytes(&data);
        Some(Self { data, crc16, total_len })
    }

    fn update(&mut self, frag: &Fragment) -> bool {
        self.total_len += frag.data.len();
        self.crc16.process_buf_bytes(&frag.data);
        self.crc16.crc() == 0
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
        let (header, data) = if frag.crc16.crc() == 0 {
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
        let n = self.count.min(4);
        let mut avg = self.sizes[..n].iter().sum::<usize>().checked_div(n).unwrap_or(0);
        loop {
            let result = match self.try_read_fragment(reader, avg) {
                Ok(Some(frag)) => {
                    if let Some(p) = self.packet(frag, avg) {
                        return Ok(Some(p));
                    }
                    continue;
                }
                Ok(None) => {
                    warn!("synchronization lost");
                    avg = 0;
                    self.resync(reader).map(|_| ())
                }
                Err(e) => Err(e),
            };

            match result {
                Ok(()) => (),
                Err(Error::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => {
                    if let Some(total) = self.info.n_samples {
                        let end =
                            self.last.as_ref().map_or(0, |h| self.sync(h).next_ts().get() as u64);
                        if end < total {
                            return decode_error("flac: the stream ends before the last sample");
                        }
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

    fn try_read_fragment(
        &self,
        reader: &mut (impl ReadBytes + SeekBuffered),
        avg: usize,
    ) -> Result<Option<Fragment>> {
        let mut buf = vec![0; avg.clamp(1024, 32768) + FLAC_MAX_FRAME_HEADER_SIZE];
        let mut end: usize = 0;
        loop {
            let pos = end.saturating_sub(FLAC_MAX_FRAME_HEADER_SIZE).max(1);
            match reader.read_buf(&mut buf[end..]) {
                Ok(0) => break,
                Ok(n) => end += n,
                Err(e) if e.kind() == ErrorKind::UnexpectedEof && end > 0 => break,
                Err(e) => return Err(e.into()),
            }
            if let Some(size) = self.next_header(&buf[pos..end]) {
                reader.seek_buffered_rev(end - pos - size);
                end = pos + size;
                break;
            }
            if end >= FLAC_MAX_FRAME_SIZE + FLAC_MAX_FRAME_HEADER_SIZE {
                return Ok(None);
            }
            buf.resize(end + 1024, 0);
        }
        if end == 0 {
            return Err(std::io::Error::from(ErrorKind::UnexpectedEof).into());
        }
        buf.truncate(end);
        Ok(Fragment::new(buf.into_boxed_slice()))
    }

    fn next_header(&self, buf: &[u8]) -> Option<usize> {
        let words = buf.chunks_exact(8);
        let tail = buf.len() - words.remainder().len();
        let candidates = words
            .enumerate()
            .filter(|(_, word)| {
                bits::contains_ones_byte_u64(u64::from_ne_bytes(
                    (*word).try_into().expect("eight bytes"),
                ))
            })
            .flat_map(|(i, _)| i * 8..i * 8 + 8);
        candidates.chain(tail..buf.len()).find(|&pos| {
            let frame = &buf[pos..];
            if !is_likely_frame_header(frame) {
                return false;
            }
            let sync = u16::from_be_bytes([frame[0], frame[1]]);
            read_frame_header(&mut BufReader::new(&frame[2..]), sync)
                .is_ok_and(|h| strict_frame_header_check(&self.info, &h, self.last.as_ref()))
        })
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

#[test]
fn truncated_fragment_has_no_footer() {
    assert!(Fragment::new(Box::new([])).is_none());
    assert!(Fragment::new(Box::new([1])).is_none());
}
