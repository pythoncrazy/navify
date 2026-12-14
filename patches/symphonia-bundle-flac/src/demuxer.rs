// Symphonia
// Copyright (c) 2019-2026 The Project Symphonia Developers.
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::io::{ErrorKind, Seek, SeekFrom};

use symphonia_core::support_format;

use symphonia_common::xiph::audio::flac::{MetadataBlockHeader, MetadataBlockType, StreamInfo};
use symphonia_core::codecs::CodecParameters;
use symphonia_core::codecs::audio::{
    AudioCodecParameters, VerificationCheck, well_known::CODEC_ID_FLAC,
};
use symphonia_core::errors::{
    Error, Result, SeekErrorKind, decode_error, seek_error, unsupported_error,
};
use symphonia_core::formats::prelude::*;
use symphonia_core::formats::probe::{ProbeFormatData, ProbeableFormat, Score, Scoreable};
use symphonia_core::formats::util::SeekSearchResult::{Lower, Range, Stream, Upper};
use symphonia_core::formats::util::{SeekIndex, SeekPoint};
use symphonia_core::formats::well_known::FORMAT_ID_FLAC;
use symphonia_core::io::*;
use symphonia_core::meta::{Metadata, MetadataBuilder, MetadataLog};
use symphonia_metadata::embedded::flac::*;

use log::{debug, info};

use super::parser::PacketParser;

/// The FLAC start of stream marker: "fLaC" in ASCII.
const FLAC_STREAM_MARKER: [u8; 4] = *b"fLaC";

const NEAR: f64 = 262_144.0;

const FLAC_FORMAT_INFO: FormatInfo = FormatInfo {
    format: FORMAT_ID_FLAC,
    short_name: "flac",
    long_name: "Free Lossless Audio Codec Native",
};

/// Free Lossless Audio Codec (FLAC) native frame reader.
pub struct FlacReader<'s> {
    reader: MediaSourceStream<'s>,
    media_info: MediaInfo,
    tracks: [Track; 1],
    attachments: Vec<Attachment>,
    chapters: Option<ChapterGroup>,
    metadata: MetadataLog,
    index: Option<SeekIndex>,
    first_frame_offset: u64,
    parser: PacketParser,
}

impl<'s> FlacReader<'s> {
    pub fn try_new(mut mss: MediaSourceStream<'s>, opts: FormatOptions) -> Result<Self> {
        // Read the first 4 bytes of the stream. Ideally this will be the FLAC stream marker.
        let marker = mss.read_quad_bytes()?;

        if marker != FLAC_STREAM_MARKER {
            return unsupported_error("flac: missing flac stream marker");
        }

        // Strictly speaking, the first metadata block must be a StreamInfo block. There is
        // no technical need for this from the reader's point of view. Additionally, if the
        // reader is fed a stream mid-way there is no StreamInfo block. Therefore, just read
        // all metadata blocks and handle the StreamInfo block as it comes.
        let mut metadata_builder = MetadataBuilder::new(FLAC_METADATA_INFO);

        let mut reader = mss;
        let mut track = Track::new(0);
        let mut info = None;
        let mut attachments = Vec::new();
        let mut chapters = None;
        let mut index = None;

        loop {
            let header = MetadataBlockHeader::read(&mut reader)?;

            // Create a scoped bytestream to error if the metadata block read functions exceed the
            // stated length of the block.
            let mut block_stream = ScopedStream::new(&mut reader, u64::from(header.block_len));

            match header.block_type {
                // The StreamInfo block is parsed into a track.
                MetadataBlockType::StreamInfo => {
                    // Only a single stream information block is allowed.
                    if info.is_some() {
                        return decode_error("flac: found more than one stream info block");
                    }
                    info = Some(read_stream_info(&mut block_stream, header.block_len, &mut track)?);
                }
                MetadataBlockType::Application => {
                    let vendor_data =
                        read_flac_application_block(&mut block_stream, header.block_len)?;
                    attachments.push(Attachment::VendorData(vendor_data));
                }
                // SeekTable blocks are parsed into a SeekIndex.
                MetadataBlockType::SeekTable => {
                    // Only a single seek table block is allowed.
                    if index.is_none() {
                        index =
                            Some(read_flac_seektable_block(&mut block_stream, header.block_len)?);
                    }
                    else {
                        return decode_error("flac: found more than one seek table block");
                    }
                }
                // VorbisComment blocks are parsed into Tags.
                MetadataBlockType::VorbisComment => {
                    read_flac_comment_block(&mut block_stream, &mut metadata_builder)?;
                }
                // Cuesheet blocks are parsed into Cues.
                MetadataBlockType::Cuesheet => {
                    // A cuesheet block must appear before the stream information block so that the
                    // timebase is known to calculate the cue times. This should always be the case
                    // since the stream information block must always be the first metadata block.
                    if let Some(tb) = track.time_base {
                        chapters = Some(read_flac_cuesheet_block(&mut block_stream, tb)?);
                    }
                    else {
                        return decode_error("flac: cuesheet block before stream info");
                    }
                }
                // Picture blocks are read as Visuals.
                MetadataBlockType::Picture => {
                    metadata_builder.add_visual(read_flac_picture_block(&mut block_stream)?);
                }
                // Padding blocks are skipped.
                MetadataBlockType::Padding => (),
                // Unknown block encountered. Skip these blocks as they may be part of a future
                // version of FLAC, but print a message.
                MetadataBlockType::Unknown(id) => {
                    info!("ignoring {} bytes of block width id={}.", header.block_len, id);
                }
            }

            // If the stated block length is longer than the number of bytes from the block read,
            // ignore the remaining unread data. Padding and unknown blocks are never read.
            let block_unread_len = block_stream.bytes_available();

            if block_unread_len > 0 {
                if !matches!(header.block_type, MetadataBlockType::Padding | MetadataBlockType::Unknown(_)) {
                    info!("under read block by {block_unread_len} bytes.");
                }
                block_stream.ignore_bytes(block_unread_len)?;
            }

            // Exit when the last header is read.
            if header.is_last {
                break;
            }
        }

        // A single stream information block is mandatory.
        let Some(info) = info else {
            return decode_error("flac: missing stream info block");
        };

        // Commit any read metadata to the metadata log.
        let mut metadata = opts.external_data.metadata.unwrap_or_default();
        metadata.push(metadata_builder.build());

        let mut parser = PacketParser::new(info);

        // Synchronize the packet parser to the first audio frame.
        let _ = parser.resync(&mut reader)?;

        // The first frame offset is the byte offset from the beginning of the stream after all the
        // metadata blocks have been read.
        let first_frame_offset = reader.pos();

        Ok(FlacReader {
            reader,
            media_info: MediaInfo::from_track(&track),
            tracks: [track],
            attachments,
            chapters,
            metadata,
            index,
            first_frame_offset,
            parser,
        })
    }
}

impl Scoreable for FlacReader<'_> {
    fn score(_src: ScopedStream<&mut MediaSourceStream<'_>>) -> Result<Score> {
        Ok(Score::Supported(255))
    }
}

impl ProbeableFormat<'_> for FlacReader<'_> {
    fn try_probe_new(
        mss: MediaSourceStream<'_>,
        opts: FormatOptions,
    ) -> Result<Box<dyn FormatReader + '_>> {
        Ok(Box::new(FlacReader::try_new(mss, opts)?))
    }

    fn probe_data() -> &'static [ProbeFormatData] {
        &[support_format!(FLAC_FORMAT_INFO, &["flac"], &["audio/flac"], &[b"fLaC"])]
    }
}

impl FormatReader for FlacReader<'_> {
    fn format_info(&self) -> &FormatInfo {
        &FLAC_FORMAT_INFO
    }

    fn media_info(&self) -> &MediaInfo {
        &self.media_info
    }

    fn attachments(&self) -> &[Attachment] {
        &self.attachments
    }

    fn next_packet(&mut self) -> Result<Option<Packet>> {
        self.parser.parse(&mut self.reader)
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
        let track = &self.tracks[0];
        let ts = match to {
            SeekTo::Timestamp { ts, .. } => ts,
            SeekTo::Time { time, .. } => track
                .time_base
                .ok_or(Error::SeekError(SeekErrorKind::Unseekable))?
                .calc_timestamp(time)
                .ok_or(Error::SeekError(SeekErrorKind::OutOfRange))?,
        };

        debug!("seeking to frame_ts={ts}");

        let target = ts.get();
        if ts.is_negative() || track.num_frames.is_some_and(|n| target as u64 > n) {
            return seek_error(SeekErrorKind::OutOfRange);
        }

        let found = |actual_ts| {
            debug!("seeked to ts={actual_ts} for {ts}");
            Ok(SeekedTo { track_id: 0, actual_ts, required_ts: ts })
        };

        let reader = &mut self.reader;
        let seekable = reader.is_seekable();

        // If the reader supports seeking, coarsely seek to the nearest packet with a timestamp
        // lower than the desired timestamp using a binary search.
        if seekable {
            let end = match reader.byte_len() {
                Some(n) => n,
                None => reader.seek(SeekFrom::End(0))?,
            };
            let first = self.first_frame_offset;

            // Validate seek table offsets before arithmetic. They must form a stream position
            // with the first frame offset, within the end of the stream.
            let point = |p: SeekPoint| {
                first
                    .checked_add(p.byte_offset)
                    .filter(|&pos| pos <= end)
                    .map(|pos| (pos, p.frame_ts.get()))
                    .ok_or(Error::DecodeError("flac: invalid seek offset"))
            };

            let start = (first, 0);
            let last = (end, track.num_frames.unwrap_or(0) as i64);
            let ((mut lo, mut from), (mut hi, mut until)) = match self.index.as_ref().map(|idx| idx.search(ts)) {
                Some(Upper(b)) => (start, point(b)?),
                Some(Lower(a)) => (point(a)?, last),
                Some(Range(a, b)) => (point(a)?, point(b)?),
                Some(Stream) | None => (start, last),
            };

            if lo > hi {
                return decode_error("flac: invalid seek range");
            }

            // Bias the first network probes before the target to limit requests.
            let mut steps = 0;
            while hi - lo > 2 * 8096 {
                let span = hi - lo;
                let rate = span as f64 / until.saturating_sub(from).max(1) as f64;
                let delta = if steps < 3 && until > from {
                    let estimate = target.saturating_sub(from) as f64 * rate;
                    ((estimate - NEAR / 4.0).max(0.0) as u64).min(span - 8096)
                }
                else {
                    span / 2
                };
                let mut probe = lo + delta;
                if steps == 0 {
                    let max_frame = u64::from(self.parser.info.frame_byte_len_max);
                    probe = probe.min(end.saturating_sub(max_frame).max(lo));
                }
                steps += 1;
                reader.seek(SeekFrom::Start(probe))?;

                match self.parser.resync(reader) {
                    Err(Error::IoError(e))
                        if e.kind() == ErrorKind::UnexpectedEof && probe > lo =>
                    {
                        hi = probe;
                        until = 0;
                    }
                    Err(e) => return Err(e),
                    Ok(frame) if ts < frame.ts => (hi, until) = (probe, frame.ts.get()),
                    Ok(frame) if ts < frame.next_ts() => return found(frame.ts),
                    Ok(frame) => {
                        (lo, from) = (probe, frame.next_ts().get());
                        if steps <= 3 && target.saturating_sub(from) as f64 * rate < NEAR / 2.0 {
                            break;
                        }
                    }
                }
            }

            // The binary search did not find an exact frame, but the range has been narrowed. Seek
            // to the start of the range, and continue with a linear search.
            reader.seek(SeekFrom::Start(lo))?;
        }

        // With a known duration, early EOF indicates a truncated stream.
        loop {
            let frame = match self.parser.resync(reader) {
                Err(Error::IoError(e))
                    if e.kind() == ErrorKind::UnexpectedEof && track.num_frames.is_none() =>
                {
                    return seek_error(SeekErrorKind::OutOfRange);
                }
                result => result?,
            };

            // The desired timestamp precedes the current packet's timestamp.
            if !seekable && ts < frame.ts {
                // Attempted to seek backwards on an unseekable stream.
                return seek_error(SeekErrorKind::ForwardOnly);
            }
            // The desired timestamp is contained within the current packet, or the scan
            // overshot a regular seek on a corrupted stream.
            if ts < frame.next_ts() {
                return found(frame.ts);
            }

            // Advance the reader such that the next iteration will sync to a different frame.
            reader.read_byte()?;
        }
    }

    fn into_inner<'s>(self: Box<Self>) -> MediaSourceStream<'s>
    where
        Self: 's,
    {
        self.reader
    }
}

/// Reads a StreamInfo block and populates the track with the stream information.
pub fn read_stream_info(reader: &mut impl ReadBytes, len: u32, track: &mut Track) -> Result<StreamInfo> {
    // Ensure the block length is correct for a stream information block before allocating a
    // buffer for it.
    if !StreamInfo::is_valid_size(u64::from(len)) {
        return decode_error("flac: invalid stream info block size");
    }

    // Read the stream information block as a boxed slice so that it may be attached as extra
    // data on the codec parameters.
    let extra_data = reader.read_boxed_slice_exact(len as usize)?;

    // Parse the stream info block.
    let info = StreamInfo::read(&mut BufReader::new(&extra_data))?;

    // Populate the codec parameters with the basic audio parameters of the track.
    let mut codec_params = AudioCodecParameters::new();

    codec_params
        .for_codec(CODEC_ID_FLAC)
        .with_extra_data(extra_data)
        .with_sample_rate(info.sample_rate)
        .with_bits_per_sample(info.bits_per_sample)
        .with_channels(info.channels.clone());

    if let Some(md5) = info.md5 {
        codec_params.with_verification_code(VerificationCheck::Md5(md5));
    }

    track.with_codec_params(CodecParameters::Audio(codec_params));

    // Total samples per channel (also the total number of frames) is optional.
    if let Some(num_frames) = info.n_samples {
        track.with_num_frames(num_frames);
        // Duration equals the number of frames because the timebase is always 1 / sample rate.
        track.with_duration(Duration::from(num_frames));
    }

    Ok(info)
}
