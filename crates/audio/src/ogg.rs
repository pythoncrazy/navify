// Parts of this file come from symphonia-format-ogg 0.6.1.
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.
// You can get a copy of the license at https://mozilla.org/MPL/2.0/.

use super::*;
use std::collections::VecDeque;
use std::io::{self, ErrorKind, Seek, SeekFrom};
use std::ops::Range;

use symphonia::core::checksum::Crc32;
use symphonia::core::codecs::CodecParameters;
use symphonia::core::codecs::audio::{AudioCodecId, AudioCodecParameters, well_known::*};
use symphonia::core::errors::{
    Error, Result, SeekErrorKind, decode_error, reset_error, seek_error, unsupported_error,
};
use symphonia::core::formats::well_known::FORMAT_ID_OGG;
use symphonia::core::formats::{self, FormatInfo, MediaInfo, SeekMode, SeekTo, SeekedTo};
use symphonia::core::io::*;
use symphonia::core::meta::{Metadata, MetadataLog};
use symphonia::core::packet::Packet;
use symphonia::core::units::{Duration, Timestamp};

const INFO: FormatInfo = FormatInfo {
    format: FORMAT_ID_OGG,
    short_name: "ogg",
    long_name: "Ogg",
};
const MAX_PAGE: u64 = 27 + 255 + 255 * 255;
const MAX_PACKET: usize = 16 << 20;
const MIN_TAGS_TO_SKIP: u64 = 128 << 10;
const CONTINUED: u8 = 1;
const FIRST: u8 = 2;
const LAST: u8 = 4;
const NO_PACKET_ENDS: i64 = -1;

#[derive(Default)]
struct Page {
    flags: u8,
    granule: i64,
    serial: u32,
    sequence: u32,
    ends: Vec<usize>,
    data: Vec<u8>,
}

impl Page {
    fn read(&mut self, reader: &mut MediaSourceStream<'_>) -> Result<()> {
        loop {
            self.ends.clear();
            let (start, mut head) = next_head(reader)?;
            let mut laces = [0; 255];
            let laces = &mut laces[..usize::from(head[26])];
            reader.read_buf_exact(laces)?;
            let len = laces.iter().map(|&n| usize::from(n)).sum();
            self.data.resize(len, 0);
            reader.read_buf_exact(&mut self.data)?;
            let sum = number(&head, 22);
            head[22..26].fill(0);
            let mut crc = Crc32::new(0);
            for part in [&head, &*laces, &self.data] {
                crc.process_buf_bytes(part);
            }
            if crc.crc() != sum || head[4] != 0 || head[5] > 7 {
                reader.seek_buffered(start + 4);
                continue;
            }
            let mut end = 0;
            self.ends.extend(laces.iter().filter_map(|&lace| {
                end += usize::from(lace);
                (lace < 255).then_some(end)
            }));
            self.flags = head[5];
            self.granule = i64::from(number(&head, 10)) << 32 | i64::from(number(&head, 6));
            (self.serial, self.sequence) = (number(&head, 14), number(&head, 18));
            return Ok(());
        }
    }

    fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }

    fn packets(&self) -> impl Iterator<Item = &[u8]> {
        let starts = std::iter::once(&0).chain(&self.ends);
        starts
            .zip(&self.ends)
            .map(|(&start, &end)| &self.data[start..end])
    }
}

#[derive(Clone, Copy)]
enum Timing {
    Flac,
    Opus,
    Vorbis {
        sizes: [i64; 2],
        modes: u32,
        long: u64,
    },
}

impl Timing {
    fn is_header(&self, packet: &[u8]) -> bool {
        match self {
            Timing::Flac => packet.first() != Some(&0xff),
            Timing::Opus => packet.starts_with(b"OpusTags"),
            Timing::Vorbis { .. } => packet.first().is_none_or(|b| b & 1 != 0),
        }
    }

    fn samples(&self, packet: &[u8], last_size: &mut Option<i64>) -> (i64, i64) {
        match *self {
            Timing::Flac => (frame_samples(packet).map_or(0, |(n, _)| n as i64), 0),
            Timing::Opus => (opus_samples(packet).unwrap_or(0), 0),
            Timing::Vorbis { sizes, modes, long } => {
                let mask = modes.next_power_of_two() - 1;
                let mode = packet.first().map_or(0, |&b| u32::from(b >> 1) & mask);
                if mode >= modes {
                    return (0, 0);
                }
                let size = sizes[usize::from(long >> mode & 1 != 0)];
                let last = last_size.replace(size);
                last.map_or((size / 2, size / 2), |last| ((last + size) / 4, 0))
            }
        }
    }
}

pub struct Ogg<'s> {
    reader: MediaSourceStream<'s>,
    info: MediaInfo,
    metadata: MetadataLog,
    track: [formats::Track; 1],
    timing: Timing,
    page: Page,
    packets: VecDeque<Packet>,
    part: Vec<u8>,
    last_page: Option<(u32, Option<i64>)>,
    last_size: Option<i64>,
    zero: Option<i64>,
    bytes: Range<u64>,
}

impl<'s> Ogg<'s> {
    pub fn new(mut reader: MediaSourceStream<'s>) -> Result<Ogg<'s>> {
        reader.ensure_seekback_buffer(MAX_PAGE as usize);
        let mut page = Page::default();
        page.read(&mut reader)?;
        let mut ogg = Ogg {
            reader,
            page,
            info: Default::default(),
            metadata: Default::default(),
            track: [formats::Track::new(0)],
            timing: Timing::Flac,
            packets: Default::default(),
            part: Vec::new(),
            last_page: None,
            last_size: None,
            zero: None,
            bytes: 0..0,
        };
        ogg.open_stream()?;
        Ok(ogg)
    }

    fn open_stream(&mut self) -> Result<()> {
        self.reset();
        let (mut serials, mut found) = (Vec::new(), false);
        while self.page.has(FIRST) {
            let serial = self.page.serial;
            serials.push(serial);
            let head = self.page.packets().next().filter(|_| !found);
            if let Some((timing, track)) = head.and_then(|head| identify(serial, head)) {
                (self.timing, self.track, found) = (timing, [track], true);
                if matches!(timing, Timing::Opus) {
                    skip_tags(&mut self.reader, serial)?;
                }
            }
            self.bytes.start = self.reader.pos();
            self.page.read(&mut self.reader)?;
        }
        if !found {
            return unsupported_error("ogg");
        }
        self.zero = None;
        let mut start = self.bytes.start;
        loop {
            if self.page.serial == self.track[0].id {
                self.read_packets()?;
            }
            if let Some(first) = self.packets.front() {
                self.track[0].start_ts = first.pts;
                break;
            }
            start = self.reader.pos();
            if self.page.granule != NO_PACKET_ENDS {
                self.bytes.start = start;
            }
            self.page.read(&mut self.reader)?;
        }
        self.find_end(start, &serials)?;
        self.info = MediaInfo::from_track(&self.track[0]);
        Ok(())
    }

    fn find_end(&mut self, start: u64, serials: &[u32]) -> Result<()> {
        let (reader, mut page) = (&mut self.reader, Page::default());
        let Some(len) = reader.byte_len().filter(|_| reader.is_seekable()) else {
            return Ok(());
        };
        let back = reader.pos();
        let (span, id) = (serials.len() as u64 * MAX_PAGE, self.track[0].id);
        let (mut low, mut high) = (start, len);
        go_to(reader, len.saturating_sub(span).max(start))?;
        let mut read = |reader: &mut MediaSourceStream<'_>| {
            page.read(reader).ok()?;
            serials.contains(&page.serial).then(|| {
                let ends = page.has(LAST) && page.granule != NO_PACKET_ENDS;
                (ends && page.serial == id).then_some(page.granule)
            })
        };
        let mut end = read(reader);
        if end.is_none() {
            while high - low >= span {
                let middle = low + (high - low) / 2;
                go_to(reader, middle)?;
                match read(reader) {
                    Some(_) => low = middle,
                    None => high = middle,
                }
            }
            go_to(reader, low)?;
            end = read(reader);
        }
        while let Some(granule) = end {
            let frames = granule.zip(self.zero).map(|(granule, zero)| granule - zero);
            if let Some(Ok(frames)) = frames.map(u64::try_from) {
                self.track[0].num_frames = Some(frames);
            }
            self.bytes.end = reader.pos();
            end = read(reader);
        }
        Ok(go_to(reader, back)?)
    }

    fn reset(&mut self) {
        self.packets.clear();
        self.part.clear();
        (self.last_page, self.last_size) = (None, None);
    }

    fn read_packets(&mut self) -> Result<()> {
        let page = &self.page;
        let next = self.last_page.map(|(n, _)| n.wrapping_add(1));
        let gap = next.is_some_and(|n| n != page.sequence);
        if gap {
            self.last_size = None;
        }
        if gap || !page.has(CONTINUED) {
            self.part.clear();
        }
        let last_end = self.last_page.filter(|_| !gap).and_then(|(_, end)| end);
        self.last_page = Some((page.sequence, last_end));
        let no_start = page.has(CONTINUED) && self.part.is_empty();
        if no_start && page.ends.is_empty() {
            return Ok(());
        }
        let (mut total, mut early, queued) = (0, 0, self.packets.len());
        for packet in page.packets().skip(usize::from(no_start)) {
            self.part.extend_from_slice(packet);
            let data = std::mem::take(&mut self.part);
            if self.timing.is_header(&data) {
                if let Timing::Vorbis { modes, long, .. } = &mut self.timing
                    && data.starts_with(b"\x05vorbis")
                {
                    let params = self.track[0].codec_params.as_mut();
                    let params = params.and_then(CodecParameters::audio_mut);
                    let head = &mut params.expect("Vorbis parameters").extra_data;
                    *head = Some([&head.take().unwrap_or_default(), &*data].concat().into());
                    (*modes, *long) = vorbis_modes(&data).unwrap_or_default();
                }
                continue;
            }
            let (samples, trim) = self.timing.samples(&data, &mut self.last_size);
            (total, early) = (total + samples, early + trim);
            let duration = Duration::new(samples as u64);
            let mut packet = Packet::new(page.serial, Timestamp::ZERO, duration, data);
            packet.trim_start = Duration::new(trim as u64);
            self.packets.push_back(packet);
        }
        let end = page.ends.last().copied().unwrap_or(0);
        self.part.extend_from_slice(&page.data[end..]);
        if self.part.len() > MAX_PACKET {
            return decode_error("ogg: a packet is too large");
        }
        if self.packets.len() == queued {
            return Ok(());
        }
        let zero = *self.zero.get_or_insert_with(|| {
            let start = page.granule.saturating_sub(total - early);
            if page.has(LAST) { start.max(0) } else { start }
        });
        let end = Timestamp::new(page.granule.saturating_sub(zero));
        self.last_page = Some((page.sequence, Some(end.get())));
        let start = last_end.unwrap_or(end.get().saturating_sub(total).max(-early));
        let mut pts = Timestamp::new(start);
        for packet in self.packets.iter_mut().skip(queued) {
            packet.pts = pts;
            pts = pts.saturating_add(packet.dur);
            packet.dur = packet.dur.saturating_sub(packet.trim_start);
            if pts > end {
                packet.trim_end = end.abs_delta(pts).min(packet.dur);
                packet.dur = packet.dur.saturating_sub(packet.trim_end);
            }
        }
        Ok(())
    }

    fn page_times(&self) -> Range<i64> {
        let packets = self.page.packets();
        let packets = packets.skip(usize::from(self.page.has(CONTINUED)));
        let mut last_size = None;
        let samples = packets.map(|p| self.timing.samples(p, &mut last_size).0);
        let end = self.page.granule.saturating_sub(self.zero.unwrap_or(0));
        let start = end.saturating_sub(samples.sum());
        start.max(self.track[0].start_ts.get())..end
    }
}

impl FormatReader for Ogg<'_> {
    fn format_info(&self) -> &FormatInfo {
        &INFO
    }

    fn media_info(&self) -> &MediaInfo {
        &self.info
    }

    fn metadata(&mut self) -> Metadata<'_> {
        self.metadata.metadata()
    }

    fn tracks(&self) -> &[formats::Track] {
        &self.track
    }

    fn into_inner<'s>(self: Box<Self>) -> MediaSourceStream<'s>
    where
        Self: 's,
    {
        self.reader
    }

    fn next_packet(&mut self) -> Result<Option<Packet>> {
        while self.packets.is_empty() {
            match self.page.read(&mut self.reader) {
                Err(Error::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => return Ok(None),
                read => read?,
            }
            if self.page.has(FIRST) {
                self.open_stream()?;
                return reset_error();
            }
            if self.page.serial == self.track[0].id {
                self.read_packets()?;
            }
        }
        Ok(self.packets.pop_front())
    }

    fn seek(&mut self, _: SeekMode, to: SeekTo) -> Result<SeekedTo> {
        let (SeekTo::Timestamp { ts, track_id }, false) = (to, self.bytes.is_empty()) else {
            return seek_error(SeekErrorKind::Unseekable);
        };
        let first = self.track[0].start_ts.get();
        let frames = self.track[0].num_frames.map(|n| n as i64);
        if ts.get() < first || frames.is_some_and(|n| ts.get() > n) {
            return seek_error(SeekErrorKind::OutOfRange);
        }
        let target = match self.timing {
            Timing::Vorbis { sizes, .. } => ts.get() - sizes[1] / 2,
            _ => ts.get(),
        };
        let (mut low, mut high) = (self.bytes.start, self.bytes.end);
        let (mut from, mut to) = frames.map_or((0, 0), |n| (first, n));
        let near = 2 * MAX_PAGE;
        for step in 0.. {
            let span = high.saturating_sub(low);
            let scan = span <= near;
            let rate = span as f64 / (to - from).max(1) as f64;
            let at = match step {
                _ if scan => low,
                0..3 if to > from => {
                    let ahead = (target - from) as f64 * rate - (near / 4) as f64;
                    low + (ahead as u64).min(span - near / 2)
                }
                _ => low + span / 2,
            };
            self.reader.seek(SeekFrom::Start(at))?;
            let found = loop {
                if self.page.read(&mut self.reader).is_err() {
                    break false;
                }
                let has_end = scan || self.page.granule != NO_PACKET_ENDS;
                if self.page.serial == track_id && has_end {
                    break true;
                }
            };
            if scan && !found {
                return seek_error(SeekErrorKind::OutOfRange);
            }
            let times = self.page_times();
            if scan || found && (times.start..=times.end).contains(&target) {
                break;
            }
            if !found {
                high = at;
            } else if target < times.start {
                (high, to) = (at, times.start);
            } else {
                (low, from) = (at, times.end);
                if step < 3 && ((target - from) as f64 * rate) < (near / 2) as f64 {
                    break;
                }
            }
        }
        self.reset();
        self.read_packets()?;
        while let Some(packet) = self.next_packet()? {
            let actual_ts = packet.pts;
            if actual_ts.saturating_add(packet.dur).get() >= target {
                self.packets.push_front(packet);
                return Ok(SeekedTo {
                    track_id,
                    actual_ts,
                    required_ts: ts,
                });
            }
        }
        seek_error(SeekErrorKind::OutOfRange)
    }
}

fn number(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
}

fn go_to(reader: &mut MediaSourceStream<'_>, pos: u64) -> io::Result<()> {
    if reader.seek_buffered(pos) != pos {
        reader.seek(SeekFrom::Start(pos))?;
    }
    Ok(())
}

fn next_head(reader: &mut impl ReadBytes) -> io::Result<(u64, [u8; 27])> {
    let mut head = [0; 27];
    reader.read_buf_exact(&mut head[..4])?;
    while !head.starts_with(b"OggS") {
        head.copy_within(1..4, 0);
        head[3] = reader.read_byte()?;
    }
    let start = reader.pos() - 4;
    reader.read_buf_exact(&mut head[4..])?;
    Ok((start, head))
}

fn identify(serial: u32, head: &[u8]) -> Option<(Timing, formats::Track)> {
    let mut track = formats::Track::new(serial);
    let mut add = |codec: AudioCodecId, rate, extra: &[u8]| {
        let mut params = AudioCodecParameters::new();
        params
            .for_codec(codec)
            .with_sample_rate(rate)
            .with_extra_data(extra.into());
        track.with_codec_params(CodecParameters::Audio(params));
    };
    let timing = if head.len() >= 19 && head.starts_with(b"OpusHead") {
        add(CODEC_ID_OPUS, 48_000, head);
        Timing::Opus
    } else if head.len() == 30 && head.starts_with(b"\x01vorbis\0\0\0\0") {
        let sizes = [head[28] & 15, head[28] >> 4];
        if sizes[0] < 6 || sizes[1] > 13 || sizes[0] > sizes[1] || number(head, 12) == 0 {
            return None;
        }
        add(CODEC_ID_VORBIS, number(head, 12), head);
        Timing::Vorbis {
            sizes: sizes.map(|n| 1 << n),
            modes: 0,
            long: 0,
        }
    } else if head.len() == 51 && head.starts_with(b"\x7fFLAC\x01") && &head[9..13] == b"fLaC" {
        let info = &head[17..];
        let facts = u64::from_be_bytes(info[10..18].try_into().expect("eight bytes"));
        add(CODEC_ID_FLAC, (facts >> 44) as u32, info);
        track.num_frames = Some(facts << 28 >> 28).filter(|&n| n > 0);
        Timing::Flac
    } else {
        return None;
    };
    Some((timing, track))
}

fn vorbis_modes(setup: &[u8]) -> Option<(u32, u64)> {
    let bit = |at: usize| u64::from(setup[at / 8] >> (at % 8) & 1);
    let bits = |at, len| (0..len).fold(0, |n, i| n | bit(at + i) << i);
    let end = (0..setup.len() * 8).rfind(|&at| bit(at) == 1)?;
    let mode = |n: usize| end.checked_sub(41 * n).filter(|&at| at >= 64);
    let valid = |&at: &usize| bits(at + 1, 32) == 0 && bits(at + 33, 8) < 64;
    let starts = (1..=64).map_while(|n| mode(n).filter(valid).map(|at| (n, at)));
    let (count, start) = starts
        .filter(|&(n, at)| bits(at - 6, 6) + 1 == n as u64)
        .last()?;
    let long = (0..count).fold(0, |long, n| long | bit(start + 41 * n) << n);
    Some((count as u32, long))
}

pub fn opus_samples(packet: &[u8]) -> Option<i64> {
    let kind = *packet.first()?;
    let samples = match kind >> 3 {
        n @ 0..=11 => [480, 960, 1920, 2880][usize::from(n & 3)],
        n @ 12..=15 => 480 << (n & 1),
        n => 120 << (n & 3),
    };
    let count = match kind & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => i64::from(packet.get(1)? & 63),
    };
    Some(samples * count).filter(|&n| n <= 5760)
}

pub fn skip_tags(reader: &mut MediaSourceStream<'_>, serial: u32) -> io::Result<bool> {
    let start = reader.pos();
    let audio = match find_audio(reader, serial) {
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => None,
        audio => audio?,
    };
    go_to(reader, audio.unwrap_or(start))?;
    Ok(audio.is_some())
}

fn find_audio(reader: &mut MediaSourceStream<'_>, serial: u32) -> io::Result<Option<u64>> {
    let start = reader.pos();
    let len = reader.byte_len().filter(|_| reader.is_seekable());
    let left = len.unwrap_or(0).saturating_sub(start);
    if left < MIN_TAGS_TO_SKIP {
        return Ok(None);
    }
    let matches = |head: &[u8]| head[4] == 0 && number(head, 14) == serial;
    let (at, head) = next_head(reader)?;
    let mut laces = [0; 255];
    let laces = &mut laces[..usize::from(head[26])];
    reader.read_buf_exact(laces)?;
    let full = !laces.is_empty() && laces.iter().all(|&n| n == 255);
    if at != start || !matches(&head) || head[5] != 0 || !full {
        return Ok(None);
    }
    if reader.read_quad_bytes()? != *b"Opus" || reader.read_quad_bytes()? != *b"Tags" {
        return Ok(None);
    }
    let page_len = laces.len() as u64 * 255;
    let mut next = u64::from(reader.read_u32()?);
    let mut tags_len = 16 + next;
    if tags_len > page_len {
        return Ok(None);
    }
    reader.ignore_bytes(next)?;
    next = 0;
    for _ in 0..reader.read_u32()? {
        if tags_len + 4 > page_len {
            break;
        }
        reader.ignore_bytes(next)?;
        next = u64::from(reader.read_u32()?);
        tags_len += 4 + next;
    }
    let pages = 2 + tags_len.saturating_sub(page_len) / (255 * 255);
    let offset = tags_len + tags_len / 255 + 1 + 27 * pages;
    if tags_len < page_len || offset < MIN_TAGS_TO_SKIP || offset + 27 > left {
        return Ok(None);
    }
    reader.seek(SeekFrom::Start(start + offset))?;
    let mut scan = ScopedStream::new(reader, MAX_PAGE);
    let (audio, first) = loop {
        let (at, head) = next_head(&mut scan)?;
        if !matches(&head) || head[5] != CONTINUED {
            break (at, head);
        }
    };
    let next = number(&head, 18).wrapping_add((tags_len / page_len) as u32 + 1);
    let is_next = matches(&first) && first[5] & !LAST == 0 && number(&first, 18) == next;
    Ok(is_next.then_some(audio))
}
