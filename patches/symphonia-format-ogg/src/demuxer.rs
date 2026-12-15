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
    pages: Page,
    /// `LogicalStream` for each serial.
    streams: BTreeMap<u32, LogicalStream>,
    /// The position of the first byte of the current physical stream.
    phys_byte_range_start: u64,
    /// The position of the first byte of the next physical stream, if available.
    phys_byte_range_end: Option<u64>,
}

impl<'s> OggReader<'s> {
    pub fn try_new(mss: MediaSourceStream<'s>, opts: FormatOptions) -> Result<Self> {
        Self::open(mss, opts, false)
    }

    pub fn for_playback(mss: MediaSourceStream<'s>) -> Result<Self> {
        Self::open(mss, FormatOptions::default(), true)
    }

    fn open(mut mss: MediaSourceStream<'s>, opts: FormatOptions, playback: bool) -> Result<Self> {
        // A seekback buffer equal to the maximum OGG page size is required for this reader.
        mss.ensure_seekback_buffer(OGG_PAGE_MAX_SIZE);

        let mut pages = Page::default();
        pages.try_next_page(&mut mss)?;

        if !pages.header.is_first_page {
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

        ogg.start_new_physical_stream(playback)?;

        Ok(ogg)
    }

    fn buffered(&mut self) -> Result<Option<&mut VecDeque<Packet>>> {
        let serial = loop {
            let serial = self.pages.header.serial;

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

            let page = &self.pages;

            // If the page is marked as a first page, then try to start a new physical stream.
            if page.header.is_first_page {
                self.start_new_physical_stream(false)?;
                return reset_error();
            }

            if let Some(stream) = self.streams.get_mut(&page.header.serial) {
                stream.read_page(page, false)?;
            }
        };

        Ok(Some(&mut self.streams.get_mut(&serial).expect("buffered stream").packets))
    }

    fn do_seek(&mut self, serial: u32, required_ts: Timestamp) -> Result<SeekedTo> {
        let stream = &self.streams[&serial];
        let target_ts = required_ts.saturating_sub(stream.mapper.parser.max_rap_period());
        debug!("seek: target_ts={target_ts} (rap={})", required_ts.saturating_delta(target_ts));
        if self.reader.is_seekable() {
            let mut lo = self.phys_byte_range_start;
            let Some(mut hi) = self.phys_byte_range_end else {
                return decode_error("ogg: physical byte range end is unknown");
            };
            let track = &stream.mapper.track;
            let mut from = track.num_frames.map_or(0, |_| track.start_ts.get());
            let mut to = from.saturating_add(track.num_frames.unwrap_or(0) as i64);
            let near = 2 * OGG_PAGE_MAX_SIZE as u64;
            let target = target_ts.get();
            // Interpolate the first three probes to avoid extra network requests.
            for step in 0.. {
                let span = hi.saturating_sub(lo);
                let linear = span <= near;
                let scale = span as f64 / to.saturating_sub(from).max(1) as f64;
                let at = if linear {
                    lo
                } else if step < 3 && to > from {
                    let estimate = target.saturating_sub(from) as f64 * scale - (near / 4) as f64;
                    lo + (estimate as u64).min(span - near / 2)
                } else {
                    lo + span / 2
                };
                self.reader.seek(SeekFrom::Start(at))?;
                if self.pages.next_page_for_serial(&mut self.reader, serial, linear).is_err() {
                    if linear {
                        return seek_error(SeekErrorKind::OutOfRange);
                    }
                    debug!("seek: no page in byte range [{at}, {hi}]");
                    hi = at;
                    continue;
                }
                if linear {
                    break;
                }
                let (start, end) = stream.inspect_page(&self.pages);
                debug!("seek: page [{start}, {end}], bytes [{lo}, {at}, {hi}]");
                if target_ts < start {
                    hi = at;
                    to = start.get();
                } else if target_ts > end {
                    lo = at;
                    from = end.get();
                    if step < 3 && target.saturating_sub(from) as f64 * scale < (near / 2) as f64 {
                        break;
                    }
                } else {
                    break;
                }
            }
            for stream in self.streams.values_mut() {
                stream.reset();
            }
            self.streams.get_mut(&serial).expect("validated track").read_page(&self.pages, false)?;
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

    fn start_new_physical_stream(&mut self, mut playback: bool) -> Result<()> {
        assert!(self.pages.header.is_first_page);
        info!("starting new physical stream");
        let mut streams = BTreeMap::new();
        let mut start;
        loop {
            let serial = self.pages.header.serial;
            if let Some(packet) = self.pages.packets().next() {
                let mut mapper = mappings::detect(serial, packet)?;
                if playback
                    && let mappings::Parser::Opus { need_comment } = &mut mapper.parser
                {
                    *need_comment = !mappings::skip_art(&mut self.reader, serial)?;
                }
                streams.insert(serial, LogicalStream::new(mapper));
            }
            playback = false;
            start = self.reader.pos();
            self.pages.try_next_page(&mut self.reader)?;
            if !self.pages.header.is_first_page {
                break;
            }
        }
        self.phys_byte_range_start = start;
        loop {
            if let Some(stream) = streams.get_mut(&self.pages.header.serial) {
                for (rev, extra) in stream.read_page(&self.pages, true)? {
                    self.metadata.push(rev);
                    for data in extra {
                        if let MetadataSideData::Chapters(chapters) = data {
                            self.chapters = Some(chapters);
                        }
                    }
                }
                if !stream.packets.is_empty() {
                    break;
                }
            }
            start = self.reader.pos();
            // The first audio packet can start on an earlier page than the page on which it ends.
            if self.pages.header.absgp != u64::MAX {
                self.phys_byte_range_start = start;
            }
            self.pages.try_next_page(&mut self.reader)?;
        }
        self.phys_byte_range_end = physical::probe(&mut self.reader, &self.pages, &mut streams, start)?;
        self.tracks.clear();
        for (&serial, stream) in &streams {
            if matches!(stream.mapper.parser, mappings::Parser::Vorbis(v) if !v.has_setup_header) {
                warn!("track for serial={serial:#x} may not be ready");
            }
            self.tracks.push(stream.mapper.track.clone());
        }
        self.media_info = MediaInfo::from_tracks(&self.tracks);
        self.streams = streams;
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

        let track = &self
            .streams
            .get(&serial)
            .ok_or(Error::SeekError(SeekErrorKind::InvalidTrack))?
            .mapper
            .track;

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
