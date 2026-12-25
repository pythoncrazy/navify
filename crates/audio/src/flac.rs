use super::*;
use std::io::{Cursor, ErrorKind, Read, Result as IoResult};

use symphonia::core::errors::Error;
use symphonia::core::io::{
    BitReaderLtr, MediaSourceStream, ReadBitsLtr, ReadBytes, ReadOnlySource,
};
use symphonia::default::formats::FlacReader;

const NEAR: f64 = 262_144.0;
const BISECT_EVERY: u32 = 3;
const SEEK_TABLE: u8 = 3;
const LAST_BLOCK: u8 = 128;
const LEFT_SIDE: u8 = 8;
const SIDE_RIGHT: u8 = 9;
const MID_SIDE: u8 = 10;
const CONSTANT: u32 = 0;
const VERBATIM: u32 = 1;
const FIXED: u32 = 8;
const LPC: u32 = 32;

#[derive(Clone, Copy)]
pub struct Point {
    pub byte: u64,
    pub frame: f64,
}

pub struct Flac {
    http: Http,
    head: Vec<u8>,
    pub points: Vec<Point>,
}

impl Flac {
    pub fn new(http: Http, demux: Box<dyn FormatReader>) -> Option<Flac> {
        let track = demux.tracks().first()?;
        let params = track.codec_params.as_ref()?.audio()?;
        let info = params.extra_data.as_deref()?;
        let head = [b"fLaC\x80\0\0\x22".as_slice(), info].concat();
        let frames = track.num_frames.unwrap_or(0) as f64;
        let start = demux.into_inner().pos();
        let mut points = vec![Point {
            byte: start,
            frame: 0.0,
        }];
        let buffer = http.net.buffer();
        let end = buffer.len?;
        let mut rest = buffer.data.strip_prefix(b"fLaC").unwrap_or_default();
        while let Some((&[kind, size @ ..], blocks)) = rest.split_first_chunk::<4>() {
            let size = u32::from_be_bytes([0, size[0], size[1], size[2]]) as usize;
            let (block, blocks) = blocks.split_at_checked(size).unwrap_or_default();
            if kind & !LAST_BLOCK == SEEK_TABLE {
                for point in block.as_chunks::<18>().0 {
                    let numbers = point.as_chunks::<8>().0;
                    let [frame, offset] = [numbers[0], numbers[1]].map(u64::from_be_bytes);
                    let (byte, frame) = (start.saturating_add(offset), frame as f64);
                    let last = points[points.len() - 1];
                    if byte > last.byte && byte < end && frame > last.frame {
                        points.push(Point { byte, frame });
                    }
                }
            }
            rest = if kind & LAST_BLOCK == 0 { blocks } else { &[] };
        }
        points.push(Point {
            byte: end,
            frame: frames,
        });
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
        let next = 1 + inner.partition_point(|point| point.frame <= target);
        let (mut low, mut high) = (self.points[next - 1], self.points[next]);
        high.frame = high.frame.max(target + 1.0);
        let mut step = 0;
        loop {
            step += 1;
            let bytes = (high.byte - low.byte) as f64;
            let rate = bytes / (high.frame - low.frame);
            let ahead = match step % BISECT_EVERY {
                0 => bytes / 2.0,
                _ => (target - low.frame) * rate - NEAR / 4.0,
            };
            let pos = low.byte + ahead.max(0.0) as u64;
            let at = match self.open(pos).and_then(|mut demux| demux.next_packet()) {
                Ok(packet) => packet.map(|p| p.pts.get() as f64),
                Err(Error::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => None,
                Err(e) => return Err(e),
            };
            let near = |at: &f64| *at <= target && (target - at) * rate <= NEAR;
            if pos == low.byte || at.as_ref().is_some_and(near) {
                return Ok((self.open(pos)?, at.unwrap_or(target)));
            }
            let frame = at.unwrap_or(high.frame);
            match at {
                Some(at) if at <= target => low = Point { byte: pos, frame },
                _ => high = Point { byte: pos, frame },
            }
        }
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
    let kind = bits.read_bits_leq32(7)?;
    let wasted = if bits.read_bool()? {
        bits.read_unary_zeros()? + 1
    } else {
        0
    };
    let width = width
        .checked_sub(wasted)
        .filter(|&w| w > 0)
        .ok_or(ErrorKind::InvalidData)?;
    let order = match kind {
        CONSTANT => 1,
        VERBATIM => frames,
        FIXED..=12 => (kind - FIXED) as usize,
        LPC..=63 => (kind - LPC + 1) as usize,
        _ => return Err(ErrorKind::InvalidData.into()),
    };
    if order > frames {
        return Err(ErrorKind::InvalidData.into());
    }
    let read = |_| bits.read_bits_leq64_signed(width);
    let mut out: Vec<i64> = (0..order).map(read).collect::<IoResult<_>>()?;
    let (weights, shift) = match kind {
        LPC.. => {
            let precision = bits.read_bits_leq32(4)? + 1;
            if precision > 15 {
                return Err(ErrorKind::InvalidData.into());
            }
            let shift = bits.read_bits_leq32_signed(5)?;
            if shift < 0 {
                return Err(ErrorKind::InvalidData.into());
            }
            let read = |_| bits.read_bits_leq64_signed(precision);
            (
                (0..order).map(read).collect::<IoResult<Vec<_>>>()?,
                shift as u32,
            )
        }
        FIXED.. => {
            let fixed: [&[i64]; 5] = [&[], &[1], &[2, -1], &[3, -3, 1], &[4, -6, 4, -1]];
            (fixed[order].to_vec(), 0)
        }
        _ => (Vec::new(), 0),
    };
    if kind == CONSTANT {
        out.resize(frames, out[0]);
    } else if kind != VERBATIM {
        let method = bits.read_bits_leq32(2)?;
        if method > 1 {
            return Err(ErrorKind::InvalidData.into());
        }
        let parameter = 4 + method;
        let parts = 1usize << bits.read_bits_leq32(4)?;
        if !frames.is_multiple_of(parts) || frames / parts < order {
            return Err(ErrorKind::InvalidData.into());
        }
        for part in 1..=parts {
            let rice = bits.read_bits_leq32(parameter)?;
            let raw = (rice + 1 == 1 << parameter).then(|| bits.read_bits_leq32(5));
            let raw = raw.transpose()?;
            while out.len() < frames / parts * part {
                let rest = match raw {
                    Some(0) => 0,
                    Some(raw) => bits.read_bits_leq64_signed(raw)?,
                    None => {
                        let high = u64::from(bits.read_unary_zeros()?);
                        let low = if rice > 0 {
                            bits.read_bits_leq64(rice)?
                        } else {
                            0
                        };
                        let word = high.checked_shl(rice).ok_or(ErrorKind::InvalidData)? | low;
                        (word >> 1) as i64 ^ -((word & 1) as i64)
                    }
                };
                let guess = out
                    .iter()
                    .rev()
                    .zip(&weights)
                    .try_fold(0i64, |acc, (&sample, &weight)| {
                        sample.checked_mul(weight).and_then(|p| acc.checked_add(p))
                    })
                    .ok_or(ErrorKind::InvalidData)?;
                let sample = (guess >> shift)
                    .checked_add(rest)
                    .ok_or(ErrorKind::InvalidData)?;
                if sample.unsigned_abs() >> width != 0 {
                    return Err(ErrorKind::InvalidData.into());
                }
                out.push(sample);
            }
        }
    }
    if out.len() != frames {
        return Err(ErrorKind::InvalidData.into());
    }
    out.iter_mut().for_each(|sample| *sample <<= wasted);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::decode_wide;

    fn packet(head: &[u8], bits: &str) -> Vec<u8> {
        let padded = format!("{bits}{}", "0".repeat((8 - bits.len() % 8) % 8));
        let bytes = padded.as_bytes().chunks(8).map(|byte| {
            let byte = std::str::from_utf8(byte).expect("binary digits");
            u8::from_str_radix(byte, 2).expect("a byte")
        });
        head.iter().copied().chain(bytes).collect()
    }

    #[test]
    fn invalid_wide_flac_subframes_return_none_without_panicking() {
        let base = [0xff, 0xf8, 0x10, 0x10, 0, 0];
        let reserved_method = format!("00010010{:032b}110000100000001{:064b}", 0, 0);
        assert_eq!(decode_wide(&packet(&base, &reserved_method)), None);

        let negative_shift = format!("01000000{:032b}111011111{:015b}000000111100000", 0, 1);
        assert_eq!(decode_wide(&packet(&base, &negative_shift)), None);

        let high = i32::MAX;
        let overflow = format!(
            "01000000{high:032b}111000000{:015b}000000111100000",
            (1u16 << 14) - 1
        );
        assert_eq!(decode_wide(&packet(&base, &overflow)), None);

        let one_frame = [0xff, 0xf8, 0x60, 0x10, 0, 0, 0];
        let order_too_large = format!("00010100{:064b}", 0);
        assert_eq!(decode_wide(&packet(&one_frame, &order_too_large)), None);

        let three_frames = [0xff, 0xf8, 0x60, 0x10, 0, 2, 0];
        let bad_parts = format!("00010010{:032b}0000010000000000", 0);
        assert_eq!(decode_wide(&packet(&three_frames, &bad_parts)), None);
    }
}
