use super::*;
use std::io::{Cursor, Read, Result as IoResult};
use symphonia::core::{errors::Error, io::*};
use symphonia::default::formats::FlacReader;

const LAST_BLOCK: u8 = 128;
const LEFT_SIDE: u8 = 8;
const SIDE_RIGHT: u8 = 9;
const MID_SIDE: u8 = 10;

pub struct Flac(Http, Vec<u8>, pub Vec<(u64, f64)>);

impl Flac {
    pub fn new(http: Http, demux: Box<dyn FormatReader>) -> Option<Flac> {
        let track = demux.tracks().first()?;
        let params = track.codec_params.as_ref()?.audio()?;
        let info = params.extra_data.as_deref()?;
        let head = [b"fLaC\x80\0\0\x22".as_slice(), info].concat();
        let frames = track.num_frames.unwrap_or(0) as f64;
        let start = demux.into_inner().pos();
        let (mut points, buffer) = (vec![(start, 0.0)], http.net.buffer());
        let end = buffer.len?;
        let mut rest = buffer.data.strip_prefix(b"fLaC").unwrap_or_default();
        while let Some((&[kind, a, b, c], blocks)) = rest.split_first_chunk::<4>() {
            let size = u32::from_be_bytes([0, a, b, c]) as usize;
            let (block, blocks) = blocks.split_at_checked(size).unwrap_or_default();
            if kind & !LAST_BLOCK == 3 {
                for point in block.as_chunks::<18>().0 {
                    let numbers = point.as_chunks::<8>().0;
                    let [samples, offset] = [numbers[0], numbers[1]].map(u64::from_be_bytes);
                    let (byte, frame) = (start.saturating_add(offset), samples as f64);
                    let last = points[points.len() - 1];
                    if samples != u64::MAX && byte > last.0 && byte < end && frame > last.1 {
                        points.push((byte, frame));
                    }
                }
            }
            rest = if kind & LAST_BLOCK == 0 { blocks } else { &[] };
        }
        points.push((end, frames));
        drop(buffer);
        Some(Flac(http, head, points))
    }

    pub fn open(&self, pos: u64) -> Result<Box<dyn FormatReader>, Error> {
        let mut http = self.0.clone();
        http.pos = pos;
        let source = ReadOnlySource::new(Cursor::new(self.1.clone()).chain(http));
        let stream = MediaSourceStream::new(Box::new(source), Default::default());
        Ok(Box::new(FlacReader::try_new(stream, Default::default())?))
    }

    pub fn seek(&self, target: f64) -> Result<(Box<dyn FormatReader>, f64), Error> {
        let inner = &self.2[1..self.2.len() - 1];
        let next = 1 + inner.partition_point(|p| p.1 <= target);
        let (low, (end, frames)) = (self.2[next - 1], self.2[next]);
        let probe = |pos, _| match self.open(pos).and_then(|mut d| d.next_packet()) {
            Ok(p) => Ok(p.map(|p| (p.pts.get() as f64, p.pts.saturating_add(p.dur).get() as f64))),
            Err(Error::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => Ok(None),
            Err(e) => Err(e),
        };
        let (pos, at) = seek_range(low, (end, frames.max(target + 1.0)), target, 262_144, probe)?;
        Ok((self.open(pos)?, at.unwrap_or(target)))
    }
}

#[derive(Default)]
pub struct WideScratch {
    pub(crate) first: Vec<i64>,
    pub(crate) second: Vec<i64>,
}

impl WideScratch {
    pub fn decode_into(&mut self, packet: &[u8], pcm: &mut Vec<f32>) -> Option<()> {
        let layout = packet.get(3)? >> 4;
        let (frames, mut head) = frame_samples(packet)?;
        if matches!(packet[2] & 15, 12..=14) {
            head += 1 + usize::from(packet[2] & 15 > 12);
        }
        let mut bits = BitReaderLtr::new(packet.get(head + 1..)?);
        let first_width = 32 + u32::from(layout == SIDE_RIGHT);
        let second_width = 32 + u32::from(matches!(layout, LEFT_SIDE | MID_SIDE));
        wide_channel(&mut bits, first_width, frames, &mut self.first).ok()?;
        wide_channel(&mut bits, second_width, frames, &mut self.second).ok()?;
        pcm.reserve(frames * 2);
        let scale = 1.0 / f64::from(1u32 << 31);
        for (&a, &b) in self.first.iter().zip(&self.second) {
            let [l, r] = match layout {
                LEFT_SIDE => [a, a - b],
                SIDE_RIGHT => [a + b, b],
                MID_SIDE => [a - (b >> 1) + b, a - (b >> 1)],
                _ => [a, b],
            };
            pcm.push((l as f64 * scale) as f32);
            pcm.push((r as f64 * scale) as f32);
        }
        Some(())
    }
}

#[cfg(test)]
pub fn decode_wide(packet: &[u8]) -> Option<Vec<[f32; 2]>> {
    let mut pcm = Vec::new();
    WideScratch::default().decode_into(packet, &mut pcm)?;
    Some(pcm.as_chunks::<2>().0.to_vec())
}

pub fn frame_samples(packet: &[u8]) -> Option<(usize, usize)> {
    let at = 4 + packet.get(4)?.leading_ones().max(1) as usize;
    let byte = |i: usize| packet.get(at + i).map(|&b| usize::from(b));
    Some(match packet[2] >> 4 {
        1 => (192, at),
        n @ 2..=5 => (576 << (n - 2), at),
        6 => (byte(0)? + 1, at + 1),
        7 => ((byte(0)? << 8 | byte(1)?) + 1, at + 2),
        n => (256 << n.checked_sub(8)?, at),
    })
}

fn wide_channel(
    bits: &mut BitReaderLtr<'_>,
    width: u32,
    frames: usize,
    out: &mut Vec<i64>,
) -> IoResult<()> {
    out.clear();
    let check = |ok: bool| ok.then_some(()).ok_or(ErrorKind::InvalidData);
    let kind = bits.read_bits_leq32(7)?;
    let wasted = match bits.read_bool()? {
        true => bits.read_unary_zeros()? + 1,
        false => 0,
    };
    let width = width.checked_sub(wasted).filter(|&w| w > 0);
    let width = width.ok_or(ErrorKind::InvalidData)?;
    let mut weights = [0i64; 32];
    let pred = match kind {
        0 => {
            out.resize(frames, bits.read_bits_leq64_signed(width)?);
            None
        }
        1 => {
            out.reserve(frames);
            for _ in 0..frames {
                out.push(bits.read_bits_leq64_signed(width)?);
            }
            None
        }
        8..=12 => {
            let order = (kind - 8) as usize;
            check(order <= frames)?;
            out.reserve(frames);
            for _ in 0..order {
                out.push(bits.read_bits_leq64_signed(width)?);
            }
            let fixed: [&[i64]; 5] = [&[], &[1], &[2, -1], &[3, -3, 1], &[4, -6, 4, -1]];
            weights[..order].copy_from_slice(fixed[order]);
            Some((order, 0u32))
        }
        32..=63 => {
            let order = (kind - 31) as usize;
            check(order <= frames)?;
            out.reserve(frames);
            for _ in 0..order {
                out.push(bits.read_bits_leq64_signed(width)?);
            }
            let prec = bits.read_bits_leq32(4)? + 1;
            let shift = bits.read_bits_leq32_signed(5)?;
            check(prec <= 15 && shift >= 0)?;
            for w in &mut weights[..order] {
                *w = bits.read_bits_leq64_signed(prec)?;
            }
            Some((order, shift as u32))
        }
        _ => return Err(ErrorKind::InvalidData.into()),
    };
    if let Some((order, shift)) = pred {
        let weights = &weights[..order];
        let (method, parts) = (bits.read_bits_leq32(2)?, 1usize << bits.read_bits_leq32(4)?);
        check(method <= 1 && frames.is_multiple_of(parts) && frames / parts >= out.len())?;
        let param = 4 + method;
        for part in 1..=parts {
            let rice = bits.read_bits_leq32(param)?;
            let raw = (rice + 1 == 1 << param).then(|| bits.read_bits_leq32(5));
            let raw = raw.transpose()?;
            while out.len() < frames / parts * part {
                let rest = match raw {
                    Some(0) => 0,
                    Some(raw) => bits.read_bits_leq64_signed(raw)?,
                    None => {
                        let high = u64::from(bits.read_unary_zeros()?).checked_shl(rice);
                        let low = (rice > 0).then(|| bits.read_bits_leq64(rice)).transpose()?;
                        let word = high.ok_or(ErrorKind::InvalidData)? | low.unwrap_or(0);
                        (word >> 1) as i64 ^ -((word & 1) as i64)
                    }
                };
                let mut pairs = out.iter().rev().zip(weights);
                let guess =
                    pairs.try_fold(0i64, |acc, (&s, &w)| s.checked_mul(w)?.checked_add(acc));
                let sample = guess.and_then(|g| (g >> shift).checked_add(rest));
                let sample = sample.ok_or(ErrorKind::InvalidData)?;
                check(sample.unsigned_abs() >> width == 0)?;
                out.push(sample);
            }
        }
    }
    out.iter_mut().for_each(|sample| *sample <<= wasted);
    Ok(())
}
