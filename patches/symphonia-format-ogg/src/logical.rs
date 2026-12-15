// Symphonia
// Copyright (c) 2019-2026 The Project Symphonia Developers.
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::borrow::Cow;
use std::collections::VecDeque;

use symphonia_core::errors::{Result, decode_error};
use symphonia_core::packet::{Packet, PacketBuilder};
use symphonia_core::units::{Duration, Timestamp};

use super::common::SideData;
use super::mappings::{MapResult, Mapper, Parser};
use super::page::{Page, PageHeader};

use log::warn;

#[derive(Default)]
pub struct InspectState {
    previous: Option<Timestamp>,
    parser: Option<Parser>,
}

pub struct LogicalStream {
    pub(super) mapper: Mapper,
    pub(super) packets: VecDeque<Packet>,
    part_buf: Vec<u8>,
    prev_page_info: Option<(PageHeader, Option<Timestamp>)>,
    start_bound: Option<(PageHeader, Duration)>,
    last_seq: Option<u32>,
    /// The granule position of the first sample. Timestamps are relative to it.
    base: i64,
}

impl LogicalStream {
    const MAX_PACKET_LEN: usize = 16 * 1024 * 1024;

    pub fn new(mapper: Mapper) -> Self {
        LogicalStream {
            mapper,
            packets: Default::default(),
            part_buf: Default::default(),
            prev_page_info: None,
            start_bound: None,
            last_seq: None,
            base: 0,
        }
    }

    fn end_ts(&self, page: &Page) -> Timestamp {
        Timestamp::new((page.header.absgp as i64).saturating_sub(self.base))
    }

    /// Reset the logical stream after a page discontinuity.
    pub fn reset(&mut self) {
        self.part_buf.clear();
        self.prev_page_info = None;
        self.packets.clear();
        self.mapper.parser.reset();
    }

    /// If known, returns whether the logical stream read the last page.
    pub fn has_read_last_page(&self) -> Option<bool> {
        self.prev_page_info.map(|(h, _)| h.is_last_page)
    }

    /// Read a page. Specifying whether this is the initial bitstream page.
    pub fn read_page(&mut self, page: &Page, is_init_page: bool) -> Result<Vec<SideData>> {
        // Side data vector. This will not allocate unless data is pushed to it (normal case).
        let mut side_data = Vec::new();

        let prev = self.prev_page_info;
        let gap = prev.is_some_and(|(h, _)| page.header.sequence != h.sequence.wrapping_add(1));
        if gap {
            self.mapper.parser.reset();
        }
        if gap || !page.header.is_continuation {
            self.part_buf.clear();
        }
        let previous = prev.filter(|_| !gap).and_then(|(_, ts)| ts);
        self.prev_page_info = Some((page.header, previous));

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

        for buf in iter {
            // Get a packet with data from the partial packet buffer, the page, or both.
            let data = if self.part_buf.is_empty() {
                Cow::Borrowed(buf)
            }
            else {
                self.extend_packet(buf)?;
                Cow::Owned(std::mem::take(&mut self.part_buf))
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
                        .data(data.into_owned().into_boxed_slice())
                        .trim_start(discard)
                        .build();

                    self.packets.push_back(packet);
                }
                Ok(MapResult::SideData(data)) => side_data.push(data),
                Err(e) => {
                    warn!("mapping packet failed ({e}), skipping")
                }
                _ => (),
            }
        }

        // If the page contains partial packet data, then save the partial packet data for later
        // as the packet will be completed on a later page.
        self.extend_packet(page.partial())?;

        // If no bitstream packets ended in this page, there is nothing further to do.
        if num_prev_packets == self.packets.len() {
            return Ok(side_data);
        }

        // The page's timestamp is one past the last valid frame in the last completed packet
        // in this page.
        if is_init_page {
            let start = self.end_ts(page).saturating_sub(total_pkt_dur).saturating_add(total_pkt_discard);
            // A low granule position on the last page trims the end of the stream.
            self.base = if page.header.is_last_page { start.get().max(0) } else { start.get() };
        }
        let end = self.end_ts(page);

        self.prev_page_info = Some((page.header, Some(end)));
        let raw = end.saturating_sub(total_pkt_dur);
        let mut pts = match previous {
            Some(ts) => ts,
            None if page.header.is_last_page && (is_init_page || self.is_single_page_stream()) => {
                let valid = end.duration_from(Timestamp::ZERO)
                    .and_then(|n| total_pkt_discard.checked_add(n))
                    .ok_or(symphonia_core::errors::Error::DecodeError("ogg: invalid page duration"))?;
                if total_pkt_dur >= valid { Timestamp::new(-(total_pkt_discard.get() as i64)) } else { raw }
            }
            None => raw,
        };

        for p in self.packets.iter_mut().skip(num_prev_packets) {
            p.pts = pts;
            pts = pts.saturating_add(p.dur);
            p.dur = p.dur.saturating_sub(p.trim_start);
            if pts > end {
                p.trim_end = end.abs_delta(pts).min(p.dur);
                p.dur = p.dur.saturating_sub(p.trim_end);
            }
        }

        if is_init_page {
            let Packet { pts, trim_start, .. } = self.packets[0];
            self.mapper.track.with_start_ts(pts);
            if trim_start > Duration::ZERO {
                self.mapper.track.with_delay(trim_start.get() as u32);
            }
            self.start_bound = Some((page.header, trim_start));
        }

        Ok(side_data)
    }

    /// Examines one or more of the last pages of the codec bitstream to obtain the end time and
    /// end delay parameters. To obtain the end delay, at a minimum, the last two pages are
    /// required. The state returned by each iteration of this function should be passed into the
    /// subsequent iteration.
    pub fn inspect_end_page(&mut self, state: &mut InspectState, page: &Page) {
        if self.last_seq.is_some() {
            return;
        }
        if state.parser.is_none() {
            state.parser = self.mapper.parser();
        }
        let Some(parser) = state.parser.as_mut() else { return };
        let Some((duration, _)) = Self::timing(page, parser) else { return };
        let end = self.end_ts(page);
        if !page.header.is_last_page {
            state.previous = Some(end);
            return;
        }
        let padding = match state.previous {
            Some(prev) => prev.checked_add(duration).map(|ts| ts.abs_delta(end)),
            None => self.start_bound.filter(|(h, _)| h.sequence == page.header.sequence).and_then(|(_, discard)| {
                duration.checked_sub(discard)?.checked_sub(end.duration_from(Timestamp::ZERO)?)
            }),
        };
        let Ok(frames) = u64::try_from(end.get()) else { return };
        let Ok(padding) = u32::try_from(padding.unwrap_or(Duration::ZERO).get()) else { return };
        let track = &mut self.mapper.track;
        track.with_num_frames(frames);
        track.with_duration(Duration::from(frames));
        if padding > 0 {
            track.with_padding(padding);
        }
        self.last_seq = Some(page.header.sequence);
    }

    /// Examine a page in isolation and return the start and end timestamps as a tuple.
    pub fn inspect_page(&self, page: &Page) -> (Timestamp, Timestamp) {
        // Get the cumulative duration of all packets within this page.
        let (total_pkt_dur, total_pkt_discard) = self
            .mapper
            .parser()
            .and_then(|mut p| Self::timing(page, &mut p))
            .unwrap_or((Duration::ZERO, Duration::ZERO));

        let page_end_ts = self.end_ts(page);

        // Map the absolute granule position to a timestamp.
        let page_start_ts_raw = page_end_ts.saturating_sub(total_pkt_dur);

        let page_start_ts = match self.start_bound {
            Some((h, _)) if h.sequence == page.header.sequence && !h.is_continuation => self.mapper.track.start_ts,
            None if page_start_ts_raw.is_negative() => Timestamp::new(-(total_pkt_discard.get() as i64)),
            _ => page_start_ts_raw,
        };

        (page_start_ts, page_end_ts)
    }

    /// Returns true if the stream is only a single page.
    fn is_single_page_stream(&self) -> bool {
        self.start_bound.is_some_and(|(h, _)| h.is_last_page || self.last_seq.is_none_or(|seq| h.sequence == seq))
    }

    fn timing(page: &Page, parser: &mut Parser) -> Option<(Duration, Duration)> {
        // The first packet of a continuation page has no header.
        let mut packets = page.packets().skip(usize::from(page.header.is_continuation));
        packets.try_fold((Duration::ZERO, Duration::ZERO), |(sum, trim), buf| {
            let (d, t) = parser.duration(buf);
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
