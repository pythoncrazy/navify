// Symphonia
// Copyright (c) 2019-2026 The Project Symphonia Developers.
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::io::{Seek, SeekFrom};

use symphonia_core::checksum::Crc32;
use symphonia_core::errors::{Error, Result, decode_error};
use symphonia_core::io::{BufReader, MediaSourceStream, Monitor, ReadBytes, SeekBuffered};

use log::warn;

const OGG_PAGE_MARKER: [u8; 4] = *b"OggS";
const OGG_PAGE_HEADER_SIZE: usize = 27;

pub const OGG_PAGE_MAX_SIZE: usize = OGG_PAGE_HEADER_SIZE + 255 + 255 * 255;

/// Moves the reader to an absolute position. Seeks the source only if the buffer does not have it.
pub fn return_to(reader: &mut MediaSourceStream<'_>, pos: u64) -> std::io::Result<()> {
    if reader.pos().abs_diff(pos) >= isize::MAX as u64 || reader.seek_buffered(pos) != pos {
        reader.seek(SeekFrom::Start(pos))?;
    }
    Ok(())
}

#[derive(Copy, Clone, Default)]
pub struct PageHeader {
    pub absgp: u64,
    pub serial: u32,
    pub sequence: u32,
    pub is_continuation: bool,
    pub is_first_page: bool,
    pub is_last_page: bool,
}

#[derive(Default)]
pub struct Page {
    pub header: PageHeader,
    ends: Vec<u16>,
    buf: Vec<u8>,
    len: usize,
}

impl Page {
    pub fn packets(&self) -> impl Iterator<Item = &[u8]> {
        let mut start = 0;
        self.ends.iter().map(move |&end| {
            let begin = start;
            start = usize::from(end);
            &self.buf[begin..start]
        })
    }

    pub fn partial(&self) -> &[u8] {
        let start = self.ends.last().copied().unwrap_or(0);
        &self.buf[usize::from(start)..self.len]
    }

    pub(crate) fn read_header(
        reader: &mut impl ReadBytes,
        buf: &mut [u8; OGG_PAGE_HEADER_SIZE],
    ) -> std::io::Result<u64> {
        let mut marker = u32::from_be_bytes(reader.read_quad_bytes()?);
        while marker.to_be_bytes() != OGG_PAGE_MARKER {
            marker = marker << 8 | u32::from(reader.read_byte()?);
        }
        let start = reader.pos() - 4;
        buf[..4].copy_from_slice(&OGG_PAGE_MARKER);
        reader.read_buf_exact(&mut buf[4..])?;
        Ok(start)
    }

    /// Attempts to read the next page. If the page is corrupted or invalid, returns an error.
    pub fn try_next_page<B>(&mut self, reader: &mut B) -> Result<()>
    where
        B: ReadBytes + SeekBuffered,
    {
        self.ends.clear();
        self.len = 0;

        // Record the position immediately after synchronization. If the page is found corrupt the
        // reader will need to seek back here to try to regain synchronization.
        let mut header_buf = [0u8; OGG_PAGE_HEADER_SIZE];
        let sync_pos = Self::read_header(reader, &mut header_buf)? + 4;

        let mut fields = BufReader::new(&header_buf[4..]);

        // There is only one OGG version, and that is version 0.
        if fields.read_byte()? != 0 {
            return decode_error("ogg: invalid ogg version");
        }

        let flags = fields.read_byte()?;

        // Only the first 3 least-significant bits are used for flags.
        if flags & 0xf8 != 0 {
            return decode_error("ogg: invalid flag bits set");
        }

        let header = PageHeader {
            absgp: fields.read_u64()?,
            serial: fields.read_u32()?,
            sequence: fields.read_u32()?,
            is_continuation: flags & 1 != 0,
            is_first_page: flags & 2 != 0,
            is_last_page: flags & 4 != 0,
        };

        let expected = fields.read_u32()?;
        let n = usize::from(fields.read_byte()?);

        // The CRC of the OGG page requires the page checksum bytes to be zeroed.
        header_buf[22..26].fill(0);

        let mut laces = [0u8; 255];
        let laces = &mut laces[..n];
        reader.read_buf_exact(laces)?;

        let len = laces.iter().map(|&n| usize::from(n)).sum::<usize>();

        if len > self.buf.len() {
            self.buf.resize(len.next_multiple_of(8192), 0);
        }
        reader.read_buf_exact(&mut self.buf[..len])?;

        let mut crc = Crc32::new(0);
        crc.process_buf_bytes(&header_buf);
        crc.process_buf_bytes(laces);
        crc.process_buf_bytes(&self.buf[..len]);

        // If the CRC for the page is incorrect, then the page is corrupt.
        if crc.crc() != expected {
            warn!("crc mismatch: expected {expected:#x}, got {:#x}", crc.crc());

            // Seek back to the immediately after the previous sync position.
            reader.seek_buffered(sync_pos);

            return decode_error("ogg: crc mismatch");
        }

        // A segment with a length < 255 indicates that the segment is the end of a packet.
        let mut end = 0u16;
        for &lace in laces.iter() {
            end += u16::from(lace);
            if lace < 255 {
                self.ends.push(end);
            }
        }
        self.len = len;

        self.header = header;

        Ok(())
    }

    /// Reads the next page. If the next page is corrupted or invalid, the page is discarded and
    /// the reader tries again until a valid page is read or end-of-stream.
    pub fn next_page<B>(&mut self, reader: &mut B) -> Result<()>
    where
        B: ReadBytes + SeekBuffered,
    {
        loop {
            match self.try_next_page(reader) {
                Err(Error::DecodeError(e)) => warn!("{e}"),
                other => return other,
            }
        }
    }

    /// Reads the next page with a specific serial. Unless `partial` is set, a packet must end on
    /// the page. If the next page is corrupted or invalid, the page is discarded and the reader
    /// tries again until a valid page is read or end-of-stream.
    pub fn next_page_for_serial<B>(&mut self, reader: &mut B, serial: u32, partial: bool) -> Result<()>
    where
        B: ReadBytes + SeekBuffered,
    {
        loop {
            self.next_page(reader)?;

            if self.header.serial == serial && (partial || self.header.absgp != u64::MAX) {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
#[test]
fn a_short_page_cannot_expose_old_packet_bytes() {
    let mut data = [0u8; 30];
    data[..4].copy_from_slice(&OGG_PAGE_MARKER);
    data[26..].copy_from_slice(&[1, 4, 8, 9]);
    let mut reader = MediaSourceStream::new(Box::new(std::io::Cursor::new(data)), Default::default());
    let mut page = Page { ends: vec![4], buf: vec![1; 4], len: 4, ..Page::default() };
    assert!(page.try_next_page(&mut reader).is_err());
    assert!(page.packets().next().is_none() && page.partial().is_empty());
}
