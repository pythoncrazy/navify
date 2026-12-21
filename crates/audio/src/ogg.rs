// Parts of this file come from symphonia-format-ogg 0.6.1.
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.
// You can get a copy of the license at https://mozilla.org/MPL/2.0/.

use super::*;
use std::collections::VecDeque;
use std::io::{self, ErrorKind, Seek, SeekFrom};
use std::ops::Range;

use symphonia::core::checksum::Crc32;
use symphonia::core::codecs::CodecParameters;
use symphonia::core::codecs::audio::{AudioCodecParameters, well_known::*};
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
const HEAD: usize = 27;
const VERSION: usize = 4;
const FLAGS: usize = 5;
const GRANULE: usize = 6;
const SERIAL: usize = 14;
const SEQUENCE: usize = 18;
const CHECKSUM: usize = 22;
const LACES: usize = 26;
const MAX_BODY: u64 = 255 * 255;
const MAX_PAGE: u64 = HEAD as u64 + 255 + MAX_BODY;
const MAX_PACKET: usize = 16 << 20;
const MIN_TAGS_TO_SKIP: u64 = 128 << 10;
const CONTINUED: u8 = 1;
const FIRST: u8 = 2;
const LAST: u8 = 4;
const NO_PACKET_ENDS: i64 = -1;
const GUESSES: usize = 3;
const NEAR: u64 = 2 * MAX_PAGE;
const VORBIS_MODE_BITS: usize = 41;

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
            let laces = reader.read_boxed_slice_exact(usize::from(head[LACES]))?;
            let len = laces.iter().map(|&n| usize::from(n)).sum();
            self.data.resize(len, 0);
            reader.read_buf_exact(&mut self.data)?;
            let sum = number(&head, CHECKSUM);
            head[CHECKSUM..LACES].fill(0);
            let mut crc = Crc32::new(0);
            for part in [&head, &*laces, &self.data] {
                crc.process_buf_bytes(part);
            }
            if crc.crc() != sum || head[VERSION] != 0 || head[FLAGS] > CONTINUED | FIRST | LAST {
                reader.seek_buffered(start + 4);
                continue;
            }
            let mut end = 0;
            self.ends.extend(laces.iter().filter_map(|&lace| {
                end += usize::from(lace);
                (lace < 255).then_some(end)
            }));
            let granule = head[GRANULE..GRANULE + 8].try_into().expect("eight bytes");
            (self.flags, self.granule) = (head[FLAGS], i64::from_le_bytes(granule));
            (self.serial, self.sequence) = (number(&head, SERIAL), number(&head, SEQUENCE));
            return Ok(());
        }
    }

    fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }

    fn packets(&self) -> impl Iterator<Item = &[u8]> {
        let ranges = std::iter::once(&0).chain(&self.ends).zip(&self.ends);
        ranges.map(|(&start, &end)| &self.data[start..end])
    }
}

#[derive(Clone, Copy)]
enum Timing {
    Flac,
    Opus,
    Vorbis {
        block_sizes: [i64; 2],
        modes: u32,
        long_modes: u64,
    },
}

impl Timing {
    fn samples(&self, packet: &[u8], last_size: &mut Option<i64>) -> (i64, i64) {
        match *self {
            Timing::Flac => (frame_samples(packet).map_or(0, |(n, _)| n as i64), 0),
            Timing::Opus => (opus_samples(packet).unwrap_or(0), 0),
            Timing::Vorbis {
                block_sizes,
                modes,
                long_modes,
            } => {
                let mask = modes.next_power_of_two() - 1;
                let mode = packet.first().map_or(0, |&b| u32::from(b >> 1) & mask);
                if mode >= modes {
                    return (0, 0);
                }
                let size = block_sizes[usize::from(long_modes >> mode & 1 != 0)];
                let last = last_size.replace(size);
                last.map_or((size / 2, size / 2), |last| ((last + size) / 4, 0))
            }
        }
    }

    fn read_header(&mut self, packet: &[u8], track: &mut formats::Track) -> bool {
        match self {
            Timing::Flac => packet.first() != Some(&0xff),
            Timing::Opus => packet.starts_with(b"OpusTags"),
            Timing::Vorbis {
                modes, long_modes, ..
            } => {
                if packet.starts_with(b"\x05vorbis") {
                    let params = track.codec_params.as_mut();
                    let params = params.and_then(CodecParameters::audio_mut);
                    let head = &mut params.expect("Vorbis parameters").extra_data;
                    *head = Some([&head.take().unwrap_or_default(), packet].concat().into());
                    (*modes, *long_modes) = vorbis_modes(packet).unwrap_or_default();
                }
                packet.first().is_none_or(|b| b & 1 != 0)
            }
        }
    }
}

pub struct Ogg<'s> {
    reader: MediaSourceStream<'s>,
    info: MediaInfo,
    metadata: MetadataLog,
    track: formats::Track,
    timing: Timing,
    page: Page,
    packets: VecDeque<Packet>,
    part: Vec<u8>,
    last_sequence: Option<u32>,
    last_end: Option<i64>,
    last_size: Option<i64>,
    zero: Option<i64>,
    bytes: Range<u64>,
}

impl<'s> Ogg<'s> {
    pub fn new(mut reader: MediaSourceStream<'s>) -> Result<Ogg<'s>> {
        reader.ensure_seekback_buffer(MAX_PAGE as usize);
        let mut ogg = Ogg {
            reader,
            page: Page::default(),
            info: Default::default(),
            metadata: Default::default(),
            track: formats::Track::new(0),
            timing: Timing::Flac,
            packets: Default::default(),
            part: Vec::new(),
            last_sequence: None,
            last_end: None,
            last_size: None,
            zero: None,
            bytes: 0..0,
        };
        ogg.page.read(&mut ogg.reader)?;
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
                (self.timing, self.track, found) = (timing, track, true);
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
            if self.page.serial == self.track.id {
                self.read_packets()?;
            }
            if let Some(first) = self.packets.front() {
                self.track.start_ts = first.pts;
                break;
            }
            start = self.reader.pos();
            if self.page.granule != NO_PACKET_ENDS {
                self.bytes.start = start;
            }
            self.page.read(&mut self.reader)?;
        }
        self.find_end(start, &serials)?;
        self.info = MediaInfo::from_track(&self.track);
        Ok(())
    }

    fn find_end(&mut self, start: u64, serials: &[u32]) -> Result<()> {
        let (reader, mut page) = (&mut self.reader, Page::default());
        let Some(len) = reader.byte_len() else {
            return Ok(());
        };
        let back = reader.pos();
        let (span, id) = (serials.len() as u64 * MAX_PAGE, self.track.id);
        let (mut low, mut high) = (len.saturating_sub(span).max(start), len);
        go_to(reader, low)?;
        let mut read = |reader: &mut MediaSourceStream<'_>| {
            page.read(reader).ok()?;
            serials.contains(&page.serial).then(|| {
                let ends = page.has(LAST) && page.granule != NO_PACKET_ENDS;
                (ends && page.serial == id).then_some(page.granule)
            })
        };
        if read(reader).is_none() {
            low = start;
            while high - low >= span {
                let middle = low + (high - low) / 2;
                go_to(reader, middle)?;
                match read(reader) {
                    Some(_) => low = middle,
                    None => high = middle,
                }
            }
        }
        go_to(reader, low)?;
        while let Some(granule) = read(reader) {
            let frames = granule.zip(self.zero);
            let frames = frames.and_then(|(end, zero)| end.checked_sub(zero));
            if let Some(Ok(frames)) = frames.map(u64::try_from) {
                self.track.num_frames = Some(frames);
            }
            self.bytes.end = reader.pos();
        }
        Ok(go_to(reader, back)?)
    }

    fn reset(&mut self) {
        self.packets.clear();
        self.part.clear();
        (self.last_sequence, self.last_end, self.last_size) = (None, None, None);
    }

    fn read_packets(&mut self) -> Result<()> {
        let (sequence, last) = (self.page.sequence, self.last_sequence);
        if last.is_none_or(|last| last.wrapping_add(1) != sequence) {
            self.reset();
        }
        self.last_sequence = Some(sequence);
        let page = &self.page;
        if !page.has(CONTINUED) {
            self.part.clear();
        }
        let no_start = page.has(CONTINUED) && self.part.is_empty();
        if no_start && page.ends.is_empty() {
            return Ok(());
        }
        let (mut total, mut trimmed) = (0, 0);
        for packet in page.packets().skip(usize::from(no_start)) {
            self.part.extend_from_slice(packet);
            let data = std::mem::take(&mut self.part);
            if self.timing.read_header(&data, &mut self.track) {
                continue;
            }
            let (samples, trim) = self.timing.samples(&data, &mut self.last_size);
            (total, trimmed) = (total + samples, trimmed + trim);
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
        if !self.packets.is_empty() {
            self.set_times(total, trimmed);
        }
        Ok(())
    }

    fn set_times(&mut self, total: i64, trimmed: i64) {
        let page = &self.page;
        let zero = *self.zero.get_or_insert_with(|| {
            let start = page.granule.saturating_sub(total - trimmed);
            if page.has(LAST) { start.max(0) } else { start }
        });
        let end = Timestamp::new(page.granule.saturating_sub(zero));
        let start = self.last_end.replace(end.get());
        let start = start.unwrap_or(end.get().saturating_sub(total).max(-trimmed));
        let mut pts = Timestamp::new(start);
        for packet in &mut self.packets {
            packet.pts = pts;
            pts = pts.saturating_add(packet.dur);
            packet.dur = packet.dur.saturating_sub(packet.trim_start);
            if pts > end {
                packet.trim_end = end.abs_delta(pts).min(packet.dur);
                packet.dur = packet.dur.saturating_sub(packet.trim_end);
            }
        }
    }

    fn find_page(&mut self, target: i64, track_id: u32) -> Result<()> {
        let frames = self.track.num_frames.map(|n| n as i64);
        let (mut low, mut high) = (self.bytes.start, self.bytes.end);
        let (mut from, mut to) = frames.map_or((0, 0), |n| (self.track.start_ts.get(), n));
        for step in 0.. {
            let span = high.saturating_sub(low);
            let scan = span <= NEAR;
            let rate = span as f64 / (to - from).max(1) as f64;
            let at = match step {
                _ if scan => low,
                0..GUESSES if to > from => {
                    let ahead = (target - from) as f64 * rate - (NEAR / 4) as f64;
                    low + (ahead as u64).min(span - NEAR / 2)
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
                if step < GUESSES && ((target - from) as f64 * rate) < (NEAR / 2) as f64 {
                    break;
                }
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
        start.max(self.track.start_ts.get())..end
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
        std::slice::from_ref(&self.track)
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
            if self.page.serial == self.track.id {
                self.read_packets()?;
            }
        }
        Ok(self.packets.pop_front())
    }

    fn seek(&mut self, _: SeekMode, to: SeekTo) -> Result<SeekedTo> {
        let (SeekTo::Timestamp { ts, track_id }, false) = (to, self.bytes.is_empty()) else {
            return seek_error(SeekErrorKind::Unseekable);
        };
        let first = self.track.start_ts.get();
        let frames = self.track.num_frames.map(|n| n as i64);
        if ts.get() < first || frames.is_some_and(|n| ts.get() > n) {
            return seek_error(SeekErrorKind::OutOfRange);
        }
        let target = match self.timing {
            Timing::Vorbis { block_sizes, .. } => ts.get() - block_sizes[1] / 2,
            _ => ts.get(),
        };
        self.find_page(target, track_id)?;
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

fn next_head(reader: &mut impl ReadBytes) -> io::Result<(u64, [u8; HEAD])> {
    let mut head = [0; HEAD];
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
    let (timing, codec, rate, extra) = if head.len() >= 19 && head.starts_with(b"OpusHead") {
        (Timing::Opus, CODEC_ID_OPUS, 48_000, head)
    } else if head.len() == 30 && head.starts_with(b"\x01vorbis\0\0\0\0") {
        let (short, long, rate) = (head[28] & 15, head[28] >> 4, number(head, 12));
        if short < 6 || long > 13 || short > long || rate == 0 {
            return None;
        }
        let timing = Timing::Vorbis {
            block_sizes: [1 << short, 1 << long],
            modes: 0,
            long_modes: 0,
        };
        (timing, CODEC_ID_VORBIS, rate, head)
    } else if head.len() == 51 && head.starts_with(b"\x7fFLAC\x01") && &head[9..13] == b"fLaC" {
        let info = &head[17..];
        let facts = u64::from_be_bytes(info[10..18].try_into().expect("eight bytes"));
        track.num_frames = Some(facts << 28 >> 28).filter(|&n| n > 0);
        (Timing::Flac, CODEC_ID_FLAC, (facts >> 44) as u32, info)
    } else {
        return None;
    };
    let mut params = AudioCodecParameters::new();
    params.for_codec(codec).with_sample_rate(rate);
    params.with_extra_data(extra.into());
    track.with_codec_params(CodecParameters::Audio(params));
    Some((timing, track))
}

fn vorbis_modes(setup: &[u8]) -> Option<(u32, u64)> {
    let bit = |at: usize| u64::from(setup[at / 8] >> (at % 8) & 1);
    let bits = |at, len| (0..len).fold(0, |n, i| n | bit(at + i) << i);
    let end = (0..setup.len() * 8).rfind(|&at| bit(at) == 1)?;
    let mode = |n: usize| end.checked_sub(VORBIS_MODE_BITS * n).filter(|&at| at >= 64);
    let valid = |&at: &usize| bits(at + 1, 32) == 0 && bits(at + 33, 8) < 64;
    let starts = (1..=64).map_while(|n| mode(n).filter(valid).map(|at| (n, at)));
    let starts = starts.filter(|&(n, at)| bits(at - 6, 6) + 1 == n as u64);
    let (count, start) = starts.last()?;
    let long = (0..count).fold(0, |long, n| long | bit(start + VORBIS_MODE_BITS * n) << n);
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
    let left = reader.byte_len().unwrap_or(0).saturating_sub(start);
    if left < MIN_TAGS_TO_SKIP {
        return Ok(None);
    }
    let matches = |head: &[u8]| head[VERSION] == 0 && number(head, SERIAL) == serial;
    let (at, head) = next_head(reader)?;
    let laces = reader.read_boxed_slice_exact(usize::from(head[LACES]))?;
    let full = !laces.is_empty() && laces.iter().all(|&n| n == 255);
    if at != start || !matches(&head) || head[FLAGS] != 0 || !full {
        return Ok(None);
    }
    if reader.read_u64()? != u64::from_le_bytes(*b"OpusTags") {
        return Ok(None);
    }
    let page_len = laces.len() as u64 * 255;
    let vendor_len = u64::from(reader.read_u32()?);
    let (mut tags_len, mut next) = (16 + vendor_len, 0);
    if tags_len > page_len {
        return Ok(None);
    }
    reader.ignore_bytes(vendor_len)?;
    for _ in 0..reader.read_u32()? {
        if tags_len + 4 > page_len {
            break;
        }
        reader.ignore_bytes(next)?;
        next = u64::from(reader.read_u32()?);
        tags_len += 4 + next;
    }
    let pages = 2 + tags_len.saturating_sub(page_len) / MAX_BODY;
    let offset = tags_len + tags_len / 255 + 1 + HEAD as u64 * pages;
    if tags_len < page_len || offset < MIN_TAGS_TO_SKIP || offset + HEAD as u64 > left {
        return Ok(None);
    }
    reader.seek(SeekFrom::Start(start + offset))?;
    let mut scan = ScopedStream::new(reader, MAX_PAGE);
    let (audio, first) = loop {
        let (at, head) = next_head(&mut scan)?;
        if !matches(&head) || head[FLAGS] != CONTINUED {
            break (at, head);
        }
    };
    let next = number(&head, SEQUENCE).wrapping_add((tags_len / page_len) as u32 + 1);
    let is_next = matches(&first) && first[FLAGS] & !LAST == 0 && number(&first, SEQUENCE) == next;
    Ok(is_next.then_some(audio))
}
