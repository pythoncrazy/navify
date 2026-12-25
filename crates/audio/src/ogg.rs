// Parts of this file come from symphonia-format-ogg 0.6.1.
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.
// You can get a copy of the license at https://mozilla.org/MPL/2.0/.

use super::*;
use std::io;
use symphonia::core::codecs::{CodecParameters, audio::AudioCodecParameters, audio::well_known::*};
use symphonia::core::errors::{self, Error, Result, SeekErrorKind};
use symphonia::core::formats::{self, FormatInfo, MediaInfo, SeekMode, SeekTo, SeekedTo};
use symphonia::core::{checksum::Crc32, io::*, meta::Metadata, units::Duration};

const HEAD: usize = 27;
const MAX_BODY: u64 = 255 * 255;
const MAX_PAGE: u64 = HEAD as u64 + 255 + MAX_BODY;
const MIN_TAGS_TO_SKIP: u64 = 128 << 10;
const CONTINUED: u8 = 1;
const FIRST: u8 = 2;
const LAST: u8 = 4;

#[derive(Default)]
struct Page(u8, i64, u32, u32, Vec<usize>, Vec<u8>);

impl Page {
    fn read(&mut self, reader: &mut MediaSourceStream<'_>) -> Result<()> {
        loop {
            let (start, mut head) = next_head(reader)?;
            let mut laces = [0; 255];
            let laces = &mut laces[..usize::from(head[26])];
            reader.read_buf_exact(laces)?;
            let len = laces.iter().map(|&n| usize::from(n)).sum();
            self.5.resize(len, 0);
            reader.read_buf_exact(&mut self.5)?;
            let (sum, mut crc) = (le32(&head, 22), Crc32::new(0));
            head[22..26].fill(0);
            for part in [&head[..], &*laces, &self.5] {
                crc.process_buf_bytes(part);
            }
            if crc.crc() != sum || head[4] != 0 || head[5] > CONTINUED | FIRST | LAST {
                reader.seek_buffered(start + 4);
                continue;
            }
            let mut end = 0;
            self.4.clear();
            self.4.extend(laces.iter().filter_map(|&l| {
                end += usize::from(l);
                (l < 255).then_some(end)
            }));
            self.1 = i64::from_le_bytes(head[6..14].try_into().expect("8 bytes"));
            (self.0, self.2, self.3) = (head[5], le32(&head, 14), le32(&head, 18));
            return Ok(());
        }
    }

    fn packets(&self, skip: bool) -> impl Iterator<Item = &[u8]> {
        let (mut s, d) = (0, &self.5);
        let all = self.4.iter().map(move |&e| &d[replace(&mut s, e)..e]);
        all.skip(usize::from(skip))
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

pub struct Ogg<'s>(MediaSourceStream<'s>, formats::Track, State);

impl<'s> Ogg<'s> {
    pub fn new(mut reader: MediaSourceStream<'s>) -> Result<Ogg<'s>> {
        reader.ensure_seekback_buffer(MAX_PAGE as usize);
        let mut ogg = Ogg(reader, formats::Track::new(0), State::default());
        ogg.2.page.read(&mut ogg.0)?;
        ogg.open_stream()?;
        Ok(ogg)
    }

    fn reset(&mut self) {
        self.2.packets.clear();
        self.2.part.clear();
        (self.2.last_sequence, self.2.last_end, self.2.last_size) = (None, None, None);
    }

    fn seek_page(&mut self, pos: u64, accept: impl Fn(&Page) -> bool, scan: bool) -> Result<bool> {
        go_to(&mut self.0, pos)?;
        while self.2.page.read(&mut self.0).is_ok() {
            let ok = accept(&self.2.page);
            if ok || !scan {
                return Ok(ok);
            }
        }
        Ok(false)
    }

    fn open_stream(&mut self) -> Result<()> {
        self.reset();
        let (mut serials, mut found) = (Vec::new(), false);
        while self.2.page.0 & FIRST != 0 {
            let serial = self.2.page.2;
            serials.push(serial);
            let head = self.2.page.packets(false).next().filter(|_| !found);
            if let Some((timing, track)) = head.and_then(|h| identify(serial, h)) {
                (self.2.timing, self.1, found) = (timing, track, true);
                if matches!(timing, Timing::Opus) {
                    skip_tags(&mut self.0, serial)?;
                }
            }
            self.2.bytes.start = self.0.pos();
            self.2.page.read(&mut self.0)?;
        }
        if !found {
            return errors::unsupported_error("ogg");
        }
        self.2.zero = None;
        let mut start = self.2.bytes.start;
        loop {
            if self.2.page.2 == self.1.id {
                self.read_packets()?;
            }
            if let Some(first) = self.2.packets.front() {
                self.1.start_ts = first.pts;
                break;
            }
            start = self.0.pos();
            if self.2.page.1 != -1 {
                self.2.bytes.start = start;
            }
            self.2.page.read(&mut self.0)?;
        }
        let Some(len) = self.0.byte_len() else {
            return Ok(());
        };
        let (back, span) = (self.0.pos(), serials.len() as u64 * MAX_PAGE);
        let (mut low, mut high) = (len.saturating_sub(span).max(start), len);
        let in_link = |p: &Page| serials.contains(&p.2);
        if !self.seek_page(low, in_link, false)? {
            low = start;
            while high - low >= span {
                let mid = low + (high - low) / 2;
                let ok = self.seek_page(mid, in_link, false)?;
                (low, high) = if ok { (mid, high) } else { (low, mid) };
            }
        }
        go_to(&mut self.0, low)?;
        while self.2.page.read(&mut self.0).is_ok() && in_link(&self.2.page) {
            let p = &self.2.page;
            let last = p.2 == self.1.id && p.0 & LAST != 0 && p.1 != -1;
            if let Some(n) = last.then(|| p.1.checked_sub(self.2.zero?)).flatten() {
                self.1.num_frames = u64::try_from(n).ok().or(self.1.num_frames);
            }
            self.2.bytes.end = self.0.pos();
        }
        Ok(go_to(&mut self.0, back)?)
    }

    fn read_packets(&mut self) -> Result<()> {
        let seq = self.2.page.3;
        if self.2.last_sequence != Some(seq.wrapping_sub(1)) {
            self.reset();
        }
        let s = &mut self.2;
        s.last_sequence = Some(seq);
        let p = &s.page;
        if p.0 & CONTINUED == 0 {
            s.part.clear();
        }
        let no_start = p.0 & CONTINUED != 0 && s.part.is_empty();
        if no_start && p.4.is_empty() {
            return Ok(());
        }
        let (mut total, mut trimmed) = (0, 0);
        for packet in p.packets(no_start) {
            s.part.extend_from_slice(packet);
            let data = take(&mut s.part);
            if match &mut s.timing {
                Timing::Flac => data.first() != Some(&0xff),
                Timing::Opus => data.starts_with(b"OpusTags"),
                Timing::Vorbis(_, modes, long) => {
                    if data.starts_with(b"\x05vorbis")
                        && let Some(CodecParameters::Audio(a)) = &mut self.1.codec_params
                    {
                        let old = a.extra_data.as_deref().unwrap_or_default();
                        a.extra_data = Some([old, &data].concat().into());
                        (*modes, *long) = vorbis_modes(&data).unwrap_or_default();
                    }
                    data.first().is_none_or(|b| b & 1 != 0)
                }
            } {
                continue;
            }
            let (samples, trim) = s.timing.samples(&data, &mut s.last_size);
            (total, trimmed) = (total + samples, trimmed + trim);
            let dur = Duration::new(samples as u64);
            let mut packet = Packet::new(p.2, Timestamp::ZERO, dur, data);
            packet.trim_start = Duration::new(trim as u64);
            s.packets.push_back(packet);
        }
        let end = p.4.last().copied().unwrap_or(0);
        s.part.extend_from_slice(&p.5[end..]);
        if s.part.len() > 16 << 20 {
            return errors::decode_error("ogg: a packet is too large");
        }
        if !s.packets.is_empty() {
            let start = p.1.saturating_sub(total - trimmed);
            let first = if p.0 & LAST != 0 { start.max(0) } else { start };
            let zero = *s.zero.get_or_insert(first);
            let end = Timestamp::new(p.1.saturating_sub(zero));
            let fallback = end.get().saturating_sub(total).max(-trimmed);
            let mut pts = Timestamp::new(s.last_end.replace(end.get()).unwrap_or(fallback));
            for packet in &mut s.packets {
                packet.pts = pts;
                pts = pts.saturating_add(packet.dur);
                packet.dur = packet.dur.saturating_sub(packet.trim_start);
                let cut = (pts > end).then(|| end.abs_delta(pts).min(packet.dur));
                packet.trim_end = cut.unwrap_or_default();
                packet.dur = packet.dur.saturating_sub(packet.trim_end);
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
        std::slice::from_ref(&self.1)
    }
    fn into_inner<'s>(self: Box<Self>) -> MediaSourceStream<'s>
    where
        Self: 's,
    {
        self.0
    }

    fn next_packet(&mut self) -> Result<Option<Packet>> {
        while self.2.packets.is_empty() {
            match self.2.page.read(&mut self.0) {
                Err(Error::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => return Ok(None),
                read => read?,
            }
            if self.2.page.0 & FIRST != 0 {
                self.open_stream()?;
                return errors::reset_error();
            }
            if self.2.page.2 == self.1.id {
                self.read_packets()?;
            }
        }
        Ok(self.2.packets.pop_front())
    }

    fn seek(&mut self, _: SeekMode, to: SeekTo) -> Result<SeekedTo> {
        let (SeekTo::Timestamp { ts, track_id }, false) = (to, self.2.bytes.is_empty()) else {
            return errors::seek_error(SeekErrorKind::Unseekable);
        };
        let (first, want) = (self.1.start_ts.get(), ts.get());
        if want < first || self.1.num_frames.is_some_and(|n| want > n as i64) {
            return errors::seek_error(SeekErrorKind::OutOfRange);
        }
        let target = match self.2.timing {
            Timing::Vorbis(sizes, ..) => want - sizes[1] / 2,
            _ => want,
        };
        let n = self.1.num_frames;
        let (from, to) = n.map_or((0.0, 0.0), |n| (first as f64, n as f64));
        let (low, high) = ((self.2.bytes.start, from), (self.2.bytes.end, to));
        let found = seek_range(low, high, target as f64, 2 * MAX_PAGE, |at, scan| {
            let accept = |p: &Page| p.2 == track_id && (scan || p.1 != -1);
            Ok(self.seek_page(at, accept, true)?.then(|| {
                let (mut last, p, t) = (None, &self.2.page, self.2.timing);
                let packets = p.packets(p.0 & CONTINUED != 0);
                let samples: i64 = packets.map(|pkt| t.samples(pkt, &mut last).0).sum();
                let end = p.1.saturating_sub(self.2.zero.unwrap_or(0));
                (end.saturating_sub(samples).max(first) as f64, end as f64)
            }))
        })?;
        if found.1.is_some() {
            self.reset();
            self.read_packets()?;
            while let Some(packet) = self.next_packet()? {
                if packet.pts.saturating_add(packet.dur).get() >= target {
                    let actual_ts = packet.pts;
                    self.2.packets.push_front(packet);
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

fn le32(bytes: &[u8], at: usize) -> u32 {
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
        let (short, long, rate) = (head[28] & 15, head[28] >> 4, le32(head, 12));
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
        let matches = |h: &[u8]| h[4] == 0 && le32(h, 14) == serial;
        let (at, head) = next_head(reader)?;
        let mut laces = [0; 255];
        let laces = &mut laces[..usize::from(head[26])];
        reader.read_buf_exact(laces)?;
        let full = !laces.is_empty() && laces.iter().all(|&n| n == 255);
        ok(at == start && matches(&head) && head[5] == 0 && full)?;
        ok(reader.read_u64()? == u64::from_le_bytes(*b"OpusTags"))?;
        let (page_len, vendor) = (laces.len() as u64 * 255, u64::from(reader.read_u32()?));
        let (mut tags_len, mut next) = (16 + vendor, 0);
        ok(tags_len <= page_len)?;
        reader.ignore_bytes(vendor)?;
        let mut count = reader.read_u32()?;
        while count > 0 && tags_len + 4 <= page_len {
            reader.ignore_bytes(next)?;
            next = u64::from(reader.read_u32()?);
            (count, tags_len) = (count - 1, tags_len + 4 + next);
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
        let seq = le32(&head, 18).wrapping_add((tags_len / page_len) as u32 + 1);
        ok(matches(&first) && first[5] & !LAST == 0 && le32(&first, 18) == seq)?;
        Ok(audio)
    })(reader);
    let audio = match res {
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => None,
        res => Some(res?),
    };
    go_to(reader, audio.unwrap_or(start))?;
    Ok(audio.is_some())
}
