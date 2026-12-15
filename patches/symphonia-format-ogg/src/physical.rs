// Symphonia
// Copyright (c) 2019-2026 The Project Symphonia Developers.
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
use std::collections::BTreeMap;
use std::io::{Seek, SeekFrom};

use symphonia_core::errors::Result;
use symphonia_core::io::{MediaSource, MediaSourceStream, ReadBytes, ScopedStream, SeekBuffered};

use super::logical::{InspectState, LogicalStream};
use super::page::*;

pub fn probe(
    reader: &mut MediaSourceStream<'_>,
    first: &Page,
    streams: &mut BTreeMap<u32, LogicalStream>,
    start: u64,
) -> Result<Option<u64>> {
    let original = reader.pos();
    let mut page = Page::default();
    let Some(len) = reader.is_seekable().then(|| reader.byte_len()).flatten() else {
        return Ok(None);
    };
    let span = (streams.len() * OGG_PAGE_MAX_SIZE) as u64;
    let mut lo = start;
    let mut hi = len;
    let at = len.saturating_sub(span).max(start);
    let mut found = at == start;
    if !found {
        reader.seek(SeekFrom::Start(at))?;
        page.next_page(reader)?;
        found = streams.contains_key(&page.header.serial);
    }
    if !found {
        // Find the end of this stream in a chained file.
        loop {
            let mid = lo + (hi - lo) / 2;
            reader.seek(SeekFrom::Start(mid))?;
            if page.next_page(reader).is_err() { break; }
            if streams.contains_key(&page.header.serial) {
                lo = mid;
            } else {
                hi = mid;
            }
            if hi - lo < span { break; }
        }
        reader.seek(SeekFrom::Start(lo))?;
        page.next_page(reader)?;
    }
    let mut upper = None;
    if let Some(left) = hi.checked_sub(reader.pos()) {
        let mut scan = ScopedStream::new(&mut *reader, left);
        let mut states = BTreeMap::<u32, InspectState>::new();
        let mut current = if at == start { first } else { &page };
        while let Some(stream) = streams.get_mut(&current.header.serial) {
            stream.inspect_end_page(states.entry(current.header.serial).or_default(), current);
            upper = Some(scan.pos());
            if page.next_page(&mut scan).is_err() { break; }
            current = &page;
        }
    }
    if at != start
        || reader.pos().abs_diff(original) >= isize::MAX as u64
        || reader.seek_buffered(original) != original
    {
        reader.seek(SeekFrom::Start(original))?;
    }
    Ok(upper)
}
