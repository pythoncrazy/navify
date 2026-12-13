// Symphonia
// Copyright (c) 2019-2026 The Project Symphonia Developers.
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::collections::{BTreeMap, VecDeque};
use std::io::{Seek, SeekFrom};

use symphonia_core::errors::{Error, Result, SeekErrorKind};
use symphonia_core::errors::{decode_error, reset_error, seek_error, unsupported_error};
use symphonia_core::formats::prelude::*;
use symphonia_core::formats::probe::{ProbeFormatData, ProbeableFormat, Score, Scoreable};
use symphonia_core::formats::well_known::FORMAT_ID_OGG;
use symphonia_core::io::*;
use symphonia_core::meta::{Metadata, MetadataLog, MetadataSideData};
use symphonia_core::support_format;

use log::{debug, info, warn};

use super::common::SideData;
use super::logical::LogicalStream;
use super::mappings;
use super::page::*;
use super::physical;

const OGG_FORMAT_INFO: FormatInfo =
    FormatInfo { format: FORMAT_ID_OGG, short_name: "ogg", long_name: "Ogg" };

/// OGG demultiplexer.
///
/// `OggReader` implements a demuxer for Xiph's OGG container format.
pub struct OggReader<'s> {
    reader: MediaSourceStream<'s>,
    media_info: MediaInfo,
    tracks: Vec<Track>,
    chapters: Option<ChapterGroup>,
    metadata: MetadataLog,
    /// The page reader.
    pages: PageReader,
    /// `LogicalStream` for each serial.
    streams: BTreeMap<u32, LogicalStream>,
    /// The position of the first byte of the current physical stream.
    phys_byte_range_start: u64,
    /// The position of the first byte of the next physical stream, if available.
    phys_byte_range_end: Option<u64>,
}

impl<'s> OggReader<'s> {
    pub fn try_new(mut mss: MediaSourceStream<'s>, opts: FormatOptions) -> Result<Self> {
        // A seekback buffer equal to the maximum OGG page size is required for this reader.
        mss.ensure_seekback_buffer(OGG_PAGE_MAX_SIZE);

        let pages = PageReader::try_new(&mut mss)?;

        if !pages.header().is_first_page {
            return unsupported_error("ogg: page is not marked as first");
        }

        let mut ogg = OggReader {
            reader: mss,
            media_info: Default::default(),
            tracks: Default::default(),
            chapters: opts.external_data.chapters,
            metadata: opts.external_data.metadata.unwrap_or_default(),
            streams: Default::default(),
            pages,
            phys_byte_range_start: 0,
            phys_byte_range_end: None,
        };

        ogg.start_new_physical_stream()?;

        Ok(ogg)
    }

    fn buffered(&mut self) -> Result<Option<&mut VecDeque<Packet>>> {
        let serial = loop {
            let serial = self.pages.header().serial;

            // Packets are only ever buffered in the logical stream of the current page.
            if self.streams.get(&serial).is_some_and(|s| !s.packets.is_empty()) {
                break serial;
            }

            match self.pages.next_page(&mut self.reader) {
                Err(Error::IoError(e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof
                        && self
                            .streams
                            .values()
                            .all(|s| s.has_read_last_page().unwrap_or(true)) =>
                {
                    // All streams read their last page. End of stream has been reached.
                    return Ok(None);
                }
                r => r?,
            }

            let page = self.pages.page();

            // If the page is marked as a first page, then try to start a new physical stream.
            if page.header.is_first_page {
                self.start_new_physical_stream()?;
                return reset_error();
            }

            if let Some(stream) = self.streams.get_mut(&page.header.serial) {
                stream.read_page(&page, false)?;
            }
        };

        Ok(Some(&mut self.streams.get_mut(&serial).expect("buffered stream").packets))
    }

    fn do_seek(&mut self, serial: u32, required_ts: Timestamp) -> Result<SeekedTo> {
        // The stream being seeked.
        let stream = match self.streams.get_mut(&serial) {
            Some(s) => s,
            None => return decode_error("ogg: serial not found in streams"),
        };

        // Subtract the maximum duration between random access points from the required timestamp.
        // This ensures any frames that need to be consumed or discarded by the decoder on reset
        // are dealt with before the required timestamp.
        let target_ts = required_ts.saturating_sub(stream.max_rap_period());

        debug!("seek: target_ts={target_ts} (rap={})", required_ts.saturating_delta(target_ts));

        // If the reader is seekable, then use the bisection method to coarsely seek to the nearest
        // page that ends before the required timestamp.
        if self.reader.is_seekable() {
            // Bisection method byte ranges. When these two values are equal, the bisection has
            // converged on the position of the correct page.
            let mut start_byte_pos = self.phys_byte_range_start;
            let mut end_byte_pos = match self.phys_byte_range_end {
                Some(v) => v,
                None => return decode_error("ogg: physical byte range end is unknown"),
            };

            // Navify: interpolate the first steps from the timestamps of the range ends, and aim
            // a quarter of the linear scan range before the target. Over a network, each step
            // is one request. A page near the target starts the linear scan at once.
            let near = 2 * OGG_PAGE_MAX_SIZE as u64;
            let track = stream.track();
            let (mut lo_ts, mut hi_ts) = match track.num_frames {
                Some(n) => (track.start_ts.get(), track.start_ts.get().saturating_add(n as i64)),
                None => (0, 0),
            };
            let target = target_ts.get();
            let mut steps = 0;
            while end_byte_pos.saturating_sub(start_byte_pos) > near {
                let range = (end_byte_pos - start_byte_pos) as f64;
                let per_ts = range / hi_ts.saturating_sub(lo_ts).max(1) as f64;
                let mid_byte_pos = if steps < 3 && hi_ts > lo_ts {
                    let at = target.saturating_sub(lo_ts) as f64 * per_ts - (near / 4) as f64;
                    start_byte_pos + (at.max(0.0) as u64).min(end_byte_pos - start_byte_pos - near / 2)
                }
                else {
                    start_byte_pos + (end_byte_pos - start_byte_pos) / 2
                };
                steps += 1;

                // Seek to the middle of the byte range.
                self.reader.seek(SeekFrom::Start(mid_byte_pos))?;

                // Read the next page.
                match self.pages.next_page_for_serial(&mut self.reader, serial) {
                    Ok(_) => (),
                    _ => {
                        // No more pages for the stream from the mid-point onwards.
                        debug!(
                            "seek: bisect step: byte_range=\
                            [{start_byte_pos}, {mid_byte_pos}, {end_byte_pos}]",
                        );

                        end_byte_pos = mid_byte_pos;
                        continue;
                    }
                }

                // Probe the page to get the start and end timestamp.
                let (start_ts, end_ts) = stream.inspect_page(&self.pages.page());

                debug!(
                    "seek: bisect step: page={{ start_ts={start_ts}, end_ts={end_ts} }} \
                    byte_range=[{start_byte_pos}, {mid_byte_pos}, {end_byte_pos}]",
                );

                if target_ts < start_ts {
                    // The required timestamp is less-than the timestamp of the first sample in the
                    // page. Update the upper bound and bisect again.
                    end_byte_pos = mid_byte_pos;
                    hi_ts = start_ts.get();
                }
                else if target_ts > end_ts {
                    // The required timestamp is greater-than the timestamp of the final sample in
                    // the in the page. Update the lower bound and bisect again.
                    start_byte_pos = mid_byte_pos;
                    lo_ts = end_ts.get();
                    if steps <= 3 && (target.saturating_sub(lo_ts) as f64 * per_ts) < (near / 2) as f64 {
                        break;
                    }
                }
                else {
                    // The sample with the required timestamp is contained in the page. The
                    // bisection has converged on the correct page so stop the bisection.
                    start_byte_pos = mid_byte_pos;
                    end_byte_pos = mid_byte_pos;
                    break;
                }
            }

            // If the bisection did not converge, then the linear search must continue from the
            // lower-bound (start) position of what would've been the next iteration of bisection.
            if start_byte_pos != end_byte_pos {
                self.reader.seek(SeekFrom::Start(start_byte_pos))?;

                match self.pages.next_page_for_serial(&mut self.reader, serial) {
                    Ok(_) => (),
                    _ => return seek_error(SeekErrorKind::OutOfRange),
                }
            }

            // Reset all logical bitstreams since the physical stream will be reading from a new
            // location now.
            for (&s, stream) in self.streams.iter_mut() {
                stream.reset();

                // Read in the current page since it contains our timestamp.
                if s == serial {
                    stream.read_page(&self.pages.page(), false)?;
                }
            }
        }

        // Consume packets until reaching the desired timestamp.
        while let Some(packets) = self.buffered()? {
            while let Some(packet) = packets.front() {
                let end = packet.pts.checked_add(packet.dur);

                if packet.track_id == serial && end.is_none_or(|end| end >= target_ts) {
                    debug!(
                        "seeked track={:#x} to packet_ts={} (delta={})",
                        serial,
                        packet.pts,
                        packet.pts.saturating_delta(required_ts),
                    );

                    return Ok(SeekedTo { track_id: serial, actual_ts: packet.pts, required_ts });
                }

                packets.pop_front();
            }
        }

        seek_error(SeekErrorKind::OutOfRange)
    }

    fn start_new_physical_stream(&mut self) -> Result<()> {
        // The new mapper set.
        let mut streams = BTreeMap::<u32, LogicalStream>::new();

        // The start of page position.
        let mut byte_range_start = self.reader.pos();

        // Pre-condition: This function is only called when the current page is marked as a
        // first page.
        assert!(self.pages.header().is_first_page);

        info!("starting new physical stream");

        // The first page of each logical stream, marked with the first page flag, must contain the
        // identification packet for the encapsulated codec bitstream. The first page for each
        // logical stream from the current logical stream group must appear before any other pages.
        // That is to say, if there are N logical streams, then the first N pages must contain the
        // identification packets for each respective logical stream.
        loop {
            let header = self.pages.header();

            if !header.is_first_page {
                break;
            }

            byte_range_start = self.reader.pos();

            // There should only be a single packet, the identification packet, in the first page.
            if let Some(pkt) = self.pages.first_packet() {
                // If a stream mapper has been detected, create a logical stream with it.
                if let Some(mapper) = mappings::detect(header.serial, pkt)? {
                    info!(
                        "selected {} mapper for stream with serial={:#x}",
                        mapper.name(),
                        header.serial
                    );

                    streams.insert(header.serial, LogicalStream::new(mapper));
                }
            }

            // Read the next page.
            self.pages.try_next_page(&mut self.reader)?;
        }

        // Each logical stream may contain additional header packets after the identification packet
        // that contains format-relevant information such as setup and metadata. These packets,
        // for all logical streams, should be grouped together after the identification packets.
        // Reading pages consumes these headers and returns any relevant data as side data. Read
        // pages until all headers are consumed and the first bitstream packets are buffered.
        loop {
            let page = self.pages.page();

            if let Some(stream) = streams.get_mut(&page.header.serial) {
                let side_data = stream.read_page(&page, true)?;

                // Consume each piece of side data.
                for SideData::Metadata { rev, side_data } in side_data {
                    self.metadata.push(rev);

                    for data in side_data {
                        if let MetadataSideData::Chapters(chapters) = data {
                            self.chapters = Some(chapters);
                        }
                    }
                }

                if !stream.packets.is_empty() {
                    break;
                }
            }

            // The current page has been consumed and we're committed to reading a new one. Record
            // the end of the current page.
            byte_range_start = self.reader.pos();

            self.pages.try_next_page(&mut self.reader)?;
        }

        // Probe the logical streams for their start and end pages.
        physical::probe_stream_start(
            &mut self.reader,
            &mut self.pages,
            &mut streams,
            byte_range_start,
        )?;

        let mut byte_range_end = Default::default();

        // If the media source stream is seekable, then try to determine the duration of each
        // logical stream, and the length in bytes of the physical stream.
        if self.reader.is_seekable() {
            if let Some(total_len) = self.reader.byte_len() {
                byte_range_end = physical::probe_stream_end(
                    &mut self.reader,
                    &mut self.pages,
                    &mut streams,
                    byte_range_start,
                    total_len,
                )?;
            }
        }

        // At this point it can safely be assumed that a new physical stream is starting.

        // Clear the existing track listing.
        self.tracks.clear();

        // Add a track for each logical stream.
        for (&serial, stream) in streams.iter() {
            // Warn if the track is not ready. This should not happen if the physical stream was
            // muxed properly.
            if !stream.is_ready() {
                warn!("track for serial={serial:#x} may not be ready");
            }

            self.tracks.push(stream.track().clone());
        }

        // Update media information.
        self.media_info = MediaInfo::from_tracks(&self.tracks);

        // Replace all logical streams with the new set.
        self.streams = streams;

        // Store the lower and upper byte boundaries of the physical stream for seeking.
        self.phys_byte_range_start = byte_range_start;
        self.phys_byte_range_end = byte_range_end;

        Ok(())
    }
}

impl Scoreable for OggReader<'_> {
    fn score(_src: ScopedStream<&mut MediaSourceStream<'_>>) -> Result<Score> {
        Ok(Score::Supported(255))
    }
}

impl ProbeableFormat<'_> for OggReader<'_> {
    fn try_probe_new(
        mss: MediaSourceStream<'_>,
        opts: FormatOptions,
    ) -> Result<Box<dyn FormatReader + '_>> {
        Ok(Box::new(OggReader::try_new(mss, opts)?))
    }

    fn probe_data() -> &'static [ProbeFormatData] {
        &[support_format!(
            OGG_FORMAT_INFO,
            &["ogg", "ogv", "oga", "ogx", "ogm", "spx", "opus"],
            &["video/ogg", "audio/ogg", "application/ogg"],
            &[b"OggS"]
        )]
    }
}

impl FormatReader for OggReader<'_> {
    fn format_info(&self) -> &FormatInfo {
        &OGG_FORMAT_INFO
    }

    fn media_info(&self) -> &MediaInfo {
        &self.media_info
    }

    fn next_packet(&mut self) -> Result<Option<Packet>> {
        Ok(self.buffered()?.and_then(VecDeque::pop_front))
    }

    fn metadata(&mut self) -> Metadata<'_> {
        self.metadata.metadata()
    }

    fn chapters(&self) -> Option<&ChapterGroup> {
        self.chapters.as_ref()
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn seek(&mut self, _mode: SeekMode, to: SeekTo) -> Result<SeekedTo> {
        // Get the timestamp of the desired audio frame.
        let serial = match &to {
            SeekTo::Timestamp { track_id, .. } => *track_id,
            SeekTo::Time { track_id, .. } => track_id
                .or_else(|| self.tracks.first().map(|t| t.id))
                .ok_or(Error::SeekError(SeekErrorKind::Unseekable))?,
        };

        let track = self
            .streams
            .get(&serial)
            .ok_or(Error::SeekError(SeekErrorKind::InvalidTrack))?
            .track();

        let ts = match to {
            SeekTo::Timestamp { ts, .. } => ts,
            SeekTo::Time { time, .. } => track
                .time_base
                .ok_or(Error::SeekError(SeekErrorKind::Unseekable))?
                .calc_timestamp(time)
                .ok_or(Error::SeekError(SeekErrorKind::OutOfRange))?,
        };

        // Timestamp lower-bound out-of-range.
        if ts < track.start_ts {
            return seek_error(SeekErrorKind::OutOfRange);
        }

        // Timestamp upper-bound out-of-range.
        if let Some(n) = track.num_frames {
            let end = track
                .start_ts
                .checked_add(Duration::from(n))
                .ok_or(Error::SeekError(SeekErrorKind::Unseekable))?;

            if ts > end {
                return seek_error(SeekErrorKind::OutOfRange);
            }
        }

        debug!("seeking track={serial:#x} to frame_ts={ts}");

        // Do the actual seek.
        self.do_seek(serial, ts)
    }

    fn into_inner<'s>(self: Box<Self>) -> MediaSourceStream<'s>
    where
        Self: 's,
    {
        self.reader
    }
}
