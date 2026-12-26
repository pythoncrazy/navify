use super::*;
use rubato::{audioadapter_buffers::direct::InterleavedSlice, *};
use std::io::Read;
use symphonia::core::errors::{Error, SeekErrorKind};
use symphonia::core::formats::SeekMode::{Accurate, Coarse};
use symphonia::core::formats::{SeekTo, probe::Hint};
use symphonia::core::{io::MediaSourceStream, units::Time};

pub const CHUNK: usize = 512;

pub struct Source {
    pub track: Track,
    pub net: Arc<Net>,
    pub codec: Codec,
    pub duration: f64,
    demux: Box<dyn FormatReader>,
    flac: Option<Flac>,
    converter: Option<(Async<f32>, usize, f64)>,
    delay_secs: f64,
    has_end_trim: bool,
    level: f32,
    toc: Vec<u8>,
    base: f64,
    played: u64,
    skip: usize,
    skip_until: Option<f64>,
    eof: bool,
    pcm: (Vec<f32>, usize),
    converted: (Vec<f32>, usize),
}

impl Source {
    pub fn open(track: Track, io: &Io, at: f32, net: Arc<Net>) -> Result<Source, String> {
        let url = track.url.clone();
        let opened = Self::try_open(track, io, at, net.clone());
        opened.map_err(|e| match (net.buffer().error.clone(), e.downcast_ref()) {
            (Some(failed), _) => failed,
            (None, Some(Error::Unsupported(_))) => "Navify cannot play this audio format.".into(),
            _ => e.to_string().replace(&url, "<stream>"),
        })
    }

    fn try_open(mut track: Track, io: &Io, mut at: f32, net: Arc<Net>) -> Res<Source> {
        track.gain = clean_gain(track.gain);
        at = clean_secs(at);
        if track.transcoded && track.duration <= 0.0 {
            at = 0.0;
        }
        let past_end = track.transcoded && track.duration > 0.0 && at >= track.duration;
        let offset = if past_end { track.duration - 1.0 } else { at };
        let mut url: Url = track.url.parse().map_err(|_| "invalid stream url")?;
        if track.transcoded && offset >= 1.0 {
            url.query_pairs_mut()
                .append_pair("timeOffset", &(offset as u32).to_string());
        }
        let (http, n) = (io.1.clone(), net.clone());
        let remote = Remote { net: n, http, url };
        let response = wait(remote.connect(!track.transcoded))??;
        let no_ranges = net.buffer().len.is_none();
        if no_ranges && !track.transcoded && at >= 1.0 {
            drop(response);
            track.transcoded = true;
            return Source::try_open(track, io, at, net);
        }
        track.transcoded = no_ranges;
        let mut tasks = JoinSet::new();
        tasks.spawn(remote.clone().fetch(response));
        let mut http = Http {
            net: net.clone(),
            pos: 0,
            _tasks: Arc::default(),
        };
        let mut head = Vec::new();
        http.by_ref().take(64).read_to_end(&mut head)?;
        remote.fetch_tail(&head, &mut tasks);
        (http.pos, http._tasks) = (0, Arc::new(tasks));
        let stream = MediaSourceStream::new(Box::new(http.clone()), Default::default());
        let mut demux: Box<dyn FormatReader> = if head.starts_with(b"OggS") {
            Box::new(Ogg::new(stream)?)
        } else {
            let probe = symphonia::default::get_probe();
            probe.probe(&Hint::new(), stream, Default::default(), Default::default())?
        };
        let codec = Codec::new(&*demux)?;
        let (rate, format) = (codec.rate, demux.format_info().short_name);
        let base = if track.transcoded { f64::from(at) } else { 0.0 };
        let matroska = format == "matroska";
        let in_samples = TimeBase::try_from_recip(rate as u32) == Some(codec.time_base);
        let mp4_frames = codec.frames.filter(|_| format == "isomp4" && in_samples);
        let edit = mp4_frames.and_then(|n| mp4_edit(&net.buffer(), rate, n));
        let (delay, frames) =
            edit.map_or((codec.delay.into(), codec.frames), |(d, e)| (d, Some(e)));
        let duration = frames.map_or(f64::from(track.duration), |n| {
            base.trunc() + n.saturating_sub(delay) as f64 / rate
        });
        let toc = (format == "mp3" && duration > 0.0).then(|| {
            let data = &net.buffer().data;
            let tag = data.windows(116).find(|w| w.starts_with(b"Xing\0\0\0"))?;
            (tag[7] & 7 == 7).then(|| tag[16..].to_vec())
        });
        let mut flac = None;
        if format == "flac" && !no_ranges {
            let seeker = Flac::new(http, demux).ok_or("The FLAC file has a bad header.")?;
            demux = seeker.open(seeker.2[0].0)?;
            flac = Some(seeker);
        }
        let mut source = Source {
            level: track.gain,
            track,
            net,
            codec,
            demux,
            flac,
            duration,
            converter: None,
            delay_secs: if matroska { 0.0 } else { delay as f64 / rate },
            has_end_trim: edit.is_some(),
            toc: toc.flatten().unwrap_or_default(),
            base,
            played: 0,
            skip: delay as usize + (base.fract() * rate).round() as usize,
            skip_until: (matroska && delay == 0).then(|| base.fract()),
            eof: past_end,
            pcm: Default::default(),
            converted: Default::default(),
        };
        if !source.track.transcoded && at > 0.0 {
            source.seek(at)?;
        }
        Ok(source)
    }

    pub fn seek(&mut self, secs: f32) -> Res<()> {
        let secs = f64::from(clean_secs(secs));
        let (target, preroll) = (secs + self.delay_secs, self.codec.preroll);
        let loaded = {
            let buffer = self.net.buffer();
            let len = buffer.len.unwrap_or(0);
            let needed = (len as f64 * secs / self.duration) as u64;
            buffer.start == 0 && buffer.end() >= needed.saturating_add(256 << 10).min(len)
        };
        let mode = if loaded { Accurate } else { Coarse };
        let mut shift = 0.0;
        if !loaded && !self.toc.is_empty() {
            let entry = |i: usize| match self.toc.get(i) {
                Some(&b) => (f64::from(b) + if i == 0 { 0.0 } else { 0.5 }) / 256.0,
                None => 1.0,
            };
            let pct = ((target - preroll) / self.duration * 100.0).clamp(0.0, 99.99);
            let (i, part) = (pct as usize, pct.fract());
            shift = (entry(i) * (1.0 - part) + entry(i + 1) * part - pct / 100.0) * self.duration;
        }
        let (target, codec) = (target + shift, &self.codec);
        let matroska = self.demux.format_info().short_name == "matroska";
        let track = self.demux.tracks().iter().find(|t| t.id == codec.track_id);
        let first = track.ok_or("invalid track")?.start_ts;
        let mut pending_seek = matroska && self.skip_until.is_some();
        let mut seek_before = |back: f64| -> Result<f64, Error> {
            if replace(&mut pending_seek, matroska) {
                let _ = self.demux.next_packet();
            }
            if let Some(flac) = &self.flac {
                let at;
                (self.demux, at) = flac.seek((target * codec.rate).round())?;
                return Ok(at / codec.rate);
            }
            let time = Time::try_from_secs_f64((target - preroll - back).max(0.0));
            let ts = time.and_then(|time| codec.time_base.calc_timestamp(time));
            let ts = ts.ok_or(Error::SeekError(SeekErrorKind::OutOfRange))?;
            let (ts, track_id) = (ts.max(first), codec.track_id);
            let to = SeekTo::Timestamp { ts, track_id };
            Ok(codec.secs(self.demux.seek(mode, to)?.actual_ts))
        };
        let (mut base, mut past_end) = (secs, self.duration > 0.0 && secs >= self.duration);
        if !past_end {
            let late = |at: f64| matroska && at > target + 0.1;
            let mut found = seek_before(if matroska { 6.0 } else { 0.0 });
            if found.as_ref().map_or(matroska, |&at| late(at)) {
                found = seek_before(33.0);
            }
            self.skip_until = matroska.then_some(target);
            match found {
                Ok(at) if late(at) => Err("The seek went past its target.")?,
                Ok(at) => {
                    self.skip = ((target - at.max(0.0)) * codec.rate).round().max(0.0) as usize;
                    base = base.max(at - shift - self.delay_secs);
                }
                Err(Error::SeekError(SeekErrorKind::OutOfRange)) => past_end = true,
                Err(e) => Err(e)?,
            }
        }
        self.codec.reset();
        (self.base, self.played, self.eof, self.converter) = (base, 0, past_end, None);
        self.pcm.0.clear();
        self.converted.0.clear();
        (self.pcm.1, self.converted.1) = (0, 0);
        Ok(())
    }

    pub fn moved_to(mut self, io: &Io, secs: f32) -> Result<Source, String> {
        let live = self.net.buffer().len.is_none();
        if live && self.duration > 0.0 && f64::from(secs) >= self.duration {
            let end = self.duration as f32;
            return self.seek(end).map(|()| self).map_err(|e| e.to_string());
        }
        if !live && (self.seek(secs).is_ok() || stopped()) {
            return Ok(self);
        }
        let mut track = self.track.clone();
        track.transcoded = live;
        let source = Source::open(track, io, secs, Net::new(AHEAD));
        source.or_else(|e| if stopped() { Ok(self) } else { Err(e) })
    }

    pub fn pos(&self) -> f32 {
        (self.base + self.played as f64 / self.codec.rate) as f32
    }

    pub fn fill(&mut self, out: &mut [f32], out_rate: u32) -> Res<usize> {
        let ratio = f64::from(out_rate) / self.codec.rate;
        let converter = self.converter.as_ref();
        if ratio == 1.0 {
            self.converter = None;
        } else if converter.is_none_or(|c| c.0.resample_ratio() != ratio) {
            let sinc = SincInterpolationParameters::new(128, WindowFunction::Blackman2)
                .interpolation(SincInterpolationType::Linear);
            let resampler = Async::new_sinc(ratio, 1.0, &sinc, CHUNK, 2, FixedAsync::Output)?;
            let delay = resampler.output_delay();
            self.converter = Some((resampler, delay, 0.0));
        }
        let (mut filled, ramp) = (0, RAMP_PER_SECOND / out_rate as f32);
        while filled < out.len() {
            if self.converted.1 == self.converted.0.len() {
                let converter = self.converter.as_ref();
                let need = converter.map_or(CHUNK, |c| c.0.input_frames_next());
                self.decode(need * 2)?;
                let frames = (self.pcm.0.len() - self.pcm.1) / 2;
                if let Some((resampler, delay, owed)) = &mut self.converter
                    && (!self.eof || frames > 0 || *owed >= 1.0)
                {
                    let last = frames < need;
                    let indexing = last.then(|| Indexing::new().partial_len(frames));
                    self.converted.0.resize(CHUNK * 2, 0.0);
                    let (used, made) = resampler.process_into_buffer(
                        &InterleavedSlice::new(&self.pcm.0[self.pcm.1..], 2, frames)?,
                        &mut InterleavedSlice::new_mut(&mut self.converted.0, 2, CHUNK)?,
                        indexing.as_ref(),
                    )?;
                    let used = used.min(frames);
                    self.pcm.1 += used * 2;
                    self.played += used as u64;
                    *owed += used as f64 * resampler.resample_ratio();
                    let (drop, cap) = ((*delay).min(made), owed.round().max(0.0) as usize);
                    let keep = (made - drop).min(if last { cap } else { made });
                    (*delay, *owed) = (*delay - drop, *owed - keep as f64);
                    self.converted.0.truncate((drop + keep) * 2);
                    self.converted.1 = drop * 2;
                    continue;
                }
            }
            let (c, p) = (&mut self.converted, &mut self.pcm);
            let raw = c.1 == c.0.len();
            let (buf, at) = if raw { p } else { c };
            let n = (buf.len() - *at).min(out.len() - filled);
            if n == 0 {
                break;
            }
            let target = clean_gain(self.track.gain);
            let dst = &mut out[filled..filled + n];
            let src = &buf[*at..*at + n];
            if (target - self.level).abs() < 1e-6 {
                self.level = target;
                if (target - 1.0).abs() < 1e-6 {
                    dst.copy_from_slice(src);
                } else if target == 0.0 {
                    dst.fill(0.0);
                } else {
                    for (o, &s) in dst.iter_mut().zip(src) {
                        *o = s * target;
                    }
                }
            } else {
                for (out, frame) in dst
                    .as_chunks_mut::<2>()
                    .0
                    .iter_mut()
                    .zip(src.as_chunks::<2>().0)
                {
                    self.level += (target - self.level) * ramp;
                    *out = frame.map(|s| s * self.level);
                }
            }
            *at += n;
            if *at == buf.len() {
                buf.clear();
                *at = 0;
            }
            filled += n;
            self.played += if raw { n as u64 / 2 } else { 0 };
        }
        Ok(filled / 2)
    }

    fn decode(&mut self, need: usize) -> Res<()> {
        while !self.eof && self.pcm.0.len() - self.pcm.1 < need {
            if self.pcm.1 > 0 {
                self.pcm.0.drain(..take(&mut self.pcm.1));
            }
            let packet = match self.demux.next_packet() {
                Ok(Some(packet)) if packet.track_id == self.codec.track_id => packet,
                Ok(Some(_)) => continue,
                Ok(None) => break,
                Err(Error::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => break,
                Err(Error::ResetRequired) => {
                    let mut codec = Codec::new(&*self.demux)?;
                    if codec.rate != self.codec.rate {
                        Err("The stream changed its sample rate.")?
                    }
                    (self.skip, codec.preroll) = (codec.delay.into(), self.codec.preroll);
                    self.codec = codec;
                    continue;
                }
                Err(e) => Err(e)?,
            };
            if let Some(target) = self.skip_until {
                let skip = (target - self.codec.secs(packet.pts)) * self.codec.rate;
                self.skip = skip.round().max(0.0) as usize;
            }
            let before = self.pcm.0.len();
            match self.codec.decode(packet, &mut self.pcm.0) {
                Err(Error::DecodeError(_) | Error::IoError(_)) => continue,
                missing => self.skip = self.skip.saturating_sub(missing?),
            }
            let cut = self.skip.min((self.pcm.0.len() - before) / 2);
            self.pcm.0.drain(before..before + cut * 2);
            self.skip -= cut;
            self.skip_until = self.skip_until.filter(|_| self.pcm.0.len() == before);
            if self.has_end_trim {
                let left = (self.duration - self.base) * self.codec.rate - self.played as f64;
                let end = left.round().max(0.0) as usize * 2;
                if self.pcm.0.len() >= end {
                    self.pcm.0.truncate(end);
                    self.eof = true;
                }
            }
        }
        let avail = self.pcm.0.len() - self.pcm.1;
        self.eof |= avail < need;
        let end = self.base * self.codec.rate + self.played as f64 + avail as f64 / 2.0;
        let short = self.codec.frames.is_some_and(|n| end + 1.0 <= n as f64);
        if self.flac.is_some() && self.eof && short {
            Err("The audio file is not complete.")?
        }
        Ok(())
    }
}

pub fn seek_range(
    mut low: (u64, f64),
    mut high: (u64, f64),
    target: f64,
    near: u64,
    mut probe: impl FnMut(u64, bool) -> Result<Option<(f64, f64)>, Error>,
) -> Result<(u64, Option<f64>), Error> {
    let mut step = 0u32;
    loop {
        step += 1;
        let span = high.0.saturating_sub(low.0);
        let (scan, interp) = (span <= near, !step.is_multiple_of(3) && high.1 > low.1);
        let rate = span as f64 / (high.1 - low.1).max(1.0);
        let ahead = ((target - low.1) * rate - near as f64 / 4.0).max(0.0) as u64;
        let at = match (scan, interp) {
            (true, _) => low.0,
            (false, true) => low.0 + ahead.min(span - near / 2),
            (false, false) => low.0 + span / 2,
        };
        let close = |e| interp && (target - e) * rate < near as f64 / 2.0;
        match probe(at, scan)? {
            None if scan => return Ok((at, None)),
            None => high.0 = at,
            Some((s, e)) if scan || (target >= s && (target <= e || close(e))) => {
                return Ok((at, Some(s)));
            }
            Some((s, _)) if target < s => high = (at, s),
            Some((_, e)) => low = (at, e),
        }
    }
}

pub fn mp4_edit(buffer: &Buffer, rate: f64, frames: u64) -> Option<(u64, u64)> {
    let parts = [buffer.tail.as_deref().unwrap_or(&[]), &buffer.data];
    let find = |tag: &[u8], len| {
        parts
            .into_iter()
            .find_map(|d| d.windows(len).find(|w| w.starts_with(tag)))
    };
    let (delay, len) = if let Some(itunes) = find(b"iTunSMPB\0\0\0", 80) {
        let text = std::str::from_utf8(&itunes[itunes.iter().position(|&c| c == b' ')?..]).ok()?;
        let mut words = text.split_whitespace();
        let mut hex = || u64::from_str_radix(words.nth(1)?, 16).ok();
        hex().zip(hex())?
    } else {
        let num = |a: &[u8], i| u64::from(u32::from_be_bytes(a[i..i + 4].try_into().expect("4")));
        let edits = find(b"\0\0\0\x1celst\0\0\0\0\0\0\0\x01", 28)?;
        let movie = find(b"\0\0\0\x6cmvhd\0\0\0\0", 24)?;
        let (len, scale) = (num(edits, 16), num(movie, 20).max(1));
        (num(edits, 20), (len as f64 / scale as f64 * rate) as u64)
    };
    (len > 0 && delay < frames).then(|| (delay, frames.min(delay.saturating_add(len))))
}
