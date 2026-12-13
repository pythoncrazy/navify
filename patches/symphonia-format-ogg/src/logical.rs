// Symphonia
// Copyright (c) 2019-2026 The Project Symphonia Developers.
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::collections::VecDeque;

use symphonia_core::errors::{Result, decode_error};
use symphonia_core::formats::Track;
use symphonia_core::packet::{Packet, PacketBuilder};
use symphonia_core::units::{Duration, Timestamp};

use super::common::SideData;
use super::mappings::Mapper;
use super::mappings::{MapResult, PacketParser};
use super::page::Page;

use log::{debug, warn};

#[derive(Copy, Clone, Debug)]
struct Bound {
    /// The page sequence number.
    seq: u32,
    /// Indicates if this is the last page.
    is_last_page: bool,
    /// The start or end timestamp (depends on the type of bound).
    ts: Timestamp,
    /// The samples to discard from the start or end (depends on type of bound).
    discard: Duration,
}

#[derive(Copy, Clone, Debug)]
struct PageInfo {
    /// The page sequence number.
    seq: u32,
    /// Indicates if this is the last page.
    is_last_page: bool,
    /// The page's end timestamp derived from the absolute granule position.
    end_ts: Option<Timestamp>,
}

#[derive(Default)]
pub struct InspectState {
    bound: Option<Bound>,
    parser: Option<Box<dyn PacketParser>>,
}

pub struct LogicalStream {
    mapper: Box<dyn Mapper>,
    pub(super) packets: VecDeque<Packet>,
    part_buf: Vec<u8>,
    prev_page_info: Option<PageInfo>,
    start_bound: Option<Bound>,
    end_bound: Option<Bound>,
}

impl LogicalStream {
    const MAX_PACKET_LEN: usize = 16 * 1024 * 1024;

    pub fn new(mapper: Box<dyn Mapper>) -> Self {
        LogicalStream {
            mapper,
            packets: Default::default(),
            part_buf: Default::default(),
            prev_page_info: None,
            start_bound: None,
            end_bound: None,
        }
    }

    /// Reset the logical stream after a page discontinuity.
    pub fn reset(&mut self) {
        self.part_buf.clear();
        self.prev_page_info = None;
        self.packets.clear();
        self.mapper.reset();
    }

    /// Returns true if the stream is ready.
    pub fn is_ready(&self) -> bool {
        self.mapper.is_ready()
    }

    /// Get the maximum duration between two random access points.
    pub fn max_rap_period(&self) -> Duration {
        self.mapper.max_rap_period()
    }

    /// Get the `Track` for the logical stream.
    pub fn track(&self) -> &Track {
        self.mapper.track()
    }

    /// If known, returns whether the logical stream read the last page.
    pub fn has_read_last_page(&self) -> Option<bool> {
        self.prev_page_info.map(|info| info.is_last_page)
    }

    /// Read a page. Specifying whether this is the initial bitstream page.
    pub fn read_page(&mut self, page: &Page<'_>, is_init_page: bool) -> Result<Vec<SideData>> {
        // Side data vector. This will not allocate unless data is pushed to it (normal case).
        let mut side_data = Vec::new();

        // If the last sequence number is available, detect discontinuities in the stream. In
        // these cases, clear any partial packet data.
        let prev = self.prev_page_info;
        let gap = prev.is_some_and(|p| page.header.sequence != p.seq.wrapping_add(1));

        if gap || !page.header.is_continuation {
            self.part_buf.clear();
        }

        // Propagate the last known valid bitstream timestamp. This will be updated later if a
        // bitstream packet ends in this page.
        let previous = prev.filter(|_| !gap).and_then(|p| p.end_ts);

        // Update with new page information.
        self.prev_page_info = Some(PageInfo {
            seq: page.header.sequence,
            is_last_page: page.header.is_last_page,
            end_ts: previous,
        });

        let mut iter = page.packets();

        // If there is no partial packet data buffered, a continuation page is not expected. Drop
        // the first packet since it would require partial packet data to be complete. If the page
        // contains no packets, ignore this page entirely.
        if page.header.is_continuation && self.part_buf.is_empty() && iter.next().is_none() {
            warn!("unexpected continuation page, ignoring page");
            return Ok(side_data);
        }

        let mut total_pkt_dur = Duration::ZERO;
        let mut total_pkt_discard = Duration::ZERO;

        let num_prev_packets = self.packets.len();

        for buf in &mut iter {
            // Get a packet with data from the partial packet buffer, the page, or both.
            let data = if self.part_buf.is_empty() {
                Box::from(buf)
            }
            else {
                self.extend_packet(buf)?;
                std::mem::take(&mut self.part_buf).into_boxed_slice()
            };

            // Perform packet mapping. If the packet contains stream data, queue it onto the packet
            // queue. If it contains side data, then add it to the side data list. Ignore other
            // types of packet data.
            match self.mapper.map_packet(&data) {
                Ok(MapResult::StreamData { dur, discard }) => {
                    total_pkt_dur = total_pkt_dur.saturating_add(dur);
                    total_pkt_discard = total_pkt_discard.saturating_add(discard);

                    let packet = PacketBuilder::new()
                        .track_id(page.header.serial)
                        .pts(Timestamp::ZERO)
                        .dur(dur)
                        .data(data)
                        .trim_start(discard)
                        .build();

                    self.packets.push_back(packet);
                }
                Ok(MapResult::SideData { data }) => side_data.push(data),
                Err(e) => {
                    warn!("mapping packet failed ({e}), skipping")
                }
                _ => (),
            }
        }

        // If the page contains partial packet data, then save the partial packet data for later
        // as the packet will be completed on a later page.
        self.extend_packet(iter.partial_packet())?;

        // If no bitstream packets ended in this page, there is nothing further to do.
        if num_prev_packets == self.packets.len() {
            return Ok(side_data);
        }

        // The page's timestamp is one past the last valid frame in the last completed packet
        // in this page.
        let end = self.mapper.absgp_to_ts(page.header.absgp);

        // Update previous page information with the timestamp.
        self.prev_page_info.as_mut().expect("current page").end_ts = Some(end);

        // Compute the page's start timestamp.
        let mut pts = if let Some(ts) = previous {
            // The previous page is known and it has a valid end timestamp. Use it as this
            // page's start timestamp.
            ts
        }
        else {
            // The lower-bound for the page's start timestamp.
            let raw = end.saturating_sub(total_pkt_dur);

            if page.header.is_last_page && (is_init_page || self.is_single_page_stream()) {
                // In a single-page stream that begins at t = 0, the page end timestamp is the
                // exact length of valid (no delay or padding) frames. Therefore, the page start
                // timestamp is known to be equal to -delay frames. All additional frames are
                // padding.
                let valid = end
                    .duration_from(Timestamp::ZERO)
                    .and_then(|duration| total_pkt_discard.checked_add(duration))
                    .ok_or(symphonia_core::errors::Error::DecodeError("ogg: invalid page duration"))?;

                if total_pkt_dur >= valid { Timestamp::new(-(total_pkt_discard.get() as i64)) } else { raw }
            }
            else {
                raw
            }
        };

        for p in self.packets.iter_mut().skip(num_prev_packets) {
            p.pts = pts;

            // The packet's duration is populated with the packet's decoded duration (includes
            // delay and padding). Calculate the next packet's PTS. This is also the end PTS of
            // the current packet.
            pts = pts.saturating_add(p.dur);

            // Remove the start trim from the packet's duration. The start trim was populated
            // earlier.
            p.dur = p.dur.saturating_sub(p.trim_start);

            // If the end of the current packet exceeds the page end, trim the end. Don't trim
            // more frames than available.
            if pts > end {
                p.trim_end = end.abs_delta(pts).min(p.dur);
            }

            // Remove the end trim from the packet's duration.
            p.dur = p.dur.saturating_sub(p.trim_end);
        }

        Ok(side_data)
    }

    /// Examine the first page of the non-setup codec bitstream to obtain the start time and start
    /// delay parameters.
    pub fn inspect_start_page(&mut self, page: &Page<'_>) {
        if self.start_bound.is_some() {
            debug!("start page already found");
            return;
        }

        // Sum the total duration of all packets, and the amount to discard. On overflow, it
        // will not be possible to determine the start bound.
        let Some(mut parser) = self.mapper.make_parser() else { return };
        let Some((total_pkt_dur, total_pkt_discard)) = Self::timing(page, &mut *parser) else { return };

        // Map the absolute granule position to a timestamp.
        let page_end_ts = self.mapper.absgp_to_ts(page.header.absgp);

        // For single page streams, the first page is also the last page. If the page is
        // explicitly marked as the last page, then we assume the stream starts and ends on the
        // same page. Therefore, we can only assume it starts at pts=0, and any discarded frames
        // are padding frames, not delay frames.
        let page_start_ts = if !page.header.is_last_page {
            match page_end_ts.checked_sub(total_pkt_dur) {
                Some(ts) => ts,
                _ => return,
            }
        }
        else {
            Timestamp::new(-(total_pkt_discard.get() as i64))
        };

        let bound = Bound {
            seq: page.header.sequence,
            is_last_page: page.header.is_last_page,
            ts: page_start_ts,
            discard: total_pkt_discard,
        };

        // Update codec parameters.
        let track = self.mapper.track_mut();

        track.with_start_ts(bound.ts);

        if bound.discard > Duration::ZERO {
            track.with_delay(bound.discard.get() as u32);
        }

        // Update start bound.
        self.start_bound = Some(bound);
    }

    /// Examines one or more of the last pages of the codec bitstream to obtain the end time and
    /// end delay parameters. To obtain the end delay, at a minimum, the last two pages are
    /// required. The state returned by each iteration of this function should be passed into the
    /// subsequent iteration.
    pub fn inspect_end_page(&mut self, state: &mut InspectState, page: &Page<'_>) {
        // Do nothing if the end bound was found.
        if self.end_bound.is_some() {
            debug!("end page already found");
            return;
        }

        // Get and/or create the packet parser.
        if state.parser.is_none() {
            state.parser = self.mapper.make_parser();
        }
        let Some(parser) = state.parser.as_deref_mut() else { return };

        // Calculate the page duration. Note that even though only the last page uses this duration,
        // it is important to feed the packet parser so that the first packet of the final page
        // doesn't have a duration of 0 due to lapping on some codecs. On overflow it will be
        // impossible to determine the end bound.
        let Some((total_pkt_dur, _)) = Self::timing(page, parser) else { return };

        // Map the absolute granule position to a timestamp.
        let page_end_ts = self.mapper.absgp_to_ts(page.header.absgp);

        // The end delay can only be determined if this is the last page, and the timstamp of the
        // second last page is known, or this is the only page of the stream.
        let end_delay = if !page.header.is_last_page {
            None
        }
        else if let Some(prev) = state.bound {
            // The actual ending timestamp of the decoded data is the timestamp of the previous
            // page plus the decoded duration of this page. Subtract the stated page end
            // timestamp to determine the padding. On overflow, it'll be impossible to determine
            // the end delay, so force it to be 0.
            prev.ts.checked_add(total_pkt_dur).map(|end| end.abs_delta(page_end_ts))
        }
        else {
            // The start and end page is the same page. The end delay is the amount of excess
            // page duration after subtracting the page's end timestamp. The page end timestamp
            // does not include delay or padding. Therefore, it is also the duration of valid
            // content assuming it is non-negative.
            self.start_bound
                .filter(|b| b.seq == page.header.sequence)
                .and_then(|b| {
                    total_pkt_dur
                        .checked_sub(b.discard)?
                        .checked_sub(page_end_ts.duration_from(Timestamp::ZERO)?)
                })
        };

        let bound = Bound {
            seq: page.header.sequence,
            is_last_page: page.header.is_last_page,
            ts: page_end_ts,
            discard: end_delay.unwrap_or(Duration::ZERO),
        };

        // If this is the last page, update the codec parameters.
        if page.header.is_last_page {
            // TODO: Bounds are in timestamp units, not number of frames. Fix this up because it
            // only works for audio codecs.
            let Ok(num_frames) = u64::try_from(bound.ts.get()) else { return };
            let Ok(num_padding_frames) = u32::try_from(bound.discard.get()) else { return };

            let track = self.mapper.track_mut();

            track.with_num_frames(num_frames);
            track.with_duration(Duration::from(num_frames));

            if num_padding_frames > 0 {
                track.with_padding(num_padding_frames);
            }

            self.end_bound = Some(bound);
        }

        // Update the state's bound.
        state.bound = Some(bound);
    }

    /// Examine a page in isolation and return the start and end timestamps as a tuple.
    pub fn inspect_page(&mut self, page: &Page<'_>) -> (Timestamp, Timestamp) {
        // Get the cumulative duration of all packets within this page.
        let (total_pkt_dur, total_pkt_discard) = self
            .mapper
            .make_parser()
            .and_then(|mut p| Self::timing(page, &mut *p))
            .unwrap_or((Duration::ZERO, Duration::ZERO));

        let page_end_ts = self.mapper.absgp_to_ts(page.header.absgp);

        // Map the absolute granule position to a timestamp.
        let page_start_ts_raw = page_end_ts.saturating_sub(total_pkt_dur);

        let page_start_ts = match self.start_bound {
            // Start bound is known, and this is the first bitstream page.
            Some(b) if b.seq == page.header.sequence => b.ts,
            // Start bound is known, but this is not the first bitstream page.
            Some(_) => page_start_ts_raw,
            // Start bound is not known. Assume this is the first bitstream page.
            None if page_start_ts_raw.is_negative() => {
                Timestamp::new(-(total_pkt_discard.get() as i64))
            }
            // Start bound is not known, but the page start timestamp is positive. The
            // stream likely started with a positive timestamp.
            None => page_start_ts_raw,
        };

        (page_start_ts, page_end_ts)
    }

    /// Returns true if the stream is only a single page.
    fn is_single_page_stream(&self) -> bool {
        self.start_bound.is_some_and(|start| {
            start.is_last_page || self.end_bound.is_none_or(|end| start.seq == end.seq)
        })
    }

    fn timing(
        page: &Page<'_>,
        parser: &mut dyn PacketParser,
    ) -> Option<(Duration, Duration)> {
        page.packets().try_fold((Duration::ZERO, Duration::ZERO), |(sum, trim), buf| {
            let (d, t) = parser.parse_next_packet_dur(buf);
            Some((sum.checked_add(d)?, trim.checked_add(t)?))
        })
    }

    fn extend_packet(&mut self, buf: &[u8]) -> Result<()> {
        // Do not exceed a certain limit to prevent unbounded memory growth.
        if self.part_buf.len() + buf.len() > Self::MAX_PACKET_LEN {
            return decode_error("ogg: packet buffer would exceed max size");
        }

        self.part_buf.extend_from_slice(buf);

        Ok(())
    }
}
