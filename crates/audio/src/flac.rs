use super::*;
use std::io::{Cursor, ErrorKind, Read};

use symphonia::core::errors::Error;
use symphonia::core::io::{
    BitReaderLtr, MediaSourceStream, ReadBitsLtr, ReadBytes, ReadOnlySource,
};
use symphonia::default::formats::FlacReader;

const NEAR: f64 = 262_144.0;

pub struct Flac {
    http: Http,
    head: Vec<u8>,
    points: Vec<(u64, f64)>,
}

impl Flac {
    pub fn new(http: Http, demux: Box<dyn FormatReader>) -> Option<Flac> {
        let track = demux.tracks().first()?;
        let info = track
            .codec_params
            .as_ref()?
            .audio()?
            .extra_data
            .as_deref()?;
        let head = [b"fLaC\x80\0\0\x22".as_slice(), info].concat();
        let frames = track.num_frames.unwrap_or(0) as f64;
        let start = demux.into_inner().pos();
        let mut points = vec![(start, 0.0)];
        let buffer = http.net.buffer();
        let end = buffer.len?;
        let mut rest = buffer.data.strip_prefix(b"fLaC").unwrap_or_default();
        while let Some((&[kind, size @ ..], blocks)) = rest.split_first_chunk::<4>() {
            let size = u32::from_be_bytes([0, size[0], size[1], size[2]]) as usize;
            let (block, blocks) = blocks.split_at_checked(size).unwrap_or_default();
            if kind & 127 == 3 {
                for point in block.as_chunks::<18>().0 {
                    let [sample, offset] = [0, 8].map(|at| {
                        u64::from_be_bytes(point[at..at + 8].try_into().expect("eight bytes"))
                    });
                    let (pos, last) = (start.saturating_add(offset), points[points.len() - 1]);
                    if pos > last.0 && pos < end && sample as f64 > last.1 {
                        points.push((pos, sample as f64));
                    }
                }
            }
            rest = if kind & 128 == 0 { blocks } else { &[] };
        }
        points.push((end, frames));
        drop(buffer);
        Some(Flac { http, head, points })
    }

    pub fn open(&self, pos: u64) -> Result<Box<dyn FormatReader>, Error> {
        let http = Http {
            pos,
            ..self.http.clone()
        };
        let source = ReadOnlySource::new(Cursor::new(self.head.clone()).chain(http));
        let stream = MediaSourceStream::new(Box::new(source), Default::default());
        Ok(Box::new(FlacReader::try_new(stream, Default::default())?))
    }

    pub fn start(&self) -> u64 {
        self.points[0].0
    }

    pub fn seek(&self, target: f64) -> Result<(Box<dyn FormatReader>, f64), Error> {
        let inner = &self.points[1..self.points.len() - 1];
        let next = 1 + inner.partition_point(|point| point.1 <= target);
        let (mut low, mut high) = (self.points[next - 1], self.points[next]);
        high.1 = high.1.max(target + 1.0);
        let mut step = 0;
        loop {
            step += 1;
            let bytes = (high.0 - low.0) as f64;
            let rate = bytes / (high.1 - low.1);
            let ahead = match step % 3 {
                0 => bytes / 2.0,
                _ => (target - low.1) * rate - NEAR / 4.0,
            };
            let pos = low.0 + ahead.max(0.0) as u64;
            let at = match self.open(pos).and_then(|mut demux| demux.next_packet()) {
                Ok(packet) => packet.map(|p| p.pts.get() as f64),
                Err(Error::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => None,
                Err(e) => return Err(e),
            };
            let near = |at: &f64| *at <= target && (target - at) * rate <= NEAR;
            if pos == low.0 || at.as_ref().is_some_and(near) {
                return Ok((self.open(pos)?, at.unwrap_or(target)));
            }
            match at {
                Some(at) if at <= target => low = (pos, at),
                at => high = (pos, at.unwrap_or(high.1)),
            }
        }
    }
}

pub fn decode_wide(packet: &[u8]) -> Option<Vec<[f32; 2]>> {
    let sides = packet.get(3)? >> 4;
    let (frames, mut head) = frame_samples(packet)?;
    head += match packet[2] & 15 {
        12 => 1,
        13 | 14 => 2,
        _ => 0,
    };
    let mut bits = BitReaderLtr::new(packet.get(head + 1..)?);
    let first = wide_channel(&mut bits, 32 + u32::from(sides == 9), frames).ok()??;
    let second =
        wide_channel(&mut bits, 32 + u32::from(matches!(sides, 8 | 10)), frames).ok()??;
    let stereo = first.into_iter().zip(second).map(|(a, b)| {
        let pair = match sides {
            8 => [a, a - b],
            9 => [a + b, b],
            10 => {
                let sum = a << 1 | b & 1;
                [(sum + b) >> 1, (sum - b) >> 1]
            }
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

fn wide_channel(
    bits: &mut BitReaderLtr<'_>,
    width: u32,
    frames: usize,
) -> std::io::Result<Option<Vec<i64>>> {
    let kind = bits.read_bits_leq32(7)?;
    let wasted = if bits.read_bool()? {
        bits.read_unary_zeros()? + 1
    } else {
        0
    };
    let Some(width) = width.checked_sub(wasted) else {
        return Ok(None);
    };
    let order = match kind {
        0 => {
            return Ok(Some(vec![
                bits.read_bits_leq64_signed(width)? << wasted;
                frames
            ]));
        }
        1 => frames,
        8..=12 => kind as usize - 8,
        32..=63 => kind as usize - 31,
        _ => return Ok(None),
    };
    if order > frames {
        return Ok(None);
    }
    let mut out = Vec::with_capacity(frames);
    for _ in 0..order {
        out.push(bits.read_bits_leq64_signed(width)?);
    }
    let (mut weights, mut shift) = (Vec::new(), 0);
    if kind >= 32 {
        let precision = bits.read_bits_leq32(4)? + 1;
        shift = bits.read_bits_leq32(5)?;
        for _ in 0..order {
            weights.push(bits.read_bits_leq64_signed(precision)?);
        }
    } else if kind >= 8 {
        let fixed: [&[i64]; 5] = [&[], &[1], &[2, -1], &[3, -3, 1], &[4, -6, 4, -1]];
        weights = fixed[order].to_vec();
    }
    if kind > 1 {
        let parameter = 4 + bits.read_bits_leq32(2)?;
        let parts = 1 << bits.read_bits_leq32(4)?;
        for part in 1..=parts {
            let rice = bits.read_bits_leq32(parameter)?;
            let raw = (rice + 1 == 1 << parameter)
                .then(|| bits.read_bits_leq32(5))
                .transpose()?;
            while out.len() < frames / parts * part {
                let rest = match raw {
                    Some(0) => 0,
                    Some(raw) => bits.read_bits_leq64_signed(raw)?,
                    None => {
                        let high = u64::from(bits.read_unary_zeros()?);
                        let word = high << rice | bits.read_bits_leq64(rice)?;
                        (word >> 1) as i64 ^ -((word & 1) as i64)
                    }
                };
                let past = out.iter().rev().zip(&weights);
                let guess: i64 = past.map(|(sample, weight)| sample * weight).sum();
                out.push((guess >> shift) + rest);
            }
        }
    }
    out.iter_mut().for_each(|sample| *sample <<= wasted);
    Ok((out.len() == frames).then_some(out))
}
