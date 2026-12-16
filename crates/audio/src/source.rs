use super::*;
use std::io::ErrorKind;

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::*;
use symphonia::core::errors::{Error, SeekErrorKind};
use symphonia::core::formats::{SeekMode, SeekTo, probe::Hint};
use symphonia::core::io::{MediaSource, MediaSourceStream, ReadBytes, SeekBuffered};
use symphonia::core::units::Time;

pub const CHUNK: usize = 512;

struct Converter {
    resampler: Async<f32>,
    delay: usize,
    owed: f64,
}

pub struct Source {
    pub track: Track,
    pub net: Arc<Net>,
    pub duration: f64,
    pub rate: f64,
    demux: Box<dyn FormatReader>,
    matroska: bool,
    track_id: u32,
    time_base: TimeBase,
    decoder: Box<dyn Decode>,
    converter: Option<Converter>,
    out_rate: u32,
    delay: f64,
    has_end_trim: bool,
    preroll: f64,
    toc: Vec<u8>,
    base: f64,
    played: u64,
    skip: usize,
    skip_until: Option<f64>,
    eof: bool,
    pcm: Vec<f32>,
    pcm_start: usize,
    converted: Vec<f32>,
}

impl Source {
    pub fn open(
        track: Track,
        io: &Io,
        out_rate: u32,
        at: f32,
        net: Arc<Net>,
    ) -> Result<Source, String> {
        let url = track.url.clone();
        Self::try_open(track, io, out_rate, at, net)
            .map_err(|e| e.to_string().replace(&url, "<stream>"))
    }

    fn try_open(mut track: Track, io: &Io, out_rate: u32, at: f32, net: Arc<Net>) -> Res<Source> {
        let (rt, http) = io;
        let at = match track.transcoded && track.duration <= 0.0 {
            true => 0.0,
            false => at,
        };
        let mut url: Url = track.url.parse().map_err(|_| "invalid stream url")?;
        if track.transcoded && at >= 1.0 {
            url.query_pairs_mut()
                .append_pair("timeOffset", &(at as u32).to_string());
        }
        let mut tasks = JoinSet::new();
        let response = connect(&net, http, &url, !track.transcoded, &mut tasks);
        let response = wait(rt, response)??;
        let no_ranges = net.buffer().len.is_none();
        if no_ranges && !track.transcoded {
            track.transcoded = true;
            if at >= 1.0 {
                drop(response);
                return Source::try_open(track, io, out_rate, at, net);
            }
        }
        net.buffer().probed = Some(Vec::new());
        tasks.spawn_on(fetch(net.clone(), http.clone(), url, response), rt);
        let demux = open_format(Http {
            net: net.clone(),
            pos: 0,
            _tasks: tasks,
        })?;
        let Codec {
            track_id,
            time_base,
            frames,
            rate,
            preroll,
            delay,
            decoder,
        } = Codec::new(&*demux)?;
        let base = if track.transcoded { f64::from(at) } else { 0.0 };
        let probed = net.buffer().probed.take();
        let format = demux.format_info().short_name;
        let matroska = format == "matroska";
        let in_samples = TimeBase::try_from_recip(rate as u32) == Some(time_base);
        let edit = probed
            .filter(|_| format == "isomp4" && in_samples)
            .and_then(|head| mp4_edit(&head, rate))
            .zip(frames)
            .filter(|((delay, len), frames)| *len > 0 && delay < frames)
            .map(|((delay, len), frames)| (delay, frames.min(delay + len)));
        let (delay, frames) = match edit {
            Some((delay, end)) => (delay, Some(end)),
            None => (delay.into(), frames),
        };
        let duration = match frames {
            Some(n) => base.trunc() + n.saturating_sub(delay) as f64 / rate,
            None => f64::from(track.duration),
        };
        let toc = match format == "mp3" && duration > 0.0 {
            true => xing_toc(&net.buffer().data).unwrap_or_default(),
            false => Vec::new(),
        };
        let mut source = Source {
            track,
            net,
            duration,
            rate,
            demux,
            matroska,
            track_id,
            time_base,
            decoder,
            converter: None,
            out_rate: if out_rate == 0 { rate as u32 } else { out_rate },
            delay: if matroska { 0.0 } else { delay as f64 / rate },
            has_end_trim: edit.is_some(),
            preroll,
            toc,
            base,
            played: 0,
            skip: delay as usize + (base.fract() * rate).round() as usize,
            skip_until: (matroska && delay == 0).then(|| base.fract()),
            eof: false,
            pcm: Vec::new(),
            pcm_start: 0,
            converted: Vec::new(),
        };
        if !source.track.transcoded && at > 0.0 {
            source.seek(at)?;
        }
        Ok(source)
    }

    pub fn seek(&mut self, secs: f32) -> Res<()> {
        let secs = f64::from(secs);
        let target = secs + self.delay;
        let loaded = {
            let buffer = self.net.buffer();
            let len = buffer.len.unwrap_or(0);
            let needed = (len as f64 * secs / self.duration) as u64;
            buffer.start == 0 && buffer.end() >= needed.saturating_add(256 << 10).min(len)
        };
        let (mode, shift) = match loaded {
            true => (SeekMode::Accurate, 0.0),
            false => (SeekMode::Coarse, self.toc_shift(target - self.preroll)),
        };
        let target = target + shift;
        let mut tracks = self.demux.tracks().iter();
        let track = tracks.find(|t| t.id == self.track_id);
        let first = track.ok_or("invalid track")?.start_ts;
        let mut seek_before = |back: f64| -> Result<f64, Error> {
            let time = Time::try_from_secs_f64((target - self.preroll - back).max(0.0));
            let ts = time
                .and_then(|time| self.time_base.calc_timestamp(time))
                .ok_or(Error::SeekError(SeekErrorKind::OutOfRange))?;
            let to = SeekTo::Timestamp {
                ts: ts.max(first),
                track_id: self.track_id,
            };
            let found = self.demux.seek(mode, to)?.actual_ts;
            Ok(self.time_base.calc_time_saturating(found).as_secs_f64())
        };
        let mut base = secs;
        let mut past_end = self.duration > 0.0 && secs >= self.duration;
        if !past_end {
            let late = |at: f64| self.matroska && at > target + 0.1;
            let mut found = seek_before(if self.matroska { 6.0 } else { 0.0 });
            if found.as_ref().is_ok_and(|at| late(*at)) {
                found = seek_before(33.0);
            }
            self.skip_until = self.matroska.then_some(target);
            match found {
                Ok(at) if late(at) => Err("The seek went past its target.")?,
                Ok(at) => {
                    self.skip = ((target - at.max(0.0)) * self.rate).round().max(0.0) as usize;
                    base = base.max(at - shift - self.delay);
                }
                Err(Error::SeekError(SeekErrorKind::OutOfRange)) => past_end = true,
                Err(e) => Err(e)?,
            }
        }
        self.decoder.reset()?;
        (self.base, self.played, self.eof) = (base, 0, past_end);
        (self.converter, self.pcm_start) = (None, 0);
        self.pcm.clear();
        self.converted.clear();
        Ok(())
    }

    fn toc_shift(&self, target: f64) -> f64 {
        if self.toc.is_empty() {
            return 0.0;
        }
        let half_step = |i: usize| if i == 0 { 0.0 } else { 0.5 };
        let part_of_file = |i: usize| {
            let byte = self.toc.get(i);
            byte.map_or(256.0, |b| f64::from(*b) + half_step(i)) / 256.0
        };
        let percent = (target / self.duration * 100.0).clamp(0.0, 99.99);
        let (i, part) = (percent as usize, percent.fract());
        let real = part_of_file(i) * (1.0 - part) + part_of_file(i + 1) * part;
        (real - percent / 100.0) * self.duration
    }

    pub fn moved_to(mut self, io: &Io, rate: u32, secs: f32) -> Result<Source, String> {
        let live = self.net.buffer().len.is_none();
        if live && self.duration > 0.0 && f64::from(secs) >= self.duration {
            let end = self.duration as f32;
            return self.seek(end).map(|()| self).map_err(|e| e.to_string());
        }
        if !live && (self.seek(secs).is_ok() || stopped()) {
            return Ok(self);
        }
        let track = Track {
            transcoded: live,
            ..self.track.clone()
        };
        Source::open(track, io, rate, secs, Net::new(AHEAD)).or_else(|e| match stopped() {
            true => Ok(self),
            false => Err(e),
        })
    }

    pub fn with_track(self, track: Track) -> Source {
        Source { track, ..self }
    }

    pub fn pos(&self) -> f32 {
        (self.base + self.played as f64 / self.rate) as f32
    }

    pub fn fill(&mut self, out: &mut [f32], out_rate: u32) -> Res<usize> {
        self.set_out_rate(out_rate)?;
        let mut filled = 0;
        while filled < out.len() {
            if self.converted.is_empty() {
                let need = match &self.converter {
                    Some(converter) => converter.resampler.input_frames_next(),
                    None => CHUNK,
                };
                self.decode(need * 2)?;
                if self.converter.is_some() {
                    if !self.convert(need)? {
                        break;
                    }
                    continue;
                }
            }
            let samples = match self.converted.is_empty() {
                true => &self.pcm[self.pcm_start..],
                false => &self.converted,
            };
            let n = samples.len().min(out.len() - filled);
            if n == 0 {
                break;
            }
            for (out, sample) in out[filled..].iter_mut().zip(&samples[..n]) {
                *out = sample * self.track.gain;
            }
            filled += n;
            if self.converted.is_empty() {
                self.pcm_start += n;
                self.played += n as u64 / 2;
            } else {
                self.converted.drain(..n);
            }
        }
        Ok(filled / 2)
    }

    fn set_out_rate(&mut self, out_rate: u32) -> Res<()> {
        if out_rate != self.out_rate {
            (self.out_rate, self.converter) = (out_rate, None);
        }
        if f64::from(out_rate) == self.rate {
            self.converter = None;
        } else if self.converter.is_none() {
            let sinc = SincInterpolationParameters::new(128, WindowFunction::Blackman2)
                .interpolation(SincInterpolationType::Linear);
            let ratio = f64::from(out_rate) / self.rate;
            let resampler = Async::new_sinc(ratio, 1.0, &sinc, CHUNK, 2, FixedAsync::Output)?;
            self.converter = Some(Converter {
                delay: resampler.output_delay(),
                owed: 0.0,
                resampler,
            });
        }
        Ok(())
    }

    fn decode(&mut self, need: usize) -> Res<()> {
        if self.pcm.len() - self.pcm_start >= need {
            return Ok(());
        }
        self.pcm.drain(..self.pcm_start);
        self.pcm_start = 0;
        while !self.eof && self.pcm.len() < need {
            let packet = match self.demux.next_packet() {
                Err(Error::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => None,
                Err(Error::ResetRequired) => {
                    let codec = Codec::new(&*self.demux)?;
                    if codec.rate != self.rate {
                        Err("The stream changed its sample rate.")?
                    }
                    (self.track_id, self.time_base) = (codec.track_id, codec.time_base);
                    (self.decoder, self.skip) = (codec.decoder, codec.delay.into());
                    continue;
                }
                packet => packet?,
            };
            let Some(packet) = packet else {
                self.eof = true;
                break;
            };
            if packet.track_id != self.track_id {
                continue;
            }
            if let Some(target) = self.skip_until {
                let at = self.time_base.calc_time_saturating(packet.pts);
                let skip = (target - at.as_secs_f64()) * self.rate;
                self.skip = skip.round().max(0.0) as usize;
            }
            let before = self.pcm.len();
            match self.decoder.decode(packet, &mut self.pcm) {
                Err(Error::DecodeError(_) | Error::IoError(_)) => continue,
                missing => self.skip = self.skip.saturating_sub(missing?),
            }
            let cut = self.skip.min((self.pcm.len() - before) / 2);
            self.pcm.drain(before..before + cut * 2);
            self.skip -= cut;
            if self.pcm.len() > before {
                self.skip_until = None;
            }
            if self.has_end_trim {
                let left = (self.duration - self.base) * self.rate - self.played as f64;
                let end = left.round().max(0.0) as usize * 2;
                if self.pcm.len() >= end {
                    self.pcm.truncate(end);
                    self.eof = true;
                }
            }
        }
        Ok(())
    }

    fn convert(&mut self, need: usize) -> Res<bool> {
        let converter = self.converter.as_mut().expect("a sample rate converter");
        let samples = &self.pcm[self.pcm_start..];
        let frames = samples.len() / 2;
        if self.eof && frames == 0 && converter.owed < 1.0 {
            return Ok(false);
        }
        let last = frames < need;
        let indexing = last.then(|| Indexing::new().partial_len(frames));
        self.converted.resize(CHUNK * 2, 0.0);
        let (used, made) = converter.resampler.process_into_buffer(
            &InterleavedSlice::new(samples, 2, frames)?,
            &mut InterleavedSlice::new_mut(&mut self.converted, 2, CHUNK)?,
            indexing.as_ref(),
        )?;
        let used = used.min(frames);
        self.pcm_start += used * 2;
        self.played += used as u64;
        converter.owed += used as f64 * converter.resampler.resample_ratio();
        let drop = converter.delay.min(made);
        let mut keep = made - drop;
        if last {
            keep = keep.min(converter.owed.round().max(0.0) as usize);
        }
        converter.delay -= drop;
        converter.owed -= keep as f64;
        self.converted.truncate((drop + keep) * 2);
        self.converted.drain(..drop * 2);
        Ok(true)
    }
}

fn open_format(http: Http) -> Res<Box<dyn FormatReader>> {
    let mut stream = MediaSourceStream::new(Box::new(http), Default::default());
    let ogg = stream.is_seekable()
        && stream.byte_len().is_some_and(|n| n >= 4)
        && stream.read_quad_bytes()? == *b"OggS";
    stream.seek_buffered(0);
    if ogg {
        let reader = symphonia::default::formats::OggReader::try_new(stream, Default::default())?;
        return Ok(Box::new(reader));
    }
    let probe = symphonia::default::get_probe();
    Ok(probe.probe(&Hint::new(), stream, Default::default(), Default::default())?)
}

fn mp4_edit(head: &[u8], rate: f64) -> Option<(u64, u64)> {
    let find = |tag: &[u8], len| head.windows(len).find(|w| w.starts_with(tag));
    if let Some(itunes) = find(b"iTunSMPB\0\0\0", 80) {
        let text = itunes.iter().position(|&c| c == b' ')?;
        let mut words = std::str::from_utf8(&itunes[text..])
            .ok()?
            .split_whitespace();
        let mut hex = |skip| u64::from_str_radix(words.nth(skip)?, 16).ok();
        return hex(1).zip(hex(1));
    }
    let number = |atom: &[u8], at: usize| {
        let bytes = atom[at..at + 4].try_into().expect("four bytes");
        u64::from(u32::from_be_bytes(bytes))
    };
    let edits = find(b"\0\0\0\x1celst\0\0\0\0\0\0\0\x01", 28)?;
    let movie = find(b"\0\0\0\x6cmvhd\0\0\0\0", 24)?;
    let (len, scale) = (number(edits, 16), number(movie, 20).max(1));
    let frames = (len as f64 / scale as f64 * rate) as u64;
    Some((number(edits, 20), frames))
}

fn xing_toc(data: &[u8]) -> Option<Vec<u8>> {
    let mut tags = data.windows(116);
    let tag = tags.find(|w| w.starts_with(b"Xing\0\0\0"))?;
    (tag[7] & 7 == 7).then(|| tag[16..].to_vec())
}
