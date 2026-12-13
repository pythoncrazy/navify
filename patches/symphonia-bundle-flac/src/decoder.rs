// Symphonia
// Copyright (c) 2019-2026 The Project Symphonia Developers.
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::cmp;

use symphonia_common::xiph::audio::flac::StreamInfo;
use symphonia_core::audio::{
    AsGenericAudioBufferRef, Audio, AudioBuffer, AudioMut, AudioSpec, GenericAudioBufferRef,
};
use symphonia_core::codecs::CodecInfo;
use symphonia_core::codecs::audio::well_known::CODEC_ID_FLAC;
use symphonia_core::codecs::audio::{AudioCodecParameters, AudioDecoderOptions};
use symphonia_core::codecs::audio::{AudioDecoder, FinalizeResult, VerificationCheck};
use symphonia_core::codecs::registry::{RegisterableAudioDecoder, SupportedAudioCodec};
use symphonia_core::errors::{Error, Result, decode_error, unsupported_error};
use symphonia_core::io::{BitReaderLtr, BufReader, ReadBitsLtr};
use symphonia_core::packet::PacketRef;
use symphonia_core::support_audio_codec;

use log::{debug, warn};

use super::frame::ChannelAssignment::*;
use super::frame::*;
use super::validate::Validator;

trait Sample: Copy + From<i32> + Into<i64> {
    fn read(bs: &mut impl ReadBitsLtr, width: u32) -> std::io::Result<Self>;
    fn narrow(n: i64) -> Self;
}

impl Sample for i32 {
    fn read(bs: &mut impl ReadBitsLtr, width: u32) -> std::io::Result<Self> {
        bs.read_bits_leq32_signed(width)
    }
    fn narrow(n: i64) -> Self {
        n as i32
    }
}

impl Sample for i64 {
    fn read(bs: &mut impl ReadBitsLtr, width: u32) -> std::io::Result<Self> {
        bs.read_bits_leq64_signed(width)
    }
    fn narrow(n: i64) -> Self {
        (n << 31) >> 31
    }
}

fn mid_side(mid: i32, side: i64) -> (i32, i32) {
    let right = mid.wrapping_sub((side >> 1) as i32);
    (right.wrapping_add(side as i32), right)
}

/// Free Lossless Audio Codec (FLAC) decoder.
pub struct FlacDecoder {
    params: AudioCodecParameters,
    is_validating: bool,
    validator: Validator,
    buf: AudioBuffer<i32>,
    side: Vec<i64>,
}

impl FlacDecoder {
    pub fn try_new(params: &AudioCodecParameters, options: &AudioDecoderOptions) -> Result<Self> {
        // This decoder only supports FLAC.
        if params.codec != CODEC_ID_FLAC {
            return unsupported_error("flac: invalid codec");
        }

        // Obtain the extra data.
        let extra_data = match params.extra_data.as_ref() {
            Some(buf) => buf,
            _ => return unsupported_error("flac: missing extra data"),
        };

        // Read the stream information block.
        let info = StreamInfo::read(&mut BufReader::new(extra_data))?;

        // Clone the codec parameters so that the parameters can be supplemented and/or amended.
        let mut params = params.clone();

        // Amend the provided codec parameters with information from the stream information block.
        params
            .with_sample_rate(info.sample_rate)
            .with_bits_per_sample(info.bits_per_sample)
            .with_max_frames_per_packet(u64::from(info.block_len_max))
            .with_channels(info.channels.clone());

        if let Some(md5) = info.md5 {
            params.with_verification_code(VerificationCheck::Md5(md5));
        }

        let spec = AudioSpec::new(info.sample_rate, info.channels.clone());
        let buf = AudioBuffer::new(spec, usize::from(info.block_len_max));

        Ok(FlacDecoder {
            params,
            is_validating: options.verify,
            validator: Default::default(),
            buf,
            side: Vec::new(),
        })
    }

    fn decode_inner(&mut self, packet: &PacketRef<'_>) -> Result<()> {
        let mut reader = packet.as_buf_reader();

        // Synchronize to a frame and get the synchronization code.
        let sync = sync_frame(&mut reader)?;

        let header = read_frame_header(&mut reader, sync)?;

        // Use the bits per sample and sample rate as stated in the frame header, falling back to
        // the stream information if provided. If neither are available, return an error.
        let Some(bits_per_sample @ 1..=32) = header.bits_per_sample.or(self.params.bits_per_sample)
        else {
            return decode_error("flac: invalid bit width");
        };

        // Reserve a writeable chunk in the buffer equal to the number of samples in the block.
        if usize::from(header.block_num_samples) > self.buf.capacity() {
            return decode_error("flac: allocation would overflow buffer");
        }
        self.buf.clear();
        self.buf.render_uninit(Some(header.block_num_samples as usize));

        // Sub-frames don't have any byte-aligned content, so use a BitReader.
        let mut bs = BitReaderLtr::new(reader.read_buf_bytes_available_ref());

        // Read each subframe based on the channel assignment into a planar buffer.
        let channels = self.buf.spec().channels().count();
        let bad = Error::DecodeError("flac: unexpected channel assignment");
        match header.channel_assignment {
            Independant(n) if n as usize == channels => {
                for i in 0..channels {
                    read_subframe(
                        &mut bs,
                        bits_per_sample,
                        self.buf.plane_mut(i).expect("channel in the audio buffer"),
                    )?;
                }
            }
            Independant(_) => return Err(bad),
            // For Left/Side, Mid/Side, and Right/Side channel configurations, the Side
            // (Difference) channel requires an extra bit per sample. For 32-bit streams the
            // difference needs 33 bits, so it is decoded into a wide scratch buffer.
            mode if channels == 2 && bits_per_sample == 32 => {
                let (a, b) = self.buf.plane_pair_mut(0, 1).expect("two channels");
                self.side.resize(a.len(), 0);
                if matches!(mode, RightSide) {
                    read_subframe(&mut bs, 33, &mut self.side)?;
                    read_subframe(&mut bs, 32, b)?;
                }
                else {
                    read_subframe(&mut bs, 32, a)?;
                    read_subframe(&mut bs, 33, &mut self.side)?;
                }
                for ((l, r), &s) in a.iter_mut().zip(b).zip(&self.side) {
                    match mode {
                        LeftSide => *r = l.wrapping_sub(s as i32),
                        RightSide => *l = r.wrapping_add(s as i32),
                        MidSide => (*l, *r) = mid_side(*l, s),
                        Independant(_) => unreachable!(),
                    }
                }
            }
            mode if channels == 2 => {
                let (a, b) = self.buf.plane_pair_mut(0, 1).expect("two channels");
                let right = matches!(mode, RightSide);
                read_subframe(&mut bs, bits_per_sample + u32::from(right), a)?;
                read_subframe(&mut bs, bits_per_sample + u32::from(!right), b)?;
                match mode {
                    LeftSide => a.iter().zip(b).for_each(|(l, s)| *s = l.wrapping_sub(*s)),
                    RightSide => a.iter_mut().zip(b).for_each(|(s, r)| *s = s.wrapping_add(*r)),
                    MidSide => {
                        for (m, s) in a.iter_mut().zip(b) {
                            (*m, *s) = mid_side(*m, i64::from(*s));
                        }
                    }
                    Independant(_) => unreachable!(),
                }
            }
            _ => return Err(bad),
        }

        // Feed the validator if validation is enabled.
        if self.is_validating {
            self.validator.update(&self.buf, bits_per_sample);
        }

        // The decoder uses a 32bit sample format as a common denominator, but that doesn't mean
        // the encoded audio samples are actually 32bit. Shift all samples in the output buffer
        // so that regardless the encoded bits/sample, the output is always 32bits/sample.
        if bits_per_sample < 32 {
            let shift = 32 - bits_per_sample;
            self.buf.apply(|sample| sample << shift);
        }

        Ok(())
    }
}

impl AudioDecoder for FlacDecoder {
    fn codec_info(&self) -> &CodecInfo {
        // Only one codec is supported.
        &Self::supported_codecs().first().expect("at least one codec registered").info
    }

    fn reset(&mut self) {
        // No state is stored between packets, therefore do nothing.
    }

    fn codec_params(&self) -> &AudioCodecParameters {
        &self.params
    }

    fn decode_ref(&mut self, packet: &PacketRef<'_>) -> Result<GenericAudioBufferRef<'_>> {
        if let Err(e) = self.decode_inner(packet) {
            self.buf.clear();
            Err(e)
        }
        else {
            Ok(self.buf.as_generic_audio_buffer_ref())
        }
    }

    fn finalize(&mut self) -> FinalizeResult {
        let mut result: FinalizeResult = Default::default();

        // If verifying...
        if self.is_validating {
            // Try to get the expected MD5 checksum and compare it against the decoded checksum.
            if let Some(VerificationCheck::Md5(expected)) = self.params.verification_check {
                let decoded = self.validator.md5();

                debug!("verification: expected md5 = {expected:02x?}, decoded md5 = {decoded:02x?}");

                result.verify_ok = Some(decoded == expected)
            }
            else {
                warn!("verification requested but the expected md5 checksum was not provided");
            }
        }

        result
    }

    fn last_decoded(&self) -> GenericAudioBufferRef<'_> {
        self.buf.as_generic_audio_buffer_ref()
    }
}

impl RegisterableAudioDecoder for FlacDecoder {
    fn try_registry_new(
        params: &AudioCodecParameters,
        opts: &AudioDecoderOptions,
    ) -> Result<Box<dyn AudioDecoder>>
    where
        Self: Sized,
    {
        Ok(Box::new(FlacDecoder::try_new(params, opts)?))
    }

    fn supported_codecs() -> &'static [SupportedAudioCodec] {
        &[support_audio_codec!(CODEC_ID_FLAC, "flac", "Free Lossless Audio Codec")]
    }
}

fn read_subframe<S: Sample>(
    bs: &mut impl ReadBitsLtr,
    frame_bps: u32,
    buf: &mut [S],
) -> Result<()> {
    // First sub-frame bit must always 0.
    if bs.read_bool()? {
        return decode_error("flac: subframe padding is not 0");
    }

    // Next 6 bits designate the sub-frame type.
    let kind = bs.read_bits_leq32(6)?;

    // Bit 7 of the sub-frame header designates if there are any dropped (wasted in FLAC terms)
    // bits per sample in the audio sub-block. If the bit is set, unary decode the number of
    // dropped bits per sample. The decoder shifts left all samples by the number of dropped bits
    // after decoding the sub-frame.
    let dropped = if bs.read_bool()? { bs.read_unary_zeros()?.saturating_add(1) } else { 0 };
    if dropped >= frame_bps {
        return decode_error("flac: invalid wasted bits");
    }
    let bps = frame_bps - dropped;

    match kind {
        0 => buf.fill(S::read(bs, bps)?),
        1 => decode_verbatim(bs, bps, buf)?,
        8..=12 => {
            let order = (kind - 8) as usize;
            let Some(warm) = buf.get_mut(..order) else {
                return decode_error("flac: predictor order exceeds block size");
            };
            decode_verbatim(bs, bps, warm)?;
            decode_residual(bs, order as u32, buf)?;
            match order {
                0 => (),
                1 => {
                    for i in 1..buf.len() {
                        buf[i] = S::narrow(buf[i].into() + buf[i - 1].into());
                    }
                }
                2 => lpc_predict(2, &[-1, 2], 0, buf),
                3 => lpc_predict(3, &[1, -3, 3], 0, buf),
                4 => lpc_predict(4, &[-1, 4, -6, 4], 0, buf),
                _ => unreachable!(),
            }
        }
        32..=63 => decode_linear(bs, bps, kind - 31, buf)?,
        _ => return decode_error("flac: reserved subframe type"),
    }

    if dropped > 0 {
        buf.iter_mut().for_each(|s| *s = S::narrow((*s).into() << dropped));
    }

    Ok(())
}

fn decode_verbatim<S: Sample>(bs: &mut impl ReadBitsLtr, bps: u32, buf: &mut [S]) -> Result<()> {
    for sample in buf {
        *sample = S::read(bs, bps)?;
    }
    Ok(())
}

fn decode_linear<S: Sample>(
    bs: &mut impl ReadBitsLtr,
    bps: u32,
    order: u32,
    buf: &mut [S],
) -> Result<()> {
    if order as usize > buf.len() {
        return decode_error("flac: predictor order is greater than the block size");
    }

    // The order of the Linear Predictor should be between 1 and 32.
    debug_assert!(order > 0 && order <= 32);

    // The first `order` samples are encoded verbatim to warm-up the LPC decoder.
    decode_verbatim(bs, bps, &mut buf[0..order as usize])?;

    // Quantized linear predictor (QLP) coefficients precision in bits (1-16).
    let qlp_precision = bs.read_bits_leq32(4)? + 1;

    if qlp_precision > 15 {
        return decode_error("flac: qlp precision set to reserved value");
    }

    // QLP coefficients bit shift [-16, 15].
    let qlp_coeff_shift = bs.read_bits_leq32_signed(5)?;

    if qlp_coeff_shift >= 0 {
        let mut qlp_coeffs = [0i32; 32];

        for c in qlp_coeffs.iter_mut().rev().take(order as usize) {
            *c = bs.read_bits_leq32_signed(qlp_precision)?;
        }

        decode_residual(bs, order, buf)?;

        // Helper function to dispatch to a predictor with a maximum order of N.
        #[inline(always)]
        fn lpc<const N: usize, S: Sample>(
            order: u32,
            coeffs: &[i32; 32],
            coeff_shift: i32,
            buf: &mut [S],
        ) {
            let coeffs_n = (&coeffs[32 - N..32]).try_into().expect("slice has exactly N elements");
            lpc_predict::<N, _>(order as usize, coeffs_n, coeff_shift as u32, buf);
        }

        // Pick the best length linear predictor to use based on the order. Most FLAC streams use
        // the subset format and have an order <= 12. Therefore, for orders <= 12, dispatch to
        // predictors that roughly match the order. If a predictor is too long for a given order,
        // then there will be wasted computations. On the other hand, it is not worth the code bloat
        // to specialize for every order <= 12.
        match order {
            0..=4 => lpc::<4, _>(order, &qlp_coeffs, qlp_coeff_shift, buf),
            5..=6 => lpc::<6, _>(order, &qlp_coeffs, qlp_coeff_shift, buf),
            7..=8 => lpc::<8, _>(order, &qlp_coeffs, qlp_coeff_shift, buf),
            9..=10 => lpc::<10, _>(order, &qlp_coeffs, qlp_coeff_shift, buf),
            11..=12 => lpc::<12, _>(order, &qlp_coeffs, qlp_coeff_shift, buf),
            _ => lpc::<32, _>(order, &qlp_coeffs, qlp_coeff_shift, buf),
        };
    }
    else {
        return unsupported_error("flac: lpc shifts less than 0 are not supported");
    }

    Ok(())
}

fn decode_residual<S: Sample>(
    bs: &mut impl ReadBitsLtr,
    n_prelude_samples: u32,
    buf: &mut [S],
) -> Result<()> {
    // The FLAC specification defines two residual coding methods: Rice and Rice2. The
    // only difference between the two is the bit width of the Rice parameter.
    let width = match bs.read_bits_leq32(2)? {
        0 => 4,
        1 => 5,
        _ => return decode_error("flac: reserved residual method"),
    };

    // The number of partitions is equal to 2^partition order, and all partitions have the same
    // number of samples. The first partition has n_prelude_samples warm-up samples less.
    let count = 1usize << bs.read_bits_leq32(4)?;
    let size = buf.len() / count;
    if size == 0 || size * count != buf.len() || n_prelude_samples as usize > size {
        return decode_error("flac: invalid residual partition size");
    }

    let mut skip = n_prelude_samples as usize;
    for part in buf.chunks_exact_mut(size) {
        decode_rice_partition(bs, width, &mut part[skip..])?;
        skip = 0;
    }

    Ok(())
}

fn decode_rice_partition<S: Sample>(
    bs: &mut impl ReadBitsLtr,
    param_bit_width: u32,
    buf: &mut [S],
) -> Result<()> {
    // Read the encoding parameter, generally the Rice parameter.
    let rice = bs.read_bits_leq32(param_bit_width)?;

    // If the Rice parameter is all 1s, then the residuals in this partition are not Rice encoded,
    // rather they are binary encoded with the stated bit width.
    if rice == (1 << param_bit_width) - 1 {
        let width = bs.read_bits_leq32(5)?;
        if width == 0 {
            buf.fill(S::from(0));
            return Ok(());
        }
        return decode_verbatim(bs, width, buf);
    }

    // Read each rice encoded residual and store in buffer.
    for sample in buf {
        let q = bs.read_unary_zeros()?;
        let r = bs.read_bits_leq32(rice)?;
        *sample = S::from(rice_signed_to_i32((q << rice) | r));
    }

    Ok(())
}

#[inline(always)]
fn rice_signed_to_i32(word: u32) -> i32 {
    // Input  => 0  1  2  3  4  5  6  7  8  9  10
    // Output => 0 -1  1 -2  2 -3  3 -4  4 -5   5
    ((word >> 1) as i32) ^ -((word & 1) as i32)
}

#[test]
fn verify_rice_signed_to_i32() {
    for (n, v) in [0, -1, 1, -2, 2, -3, 3, -4, 4, -5, 5].into_iter().enumerate() {
        assert_eq!(rice_signed_to_i32(n as u32), v);
    }

    assert_eq!(rice_signed_to_i32(u32::MAX), -2_147_483_648);
}

#[test]
fn subframe_width_and_stereo_rounding() {
    let mut samples = [1; 4];
    assert!(read_subframe(&mut BitReaderLtr::new(&[1, 0x80]), 1, &mut samples).is_err());
    decode_rice_partition(&mut BitReaderLtr::new(&[0xf0, 0]), 4, &mut samples)
        .expect("zero residuals");
    assert_eq!(samples, [0; 4]);
    let mut m = [1, -2, 0, i32::MAX];
    let mut s = [3, -3, -1, 0];
    for (x, y) in m.iter_mut().zip(&mut s) {
        (*x, *y) = mid_side(*x, i64::from(*y));
    }
    assert_eq!(m, [3, -3, 0, i32::MAX]);
    assert_eq!(s, [0, 0, 1, i32::MAX]);
}

#[test]
fn stereo_keeps_the_extra_bit() {
    let mut side = [0i64; 2];
    let data = [2, 0x7f, 0xff, 0xff, 0xff, 0xc0, 0, 0, 0, 0x40];
    read_subframe(&mut BitReaderLtr::new(&data), 33, &mut side).expect("33-bit differences");
    assert_eq!(side, [4294967295, -4294967295]);
    assert_eq!(mid_side(-1, side[0]), (i32::MAX, i32::MIN));
    assert_eq!(mid_side(-1, side[1]), (i32::MIN, i32::MAX));
}

/// Generalized Linear Predictive Coding (LPC) decoder. The exact number of coefficients given is
/// specified by `order`. Coefficients must be stored in reverse order in `coeffs` with the first
/// coefficient at index 31. Coefficients at indices less than 31 - `order` must be 0.
/// It is expected that the first `order` samples in `buf` are warm-up samples.
fn lpc_predict<const N: usize, S: Sample>(
    order: usize,
    coeffs: &[i32; N],
    coeff_shift: u32,
    buf: &mut [S],
) {
    // Order must be less than or equal to the number of coefficients.
    debug_assert!(order <= coeffs.len());

    // Order must be less than to equal to the number of samples the buffer can hold.
    debug_assert!(order <= buf.len());

    // The main, efficient, predictor loop needs N previous samples to run. Since order <= N,
    // calculate enough samples to reach N.
    let n_prefill = cmp::min(N, buf.len()) - order;

    for i in order..order + n_prefill {
        let predicted = coeffs[N - order..N]
            .iter()
            .zip(&buf[i - order..i])
            .map(|(&c, &sample)| i64::from(c) * Into::<i64>::into(sample))
            .sum::<i64>();

        buf[i] = S::narrow(buf[i].into() + (predicted >> coeff_shift));
    }

    // If the pre-fill operation filled the entire sample buffer, return immediately.
    if buf.len() <= N {
        return;
    }

    // Main predictor loop. Calculate each sample by applying what is essentially an IIR filter.
    for i in N..buf.len() {
        let predicted = coeffs
            .iter()
            .zip(&buf[i - N..i])
            .map(|(&c, &s)| i64::from(c) * Into::<i64>::into(s))
            .sum::<i64>();

        buf[i] = S::narrow(buf[i].into() + (predicted >> coeff_shift));
    }
}
