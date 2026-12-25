// Parts of this file come from symphonia-format-ogg 0.6.1.
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.
// You can get a copy of the license at https://mozilla.org/MPL/2.0/.

use super::*;
use std::io;

use symphonia::core::checksum::Crc32;
use symphonia::core::codecs::CodecParameters;
use symphonia::core::codecs::audio::{AudioCodecParameters, well_known::*};
use symphonia::core::errors::{self, Error, Result, SeekErrorKind};
use symphonia::core::formats::{self, FormatInfo, MediaInfo, SeekMode, SeekTo, SeekedTo};
use symphonia::core::io::*;
use symphonia::core::meta::Metadata;
use symphonia::core::units::Duration;

const HEAD: usize = 27;
const MAX_BODY: u64 = 255 * 255;
const MAX_PAGE: u64 = HEAD as u64 + 255 + MAX_BODY;
const MIN_TAGS_TO_SKIP: u64 = 128 << 10;
const CONTINUED: u8 = 1;
const FIRST: u8 = 2;
const LAST: u8 = 4;
const NEAR: u64 = 2 * MAX_PAGE;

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
            let (start, mut head) = next_head(reader)?;
            let laces = reader.read_boxed_slice_exact(usize::from(head[26]))?;
            self.data
                .resize(laces.iter().map(|&n| usize::from(n)).sum(), 0);
            reader.read_buf_exact(&mut self.data)?;
            let sum = number(&head, 22);
            head[22..26].fill(0);
            let mut crc = Crc32::new(0);
            for part in [&head[..], &*laces, &self.data] {
                crc.process_buf_bytes(part);
            }
            if crc.crc() != sum || head[4] != 0 || head[5] > CONTINUED | FIRST | LAST {
                reader.seek_buffered(start + 4);
                continue;
            }
            let mut end = 0;
            self.ends.clear();
            self.ends.extend(laces.iter().filter_map(|&l| {
                end += usize::from(l);
                (l < 255).then_some(end)
            }));
            let granule = i64::from_le_bytes(head[6..14].try_into().expect("8 bytes"));
            (self.flags, self.granule, self.serial, self.sequence) =
                (head[5], granule, number(&head, 14), number(&head, 18));
            return Ok(());
        }
    }

    fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }

    fn packets(&self, skip: bool) -> impl Iterator<Item = &[u8]> {
        let mut s = 0;
        self.ends
            .iter()
            .map(move |&e| &self.data[replace(&mut s, e)..e])
            .skip(usize::from(skip))
    }
}

#[derive(Clone, Copy, Default)]
enum Timing {
    #[default]
    Flac,
    Opus,
    Vorbis([i64; 2], u32, u64),
}

impl Timing {
    fn samples(&self, packet: &[u8], last_size: &mut Option<i64>) -> (i64, i64) {
        match *self {
            Timing::Flac => (frame_samples(packet).map_or(0, |(n, _)| n as i64), 0),
            Timing::Opus => (opus_samples(packet).unwrap_or(0), 0),
            Timing::Vorbis(sizes, modes, long) => {
                let mask = modes.next_power_of_two() - 1;
                let mode = packet.first().map_or(0, |&b| u32::from(b >> 1) & mask);
                if mode >= modes {
                    return (0, 0);
                }
                let size = sizes[usize::from(long >> mode & 1 != 0)];
                let prev = last_size.replace(size);
                prev.map_or((size / 2, size / 2), |last| ((last + size) / 4, 0))
            }
        }
    }
}

#[derive(Default)]
struct State {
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

pub struct Ogg<'s> {
    reader: MediaSourceStream<'s>,
    track: formats::Track,
    s: State,
}

impl<'s> Ogg<'s> {
    pub fn new(mut reader: MediaSourceStream<'s>) -> Result<Ogg<'s>> {
        reader.ensure_seekback_buffer(MAX_PAGE as usize);
        let (track, s) = (formats::Track::new(0), State::default());
        let mut ogg = Ogg { reader, track, s };
        ogg.s.page.read(&mut ogg.reader)?;
        ogg.open_stream()?;
        Ok(ogg)
    }

    fn reset(&mut self) {
        self.s.packets.clear();
        self.s.part.clear();
        (self.s.last_sequence, self.s.last_end, self.s.last_size) = (None, None, None);
    }

    fn seek_page(&mut self, pos: u64, accept: impl Fn(&Page) -> bool, scan: bool) -> Result<bool> {
        go_to(&mut self.reader, pos)?;
        while self.s.page.read(&mut self.reader).is_ok() {
            let ok = accept(&self.s.page);
            if ok || !scan {
                return Ok(ok);
            }
        }
        Ok(false)
    }

    fn open_stream(&mut self) -> Result<()> {
        self.reset();
        let (mut serials, mut found) = (Vec::new(), false);
        while self.s.page.has(FIRST) {
            let serial = self.s.page.serial;
            serials.push(serial);
            let head = self.s.page.packets(false).next().filter(|_| !found);
            if let Some((timing, track)) = head.and_then(|h| identify(serial, h)) {
                (self.s.timing, self.track, found) = (timing, track, true);
                if matches!(timing, Timing::Opus) {
                    skip_tags(&mut self.reader, serial)?;
                }
            }
            self.s.bytes.start = self.reader.pos();
            self.s.page.read(&mut self.reader)?;
        }
        if !found {
            return errors::unsupported_error("ogg");
        }
        self.s.zero = None;
        let mut start = self.s.bytes.start;
        loop {
            if self.s.page.serial == self.track.id {
                self.read_packets()?;
            }
            if let Some(first) = self.s.packets.front() {
                self.track.start_ts = first.pts;
                break;
            }
            start = self.reader.pos();
            if self.s.page.granule != -1 {
                self.s.bytes.start = start;
            }
            self.s.page.read(&mut self.reader)?;
        }
        let Some(len) = self.reader.byte_len() else {
            return Ok(());
        };
        let (back, span) = (self.reader.pos(), serials.len() as u64 * MAX_PAGE);
        let (mut low, mut high) = (len.saturating_sub(span).max(start), len);
        let in_link = |p: &Page| serials.contains(&p.serial);
        if !self.seek_page(low, in_link, false)? {
            low = start;
            while high - low >= span {
                let mid = low + (high - low) / 2;
                match self.seek_page(mid, in_link, false)? {
                    true => low = mid,
                    false => high = mid,
                }
            }
        }
        go_to(&mut self.reader, low)?;
        while self.s.page.read(&mut self.reader).is_ok() && in_link(&self.s.page) {
            let p = &self.s.page;
            let last = p.serial == self.track.id && p.has(LAST) && p.granule != -1;
            let n = last.then(|| p.granule.checked_sub(self.s.zero?)).flatten();
            if let Some(Ok(n)) = n.map(u64::try_from) {
                self.track.num_frames = Some(n);
            }
            self.s.bytes.end = self.reader.pos();
        }
        Ok(go_to(&mut self.reader, back)?)
    }

    fn read_packets(&mut self) -> Result<()> {
        let seq = self.s.page.sequence;
        if self.s.last_sequence != Some(seq.wrapping_sub(1)) {
            self.reset();
        }
        let s = &mut self.s;
        s.last_sequence = Some(seq);
        let p = &s.page;
        if !p.has(CONTINUED) {
            s.part.clear();
        }
        let no_start = p.has(CONTINUED) && s.part.is_empty();
        if no_start && p.ends.is_empty() {
            return Ok(());
        }
        let (mut total, mut trimmed) = (0, 0);
        for packet in p.packets(no_start) {
            s.part.extend_from_slice(packet);
            let data = take(&mut s.part);
            let header = match &mut s.timing {
                Timing::Flac => data.first() != Some(&0xff),
                Timing::Opus => data.starts_with(b"OpusTags"),
                Timing::Vorbis(_, modes, long) => {
                    if data.starts_with(b"\x05vorbis") {
                        let audio = self.track.codec_params.as_mut();
                        let audio = audio.and_then(CodecParameters::audio_mut);
                        let head = &mut audio.expect("Vorbis parameters").extra_data;
                        *head = Some([head.as_deref().unwrap_or_default(), &data].concat().into());
                        (*modes, *long) = vorbis_modes(&data).unwrap_or_default();
                    }
                    data.first().is_none_or(|b| b & 1 != 0)
                }
            };
            if header {
                continue;
            }
            let (samples, trim) = s.timing.samples(&data, &mut s.last_size);
            (total, trimmed) = (total + samples, trimmed + trim);
            let dur = Duration::new(samples as u64);
            let mut packet = Packet::new(p.serial, Timestamp::ZERO, dur, data);
            packet.trim_start = Duration::new(trim as u64);
            s.packets.push_back(packet);
        }
        let end = p.ends.last().copied().unwrap_or(0);
        s.part.extend_from_slice(&p.data[end..]);
        if s.part.len() > 16 << 20 {
            return errors::decode_error("ogg: a packet is too large");
        }
        if !s.packets.is_empty() {
            let zero = *s.zero.get_or_insert_with(|| {
                let start = p.granule.saturating_sub(total - trimmed);
                if p.has(LAST) { start.max(0) } else { start }
            });
            let end = Timestamp::new(p.granule.saturating_sub(zero));
            let fallback = end.get().saturating_sub(total).max(-trimmed);
            let mut pts = Timestamp::new(s.last_end.replace(end.get()).unwrap_or(fallback));
            for packet in &mut s.packets {
                packet.pts = pts;
                pts = pts.saturating_add(packet.dur);
                packet.dur = packet.dur.saturating_sub(packet.trim_start);
                if pts > end {
                    packet.trim_end = end.abs_delta(pts).min(packet.dur);
                    packet.dur = packet.dur.saturating_sub(packet.trim_end);
                }
            }
        }
        Ok(())
    }
}

impl FormatReader for Ogg<'_> {
    fn format_info(&self) -> &FormatInfo {
        &FormatInfo {
            format: formats::well_known::FORMAT_ID_OGG,
            short_name: "ogg",
            long_name: "Ogg",
        }
    }
    fn media_info(&self) -> &MediaInfo {
        unreachable!()
    }
    fn metadata(&mut self) -> Metadata<'_> {
        unreachable!()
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
        while self.s.packets.is_empty() {
            match self.s.page.read(&mut self.reader) {
                Err(Error::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => return Ok(None),
                read => read?,
            }
            if self.s.page.has(FIRST) {
                self.open_stream()?;
                return errors::reset_error();
            }
            if self.s.page.serial == self.track.id {
                self.read_packets()?;
            }
        }
        Ok(self.s.packets.pop_front())
    }

    fn seek(&mut self, _: SeekMode, to: SeekTo) -> Result<SeekedTo> {
        let (SeekTo::Timestamp { ts, track_id }, false) = (to, self.s.bytes.is_empty()) else {
            return errors::seek_error(SeekErrorKind::Unseekable);
        };
        let (first, want) = (self.track.start_ts.get(), ts.get());
        if want < first || self.track.num_frames.is_some_and(|n| want > n as i64) {
            return errors::seek_error(SeekErrorKind::OutOfRange);
        }
        let target = match self.s.timing {
            Timing::Vorbis(sizes, ..) => want - sizes[1] / 2,
            _ => want,
        };
        let (from, to) = self
            .track
            .num_frames
            .map_or((0.0, 0.0), |n| (first as f64, n as f64));
        let (low, high) = ((self.s.bytes.start, from), (self.s.bytes.end, to));
        let found = seek_range(low, high, target as f64, NEAR, |at, scan| {
            let accept = |p: &Page| p.serial == track_id && (scan || p.granule != -1);
            Ok(self.seek_page(at, accept, true)?.then(|| {
                let (mut last, p, t) = (None, &self.s.page, self.s.timing);
                let packets = p.packets(p.has(CONTINUED));
                let samples: i64 = packets.map(|pkt| t.samples(pkt, &mut last).0).sum();
                let end = p.granule.saturating_sub(self.s.zero.unwrap_or(0));
                (end.saturating_sub(samples).max(first) as f64, end as f64)
            }))
        })?;
        if found.1.is_some() {
            self.reset();
            self.read_packets()?;
            while let Some(packet) = self.next_packet()? {
                if packet.pts.saturating_add(packet.dur).get() >= target {
                    let actual_ts = packet.pts;
                    self.s.packets.push_front(packet);
                    return Ok(SeekedTo {
                        track_id,
                        actual_ts,
                        required_ts: ts,
                    });
                }
            }
        }
        errors::seek_error(SeekErrorKind::OutOfRange)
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
        let timing = Timing::Vorbis([1 << short, 1 << long], 0, 0);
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
    let mode = |n: usize| end.checked_sub(41 * n).filter(|&at| at >= 64);
    let valid = |&at: &usize| bits(at + 1, 32) == 0 && bits(at + 33, 8) < 64;
    let starts = (1..=64).map_while(|n| mode(n).filter(valid).map(|at| (n, at)));
    let starts = starts.filter(|&(n, at)| bits(at - 6, 6) + 1 == n as u64);
    let (count, start) = starts.last()?;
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
    let ok = |c: bool| c.then_some(()).ok_or(ErrorKind::UnexpectedEof);
    let res = (|reader: &mut MediaSourceStream<'_>| -> io::Result<u64> {
        let left = reader.byte_len().unwrap_or(0).saturating_sub(start);
        ok(left >= MIN_TAGS_TO_SKIP)?;
        let matches = |h: &[u8]| h[4] == 0 && number(h, 14) == serial;
        let (at, head) = next_head(reader)?;
        let laces = reader.read_boxed_slice_exact(usize::from(head[26]))?;
        let full = !laces.is_empty() && laces.iter().all(|&n| n == 255);
        ok(at == start && matches(&head) && head[5] == 0 && full)?;
        ok(reader.read_u64()? == u64::from_le_bytes(*b"OpusTags"))?;
        let (page_len, vendor) = (laces.len() as u64 * 255, u64::from(reader.read_u32()?));
        let (mut tags_len, mut next) = (16 + vendor, 0);
        ok(tags_len <= page_len)?;
        reader.ignore_bytes(vendor)?;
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
        ok(tags_len >= page_len && offset >= MIN_TAGS_TO_SKIP && offset + HEAD as u64 <= left)?;
        reader.seek(SeekFrom::Start(start + offset))?;
        let mut scan = ScopedStream::new(reader, MAX_PAGE);
        let (audio, first) = loop {
            let (at, head) = next_head(&mut scan)?;
            if !matches(&head) || head[5] != CONTINUED {
                break (at, head);
            }
        };
        let seq = number(&head, 18).wrapping_add((tags_len / page_len) as u32 + 1);
        ok(matches(&first) && first[5] & !LAST == 0 && number(&first, 18) == seq)?;
        Ok(audio)
    })(reader);
    let audio = match res {
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => None,
        res => Some(res?),
    };
    go_to(reader, audio.unwrap_or(start))?;
    Ok(audio.is_some())
}
