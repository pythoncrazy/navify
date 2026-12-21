use super::*;
use std::io::{ErrorKind, Read};

use reqwest::Response;
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::*;
use symphonia::core::errors::{Error, SeekErrorKind};
use symphonia::core::formats::{SeekMode, SeekTo, probe::Hint};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::units::Time;

pub const CHUNK: usize = 512;
const ACCURATE_MARGIN: u64 = 256 << 10;
const SINC_LEN: usize = 128;
const MATROSKA_BACK: f64 = 6.0;
const MATROSKA_FAR_BACK: f64 = 33.0;
const MATROSKA_LATE: f64 = 0.1;

struct Converter {
    resampler: Async<f32>,
    delay: usize,
    owed: f64,
}

pub struct Source {
    pub track: Track,
    pub net: Arc<Net>,
    pub codec: Codec,
    pub duration: f64,
    demux: Box<dyn FormatReader>,
    flac: Option<Flac>,
    converter: Option<Converter>,
    delay_secs: f64,
    has_end_trim: bool,
    level: f32,
    toc: Vec<u8>,
    base: f64,
    played: u64,
    skip: usize,
    skip_until: Option<f64>,
    eof: bool,
    pcm: Vec<f32>,
    converted: Vec<f32>,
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
        let remote = Remote {
            net: net.clone(),
            http: io.1.clone(),
            url,
        };
        let response = wait(remote.connect(!track.transcoded))??;
        let no_ranges = net.buffer().len.is_none();
        if no_ranges && !track.transcoded && at >= 1.0 {
            drop(response);
            track.transcoded = true;
            return Source::try_open(track, io, at, net);
        }
        track.transcoded = no_ranges;
        let (http, mut demux) = open_demux(remote, response)?;
        let codec = Codec::new(&*demux)?;
        let rate = codec.rate;
        let base = if track.transcoded { f64::from(at) } else { 0.0 };
        let probed = net.buffer().probed.take();
        let format = demux.format_info().short_name;
        let matroska = format == "matroska";
        let in_samples = TimeBase::try_from_recip(rate as u32) == Some(codec.time_base);
        let mp4 = probed.filter(|_| format == "isomp4" && in_samples);
        let edit = mp4.zip(codec.frames);
        let edit = edit.and_then(|(head, frames)| mp4_edit(&head, rate, frames));
        let has_end_trim = edit.is_some();
        let (delay, frames) = match edit {
            Some((delay, end)) => (delay, Some(end)),
            None => (codec.delay.into(), codec.frames),
        };
        let duration = match frames {
            Some(n) => base.trunc() + n.saturating_sub(delay) as f64 / rate,
            None => f64::from(track.duration),
        };
        let toc = (format == "mp3" && duration > 0.0).then(|| {
            let data = &net.buffer().data;
            let tag = data.windows(116).find(|w| w.starts_with(b"Xing\0\0\0"))?;
            (tag[7] & 7 == 7).then(|| tag[16..].to_vec())
        });
        let mut flac = None;
        if format == "flac" && !no_ranges {
            let seeker = Flac::new(http, demux).ok_or("The FLAC file has a bad header.")?;
            demux = seeker.open(seeker.points[0].byte)?;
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
            has_end_trim,
            toc: toc.flatten().unwrap_or_default(),
            base,
            played: 0,
            skip: delay as usize + (base.fract() * rate).round() as usize,
            skip_until: (matroska && delay == 0).then(|| base.fract()),
            eof: past_end,
            pcm: Vec::new(),
            converted: Vec::new(),
        };
        if !source.track.transcoded && at > 0.0 {
            source.seek(at)?;
        }
        Ok(source)
    }

    pub fn seek(&mut self, secs: f32) -> Res<()> {
        let secs = f64::from(secs);
        let (target, preroll) = (secs + self.delay_secs, self.codec.preroll);
        let loaded = {
            let buffer = self.net.buffer();
            let len = buffer.len.unwrap_or(0);
            let needed = (len as f64 * secs / self.duration) as u64;
            buffer.start == 0 && buffer.end() >= needed.saturating_add(ACCURATE_MARGIN).min(len)
        };
        let (mode, shift) = match loaded {
            true => (SeekMode::Accurate, 0.0),
            false => (SeekMode::Coarse, self.toc_shift(target - preroll)),
        };
        let target = target + shift;
        let codec = &self.codec;
        let matroska = self.demux.format_info().short_name == "matroska";
        let mut tracks = self.demux.tracks().iter();
        let track = tracks.find(|t| t.id == codec.track_id);
        let first = track.ok_or("invalid track")?.start_ts;
        let mut pending_seek = matroska && self.skip_until.is_some();
        let mut seek_before = |back: f64| -> Result<f64, Error> {
            if std::mem::replace(&mut pending_seek, matroska) {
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
        let mut base = secs;
        let mut past_end = self.duration > 0.0 && secs >= self.duration;
        if !past_end {
            let late = |at: f64| matroska && at > target + MATROSKA_LATE;
            let mut found = seek_before(if matroska { MATROSKA_BACK } else { 0.0 });
            if found.as_ref().map_or(matroska, |at| late(*at)) {
                found = seek_before(MATROSKA_FAR_BACK);
            }
            self.skip_until = matroska.then_some(target);
            match found {
                Ok(at) if late(at) => Err("The seek went past its target.")?,
                Ok(at) => {
                    let skip = (target - at.max(0.0)) * codec.rate;
                    self.skip = skip.round().max(0.0) as usize;
                    base = base.max(at - shift - self.delay_secs);
                }
                Err(Error::SeekError(SeekErrorKind::OutOfRange)) => past_end = true,
                Err(e) => Err(e)?,
            }
        }
        self.codec.reset();
        (self.base, self.played, self.eof) = (base, 0, past_end);
        self.converter = None;
        self.pcm.clear();
        self.converted.clear();
        Ok(())
    }

    fn toc_shift(&self, target: f64) -> f64 {
        if self.toc.is_empty() {
            return 0.0;
        }
        let part_of_file = |i: usize| match self.toc.get(i) {
            Some(&byte) if i == 0 => f64::from(byte) / 256.0,
            Some(&byte) => (f64::from(byte) + 0.5) / 256.0,
            None => 1.0,
        };
        let percent = (target / self.duration * 100.0).clamp(0.0, 99.99);
        let (i, part) = (percent as usize, percent.fract());
        let real = part_of_file(i) * (1.0 - part) + part_of_file(i + 1) * part;
        (real - percent / 100.0) * self.duration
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

    pub fn with_track(self, track: Track) -> Source {
        Source { track, ..self }
    }

    pub fn pos(&self) -> f32 {
        (self.base + self.played as f64 / self.codec.rate) as f32
    }

    pub fn fill(&mut self, out: &mut [f32], out_rate: u32) -> Res<usize> {
        let ratio = f64::from(out_rate) / self.codec.rate;
        let converter = self.converter.as_ref();
        if ratio == 1.0 {
            self.converter = None;
        } else if converter.is_none_or(|c| c.resampler.resample_ratio() != ratio) {
            let sinc = SincInterpolationParameters::new(SINC_LEN, WindowFunction::Blackman2)
                .interpolation(SincInterpolationType::Linear);
            let resampler = Async::new_sinc(ratio, 1.0, &sinc, CHUNK, 2, FixedAsync::Output)?;
            self.converter = Some(Converter {
                delay: resampler.output_delay(),
                owed: 0.0,
                resampler,
            });
        }
        let mut filled = 0;
        while filled < out.len() {
            if self.converted.is_empty() {
                let converter = self.converter.as_ref();
                let need = converter.map_or(CHUNK, |c| c.resampler.input_frames_next());
                self.decode(need * 2)?;
                if self.converter.is_some() && self.convert(need)? {
                    continue;
                }
            }
            let is_converted = !self.converted.is_empty();
            let samples = match is_converted {
                true => &mut self.converted,
                false => &mut self.pcm,
            };
            let n = samples.len().min(out.len() - filled);
            if n == 0 {
                break;
            }
            let frames = out[filled..filled + n].as_chunks_mut::<2>().0;
            for (out, frame) in frames.iter_mut().zip(samples[..n].as_chunks::<2>().0) {
                self.level += (self.track.gain - self.level) * RAMP_PER_SECOND / out_rate as f32;
                *out = frame.map(|s| s * self.level);
            }
            samples.drain(..n);
            filled += n;
            if !is_converted {
                self.played += n as u64 / 2;
            }
        }
        Ok(filled / 2)
    }

    fn decode(&mut self, need: usize) -> Res<()> {
        while !self.eof && self.pcm.len() < need {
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
                    self.skip = codec.delay.into();
                    codec.preroll = self.codec.preroll;
                    self.codec = codec;
                    continue;
                }
                Err(e) => Err(e)?,
            };
            if let Some(target) = self.skip_until {
                let skip = (target - self.codec.secs(packet.pts)) * self.codec.rate;
                self.skip = skip.round().max(0.0) as usize;
            }
            let before = self.pcm.len();
            match self.codec.decode(packet, &mut self.pcm) {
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
                let left = (self.duration - self.base) * self.codec.rate - self.played as f64;
                let end = left.round().max(0.0) as usize * 2;
                if self.pcm.len() >= end {
                    self.pcm.truncate(end);
                    self.eof = true;
                }
            }
        }
        self.eof |= self.pcm.len() < need;
        let end = self.base * self.codec.rate + self.played as f64 + self.pcm.len() as f64 / 2.0;
        let short = self.codec.frames.is_some_and(|n| end + 1.0 <= n as f64);
        if self.flac.is_some() && self.eof && short {
            Err("The audio file is not complete.")?
        }
        Ok(())
    }

    fn convert(&mut self, need: usize) -> Res<bool> {
        let converter = self.converter.as_mut().expect("a sample rate converter");
        let frames = self.pcm.len() / 2;
        if self.eof && frames == 0 && converter.owed < 1.0 {
            return Ok(false);
        }
        let last = frames < need;
        let indexing = last.then(|| Indexing::new().partial_len(frames));
        self.converted.resize(CHUNK * 2, 0.0);
        let (used, made) = converter.resampler.process_into_buffer(
            &InterleavedSlice::new(&self.pcm, 2, frames)?,
            &mut InterleavedSlice::new_mut(&mut self.converted, 2, CHUNK)?,
            indexing.as_ref(),
        )?;
        let used = used.min(frames);
        self.pcm.drain(..used * 2);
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

fn open_demux(remote: Remote, response: Response) -> Res<(Http, Box<dyn FormatReader>)> {
    let mut tasks = JoinSet::new();
    tasks.spawn(remote.clone().fetch(response));
    let http = |tasks| Http {
        net: remote.net.clone(),
        pos: 0,
        _tasks: Arc::new(tasks),
    };
    let mut head = Vec::new();
    http(JoinSet::new()).take(64).read_to_end(&mut head)?;
    remote.fetch_tail(&head, &mut tasks);
    remote.net.buffer().probed = Some(Vec::new());
    let http = http(tasks);
    let stream = MediaSourceStream::new(Box::new(http.clone()), Default::default());
    if head.starts_with(b"OggS") {
        return Ok((http, Box::new(Ogg::new(stream)?)));
    }
    let probe = symphonia::default::get_probe();
    let demux = probe.probe(&Hint::new(), stream, Default::default(), Default::default())?;
    Ok((http, demux))
}

fn mp4_edit(head: &[u8], rate: f64, frames: u64) -> Option<(u64, u64)> {
    let find = |tag: &[u8], len| head.windows(len).find(|w| w.starts_with(tag));
    let (delay, len) = if let Some(itunes) = find(b"iTunSMPB\0\0\0", 80) {
        let start = itunes.iter().position(|&c| c == b' ')?;
        let text = std::str::from_utf8(&itunes[start..]).ok()?;
        let mut words = text.split_whitespace();
        let mut hex = |skip| u64::from_str_radix(words.nth(skip)?, 16).ok();
        hex(1).zip(hex(1))?
    } else {
        let number = |atom: &[u8], at: usize| {
            let bytes = atom[at..at + 4].try_into().expect("four bytes");
            u64::from(u32::from_be_bytes(bytes))
        };
        let edits = find(b"\0\0\0\x1celst\0\0\0\0\0\0\0\x01", 28)?;
        let movie = find(b"\0\0\0\x6cmvhd\0\0\0\0", 24)?;
        let (len, scale) = (number(edits, 16), number(movie, 20).max(1));
        (number(edits, 20), (len as f64 / scale as f64 * rate) as u64)
    };
    (len > 0 && delay < frames).then(|| (delay, frames.min(delay.saturating_add(len))))
}
