use super::*;
use std::io::{Cursor, Read, Result as IoResult};

use symphonia::core::errors::Error;
use symphonia::core::io::{
    BitReaderLtr, MediaSourceStream, ReadBitsLtr, ReadBytes, ReadOnlySource,
};
use symphonia::default::formats::FlacReader;

const NEAR: u64 = 262_144;
const SEEK_TABLE: u8 = 3;
const LAST_BLOCK: u8 = 128;
const LEFT_SIDE: u8 = 8;
const SIDE_RIGHT: u8 = 9;
const MID_SIDE: u8 = 10;

pub struct Flac {
    http: Http,
    head: Vec<u8>,
    pub points: Vec<(u64, f64)>,
}

impl Flac {
    pub fn new(http: Http, demux: Box<dyn FormatReader>) -> Option<Flac> {
        let track = demux.tracks().first()?;
        let params = track.codec_params.as_ref()?.audio()?;
        let info = params.extra_data.as_deref()?;
        let head = [b"fLaC\x80\0\0\x22".as_slice(), info].concat();
        let frames = track.num_frames.unwrap_or(0) as f64;
        let start = demux.into_inner().pos();
        let mut points = vec![(start, 0.0)];
        let buffer = http.net.buffer();
        let end = buffer.len?;
        let mut rest = buffer.data.strip_prefix(b"fLaC").unwrap_or_default();
        while let Some((&[kind, a, b, c], blocks)) = rest.split_first_chunk::<4>() {
            let size = u32::from_be_bytes([0, a, b, c]) as usize;
            let (block, blocks) = blocks.split_at_checked(size).unwrap_or_default();
            if kind & !LAST_BLOCK == SEEK_TABLE {
                for point in block.as_chunks::<18>().0 {
                    let numbers = point.as_chunks::<8>().0;
                    let [frame, offset] = [numbers[0], numbers[1]].map(u64::from_be_bytes);
                    let (byte, frame) = (start.saturating_add(offset), frame as f64);
                    let last = points[points.len() - 1];
                    if byte > last.0 && byte < end && frame > last.1 {
                        points.push((byte, frame));
                    }
                }
            }
            rest = if kind & LAST_BLOCK == 0 { blocks } else { &[] };
        }
        points.push((end, frames));
        drop(buffer);
        Some(Flac { http, head, points })
    }

    pub fn open(&self, pos: u64) -> Result<Box<dyn FormatReader>, Error> {
        let mut http = self.http.clone();
        http.pos = pos;
        let source = ReadOnlySource::new(Cursor::new(self.head.clone()).chain(http));
        let stream = MediaSourceStream::new(Box::new(source), Default::default());
        Ok(Box::new(FlacReader::try_new(stream, Default::default())?))
    }

    pub fn seek(&self, target: f64) -> Result<(Box<dyn FormatReader>, f64), Error> {
        let inner = &self.points[1..self.points.len() - 1];
        let next = 1 + inner.partition_point(|p| p.1 <= target);
        let (low, (end, frames)) = (self.points[next - 1], self.points[next]);
        let probe = |pos, _| match self.open(pos).and_then(|mut demux| demux.next_packet()) {
            Ok(packet) => Ok(packet.map(|p| (p.pts.get() as f64, p.pts.get() as f64))),
            Err(Error::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => Ok(None),
            Err(e) => Err(e),
        };
        let (pos, at) = seek_range(low, (end, frames.max(target + 1.0)), target, NEAR, probe)?;
        Ok((self.open(pos)?, at.unwrap_or(target)))
    }
}

pub fn decode_wide(packet: &[u8]) -> Option<Vec<[f32; 2]>> {
    let layout = packet.get(3)? >> 4;
    let (frames, mut head) = frame_samples(packet)?;
    head += match packet[2] & 15 {
        12 => 1,
        13 | 14 => 2,
        _ => 0,
    };
    let mut bits = BitReaderLtr::new(packet.get(head + 1..)?);
    let mut channel = |is_side| wide_channel(&mut bits, 32 + u32::from(is_side), frames).ok();
    let first = channel(layout == SIDE_RIGHT)?;
    let second = channel(matches!(layout, LEFT_SIDE | MID_SIDE))?;
    let stereo = first.into_iter().zip(second).map(|(a, b)| {
        let pair = match layout {
            LEFT_SIDE => [a, a - b],
            SIDE_RIGHT => [a + b, b],
            MID_SIDE => [a - (b >> 1) + b, a - (b >> 1)],
            _ => [a, b],
        };
        pair.map(|v| (v as f64 / f64::from(1u32 << 31)) as f32)
    });
    Some(stereo.collect())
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

fn wide_channel(bits: &mut BitReaderLtr<'_>, width: u32, frames: usize) -> IoResult<Vec<i64>> {
    let check = |ok: bool| ok.then_some(()).ok_or(ErrorKind::InvalidData);
    let kind = bits.read_bits_leq32(7)?;
    let wasted = match bits.read_bool()? {
        true => bits.read_unary_zeros()? + 1,
        false => 0,
    };
    let width = width.checked_sub(wasted).filter(|&w| w > 0);
    let width = width.ok_or(ErrorKind::InvalidData)?;
    let read = |b: &mut BitReaderLtr<'_>, n, w| -> IoResult<Vec<i64>> {
        (0..n).map(|_| b.read_bits_leq64_signed(w)).collect()
    };
    let (mut out, pred) = match kind {
        0 => {
            check(frames > 0)?;
            (vec![bits.read_bits_leq64_signed(width)?; frames], None)
        }
        1 => (read(bits, frames, width)?, None),
        8..=12 => {
            let order = (kind - 8) as usize;
            check(order <= frames)?;
            let fixed: [&[i64]; 5] = [&[], &[1], &[2, -1], &[3, -3, 1], &[4, -6, 4, -1]];
            (read(bits, order, width)?, Some((fixed[order].to_vec(), 0)))
        }
        32..=63 => {
            let order = (kind - 31) as usize;
            check(order <= frames)?;
            let out = read(bits, order, width)?;
            let prec = bits.read_bits_leq32(4)? + 1;
            let shift = bits.read_bits_leq32_signed(5)?;
            check(prec <= 15 && shift >= 0)?;
            (out, Some((read(bits, order, prec)?, shift as u32)))
        }
        _ => return Err(ErrorKind::InvalidData.into()),
    };
    if let Some((weights, shift)) = pred {
        let method = bits.read_bits_leq32(2)?;
        let parts = 1usize << bits.read_bits_leq32(4)?;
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
                        let high = u64::from(bits.read_unary_zeros()?);
                        let low = (rice > 0).then(|| bits.read_bits_leq64(rice)).transpose()?;
                        let word = high.checked_shl(rice).ok_or(ErrorKind::InvalidData)?
                            | low.unwrap_or(0);
                        (word >> 1) as i64 ^ -((word & 1) as i64)
                    }
                };
                let guess = out
                    .iter()
                    .rev()
                    .zip(&weights)
                    .try_fold(0i64, |acc, (&s, &w)| s.checked_mul(w)?.checked_add(acc));
                let sample = guess.and_then(|g| (g >> shift).checked_add(rest));
                let sample = sample.ok_or(ErrorKind::InvalidData)?;
                check(sample.unsigned_abs() >> width == 0)?;
                out.push(sample);
            }
        }
    }
    check(out.len() == frames)?;
    out.iter_mut().for_each(|sample| *sample <<= wasted);
    Ok(out)
}
