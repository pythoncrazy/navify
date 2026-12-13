// Symphonia
// Copyright (c) 2019-2026 The Project Symphonia Developers.
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use symphonia_core::audio::{Audio, AudioBuffer};
use symphonia_core::checksum::Md5;
use symphonia_core::io::Monitor;

/// `Validator` computes the MD5 checksum of an audio stream taking into account the peculiarities
/// of FLAC's MD5 validation scheme.
#[derive(Default)]
pub struct Validator {
    state: Md5,
    buf: Vec<u8>,
}

impl Validator {
    /// Processes the audio buffer and updates the state of the validator.
    pub fn update(&mut self, buf: &AudioBuffer<i32>, bps: u32) {
        // The MD5 checksum is calculated on a buffer containing interleaved audio samples of the
        // correct sample width, rounded up to the nearest byte. Since the audio buffer is planar,
        // the samples must be interlaced and converted to a little-endian byte buffer.
        let width = bps.div_ceil(8) as usize;
        if width == 0 {
            return;
        }
        let channels = buf.spec().channels().count();
        let len = channels * buf.frames() * width;
        if self.buf.len() < len {
            self.buf.resize(len, 0);
        }
        let bytes = &mut self.buf[..len];
        for ch in 0..channels {
            let samples = buf.plane(ch).expect("channel in the audio buffer");
            let out = bytes.chunks_exact_mut(width).skip(ch).step_by(channels);
            for (dst, sample) in out.zip(samples) {
                dst.copy_from_slice(&sample.to_le_bytes()[..width]);
            }
        }
        self.state.process_buf_bytes(bytes);
    }

    /// Get the checksum.
    pub fn md5(&mut self) -> [u8; 16] {
        self.state.md5()
    }
}
