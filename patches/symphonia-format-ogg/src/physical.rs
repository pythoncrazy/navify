// Symphonia
// Copyright (c) 2019-2026 The Project Symphonia Developers.
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Seek, SeekFrom};

use symphonia_core::errors::Result;
use symphonia_core::io::{MediaSourceStream, ReadBytes, ScopedStream, SeekBuffered};

use super::logical::{InspectState, LogicalStream};
use super::page::*;

use log::debug;

pub fn probe_stream_start(
    reader: &mut MediaSourceStream<'_>,
    first: &Page,
    streams: &mut BTreeMap<u32, LogicalStream>,
    byte_range_start: u64,
) {
    let original = reader.pos();
    let Some(left) = original.checked_sub(byte_range_start)
        .and_then(|n| (OGG_PAGE_MAX_SIZE as u64).checked_sub(n)) else { return };
    let serial = first.header.serial;
    let Some(stream) = streams.get_mut(&serial) else { return };
    stream.inspect_start_page(first);
    if streams.len() == 1 {
        return;
    }
    let mut seen = BTreeSet::from([serial]);
    let mut probe = ScopedStream::new(reader, left);
    let mut page = Page::default();
    while seen.len() < streams.len() && page.try_next_page(&mut probe).is_ok() {
        let Some(stream) = streams.get_mut(&page.header.serial) else { break };
        if seen.insert(page.header.serial) {
            stream.inspect_start_page(&page);
        }
    }
    probe.into_inner().seek_buffered(original);
}

pub fn probe_stream_end(
    reader: &mut MediaSourceStream<'_>,
    pages: &mut Page,
    streams: &mut BTreeMap<u32, LogicalStream>,
    byte_range_start: u64,
    byte_range_end: u64,
) -> Result<Option<u64>> {
    // Number of bytes to linearly scan. We assume the OGG maximum page size for each logical
    // stream.
    let linear_scan_len = (streams.len() * OGG_PAGE_MAX_SIZE) as u64;

    // Optimization: Try a linear scan of the last few pages first. This will cover all
    // non-chained physical streams, which is the majority of cases.
    let at = byte_range_end.saturating_sub(linear_scan_len).max(byte_range_start);
    reader.seek(SeekFrom::Start(at))?;

    pages.next_page(reader)?;

    let mut result = scan_stream_end(reader, pages, streams, byte_range_end);

    // If there are no pages belonging to the current physical stream at the end of the media
    // source stream, then one or more physical streams are chained. Use a bisection method to find
    // the end of the current physical stream.
    if result.is_none() {
        debug!("media source stream is chained, bisecting end of physical stream");

        let mut start = byte_range_start;
        let mut end = byte_range_end;

        loop {
            let mid = start + (end - start) / 2;
            reader.seek(SeekFrom::Start(mid))?;

            if pages.next_page(reader).is_err() {
                break;
            }

            let header = pages.header;

            if streams.contains_key(&header.serial) {
                start = mid;
            }
            else {
                end = mid;
            }

            if end - start < linear_scan_len {
                break;
            }
        }

        // Scan the last few pages of the physical stream.
        reader.seek(SeekFrom::Start(start))?;

        pages.next_page(reader)?;

        result = scan_stream_end(reader, pages, streams, end);
    }

    // Restore the original page
    reader.seek(SeekFrom::Start(byte_range_start))?;
    pages.next_page(reader)?;

    Ok(result)
}

fn scan_stream_end(
    reader: &mut MediaSourceStream<'_>,
    pages: &mut Page,
    streams: &mut BTreeMap<u32, LogicalStream>,
    byte_range_end: u64,
) -> Option<u64> {
    let scoped_len = byte_range_end.checked_sub(reader.pos())?;

    let mut scoped_reader = ScopedStream::new(reader, scoped_len);

    let mut upper_pos = None;

    // One inspection state is required per logical stream.
    let mut states: BTreeMap<u32, InspectState> = Default::default();

    // Read pages until the provided end position or a new physical stream starts.
    loop {
        // If the page does not belong to the current physical stream, then exit. The extent of the
        // physical stream has been found.
        let Some(stream) = streams.get_mut(&pages.header.serial)
        else {
            break;
        };

        // Inspect the end page.
        stream.inspect_end_page(states.entry(pages.header.serial).or_default(), pages);

        // The new end of the physical stream is the position after this page.
        upper_pos = Some(scoped_reader.pos());

        // Read to the next page. Exit on error.
        if pages.next_page(&mut scoped_reader).is_err() {
            break;
        }
    }

    upper_pos
}
