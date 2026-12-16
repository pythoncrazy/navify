use super::*;

pub(super) const CHUNK: usize = 512;
pub(super) type Decode =
    Box<dyn FnMut(Option<Packet>, &mut Vec<f32>) -> Result<usize, SymError> + Send>;
pub(super) type Codec = (u32, TimeBase, Option<u64>, f64, f64, u16, Decode);
pub(super) fn codec(demux: &dyn FormatReader) -> Res<Codec> {
    let t = demux.default_track(TrackType::Audio);
    let a = t.and_then(|t| Some((t, t.codec_params.as_ref()?.audio()?)));
    let (t, p) = a.ok_or("The stream has no audio.")?;
    let head = p.extra_data.as_deref().unwrap_or_default();
    let sr = p.sample_rate.ok_or("unknown sample rate")?;
    let tb = TimeBase::try_from_recip(sr);
    let tb = t.time_base.or(tb).ok_or("no time base")?;
    let opus = p.codec == CODEC_ID_OPUS;
    if opus && (head.len() < 19 || head[9] > 2) {
        Err("The Opus stream has more than two channels or a bad header.")?
    }
    let le = |i: usize| u16::from_le_bytes([head[i], head[i + 1]]);
    let pre = if opus { le(10) } else { 0 };
    let dec: Decode = match opus {
        true => {
            let gain = 10f32.powf(le(16) as i16 as f32 / 5120.0);
            let (mut d, mut buf) = (OpusDecoder::new(48_000, 2)?, vec![0f32; 5760 * 2]);
            Box::new(move |p, out| {
                let e = |_| SymError::DecodeError("opus");
                let Some(p) = p else {
                    d = OpusDecoder::new(48_000, 2).map_err(e)?;
                    return Ok(0);
                };
                let n = d.decode(&p.data, 5760, &mut buf).map_err(e)?;
                let e = n.saturating_sub(p.trim_end.get() as usize);
                let s = (p.trim_start.get() as usize).min(e);
                out.extend(buf[s * 2..e * 2].iter().map(|s| s * gain));
                Ok(0)
            })
        }
        false => {
            let mut d =
                symphonia::default::get_codecs().make_audio_decoder(p, &Default::default())?;
            let vorbis = p.codec == CODEC_ID_VORBIS;
            let pad = (p.codec == CODEC_ID_MP3).then(|| t.padding.unwrap_or(0));
            let (mut buf, mut w) = (Vec::<f32>::new(), Vec::<[f32; 2]>::new());
            Box::new(move |p, out| {
                let Some(mut p) = p else {
                    d.reset();
                    return Ok(0);
                };
                if pad.is_some_and(|n| p.trim_end.get() > n.into()) {
                    p.trim_end = Default::default();
                }
                let b = d.decode(&p)?;
                if vorbis && b.frames() == 0 {
                    let secs = |ts| tb.calc_time_saturating(ts).as_secs_f64().max(0.0);
                    let span = secs(p.pts.saturating_add(p.block_dur())) - secs(p.pts);
                    return Ok((span * f64::from(sr)).round() as usize);
                }
                let ch = b.spec().channels().count().max(1);
                if w.len() != ch {
                    const L: u64 = 1 | 1 << 4 | 1 << 6 | 1 << 9 | 1 << 12 | 1 << 15;
                    const R: u64 = 2 | 1 << 5 | 1 << 7 | 1 << 10 | 1 << 14 | 1 << 17;
                    const C: u64 = 1 << 2 | 1 << 8 | 1 << 11 | 1 << 13 | 1 << 16;
                    let side = |b: u64| {
                        let k = if b & 3 != 0 { 1.0 } else { FRAC_1_SQRT_2 };
                        let l = b & (L | 1 << 19 | 1 << 22 | 1 << 24) != 0;
                        let r = b & (R | 1 << 20 | 1 << 23 | 1 << 25) != 0;
                        let c = b & (C | 1 << 21) != 0;
                        [k * f32::from(l || c), k * f32::from(r || c)]
                    };
                    w = match b.spec().channels() {
                        Channels::Positioned(p) if ch > 2 => {
                            p.iter().map(|q| side(q.bits())).collect()
                        }
                        _ => (0..ch)
                            .map(|i| [f32::from(ch == 1 || i == 0), f32::from(ch == 1 || i == 1)])
                            .collect(),
                    };
                    let sum = |j: usize| w.iter().map(|x| x[j]).sum::<f32>();
                    let n = 1.0 / sum(0).max(sum(1)).max(1.0);
                    w.iter_mut().for_each(|x| *x = x.map(|v| v * n));
                }
                b.copy_to_vec_interleaved(&mut buf);
                out.extend(buf.chunks_exact(ch).flat_map(|f| {
                    let mix = |j: usize| f.iter().zip(&w).map(|(s, x)| s * x[j]).sum::<f32>();
                    [mix(0), mix(1)]
                }));
                Ok(0)
            })
        }
    };
    let sr = f64::from(sr);
    let roll = match p.codec {
        CODEC_ID_OPUS => 0.08,
        CODEC_ID_MP3 | CODEC_ID_AAC => 4608.0 / sr,
        _ => 0.0,
    };
    Ok((t.id, tb, t.num_frames, sr, roll, pre, dec))
}

pub(super) struct Source {
    pub(super) track: Track,
    pub(super) demux: Box<dyn FormatReader>,
    pub(super) tid: u32,
    pub(super) net: Arc<Net>,
    pub(super) dec: Decode,
    pub(super) rs: Option<Async<f32>>,
    pub(super) orate: u32,
    pub(super) tb: TimeBase,
    pub(super) rate: f64,
    pub(super) delay: f64,
    pub(super) trim: bool,
    pub(super) roll: f64,
    pub(super) toc: Vec<u8>,
    pub(super) dur: f64,
    pub(super) base: f64,
    pub(super) done: u64,
    pub(super) skip: usize,
    pub(super) aim: Option<f64>,
    pub(super) lead: usize,
    pub(super) owed: f64,
    pub(super) eof: bool,
    pub(super) pcm: Vec<f32>,
    pub(super) off: usize,
    pub(super) out: Vec<f32>,
}

impl Source {
    pub(super) fn open(
        mut track: Track,
        io: &Io,
        rate: u32,
        offset: f32,
        net: Arc<Net>,
    ) -> Result<Source, String> {
        let (rt, http) = io;
        let url = track.url.clone();
        let offset = [offset, 0.0][usize::from(track.transcoded && track.duration <= 0.0)];
        (|| -> Res<Source> {
            let mut url: Url = track.url.parse().map_err(|_| "invalid stream url")?;
            if track.transcoded && offset >= 1.0 {
                url.query_pairs_mut()
                    .append_pair("timeOffset", &(offset as u32).to_string());
            }
            let mut task = JoinSet::new();
            let head = wait(rt, async {
                let (t, get) = (Instant::now(), http.get(url.clone()));
                let ahead = net.st().ahead;
                let get = match track.transcoded {
                    true => get,
                    false => get.header(RANGE, format!("bytes=0-{}", ahead - 1)),
                };
                let head = get
                    .send()
                    .await
                    .and_then(Response::error_for_status)
                    .map_err(reqwest::Error::without_url)?;
                if track.transcoded {
                    return Ok::<_, Box<dyn Error>>(head);
                }
                let (end, len) = match range(&head) {
                    Some((0, end, len)) if end <= ahead => (end, len),
                    _ if head.status() == reqwest::StatusCode::PARTIAL_CONTENT => {
                        return Err("The server sent an invalid audio range.".into());
                    }
                    _ => return Ok(head),
                };
                let mut st = net.st();
                (st.ttfb, st.len) = (t.elapsed().as_secs_f64(), Some(len));
                if end < len {
                    let at = len.saturating_sub(TAIL);
                    (st.tail.0, st.tailing) = (at, true);
                    let net = net.clone();
                    let tail = http
                        .get(url.clone())
                        .header(RANGE, format!("bytes=-{TAIL}"));
                    task.spawn(async move {
                        let mut bytes = Vec::new();
                        if let Ok(mut tail) = tail.send().await
                            && range(&tail) == Some((at, len, len))
                        {
                            while let Ok(Some(chunk)) = tail.chunk().await {
                                if bytes.len() + chunk.len() > (len - at) as usize {
                                    bytes.clear();
                                    break;
                                }
                                bytes.extend_from_slice(&chunk);
                            }
                        }
                        let mut st = net.st();
                        if bytes.len() as u64 == len - at {
                            st.tail.1 = bytes;
                        }
                        st.tailing = false;
                        net.1.notify_one();
                    });
                    if reusable(&head) {
                        task.spawn(spare(http.clone(), url.clone()));
                    }
                }
                Ok(head)
            })??;
            let raw = !std::mem::replace(&mut track.transcoded, net.st().len.is_none());
            if raw && track.transcoded && offset >= 1.0 {
                drop(head);
                return Ok(Source::open(track, io, rate, offset, net)?);
            }
            net.st().seen = Some(Vec::new());
            task.spawn_on(fetch(net.clone(), http.clone(), url, head), rt);
            let src = Http {
                net: net.clone(),
                pos: 0,
                _task: task,
            };
            let mut mss = MediaSourceStream::new(Box::new(src), Default::default());
            let ogg = mss.is_seekable()
                && mss.byte_len().is_some_and(|n| n >= 4)
                && mss.read_quad_bytes()? == *b"OggS";
            mss.seek_buffered(0);
            let demux: Box<dyn FormatReader> = if ogg {
                Box::new(symphonia::default::formats::OggReader::try_new(
                    mss,
                    Default::default(),
                )?)
            } else {
                let probe = symphonia::default::get_probe();
                probe.probe(&Hint::new(), mss, Default::default(), Default::default())?
            };
            let (tid, tb, frames, sr, roll, pre, dec) = codec(&*demux)?;
            let base = [0.0, offset as f64][usize::from(track.transcoded)];
            let seen = net.st().seen.take();
            let mp4 = demux.format_info().short_name == "isomp4";
            let mkv = demux.format_info().short_name == "matroska";
            let edit = (mp4 && TimeBase::try_from_recip(sr as u32) == Some(tb)).then_some(seen);
            let edit = edit.flatten().and_then(|seen| {
                let find = |tag: &[u8], len| seen.windows(len).find(|w| w.starts_with(tag));
                if let Some(w) = find(b"iTunSMPB\0\0\0", 80) {
                    let text = w.iter().position(|&c| c == b' ')?;
                    let mut v = std::str::from_utf8(&w[text..]).ok()?.split_whitespace();
                    let mut hex = |n| u64::from_str_radix(v.nth(n)?, 16).ok();
                    return hex(1).zip(hex(1));
                }
                let int =
                    |w: &[u8], i| Some(u32::from_be_bytes(w[i..i + 4].try_into().ok()?).into());
                let w = find(b"\0\0\0\x1celst\0\0\0\0\0\0\0\x01", 28)?;
                let (span, at): (u64, u64) = (int(w, 16)?, int(w, 20)?);
                let scale = int(find(b"\0\0\0\x6cmvhd\0\0\0\0", 24)?, 20)?.max(1);
                Some((at, (span as f64 / scale as f64 * sr) as u64))
            });
            let edit = edit.zip(frames).filter(|((at, n), all)| *n > 0 && at < all);
            let edit = edit.map(|((at, n), all)| (at, Some(all.min(at + n))));
            let trim = edit.is_some();
            let (pre, frames) = edit.unwrap_or((pre.into(), frames));
            let dur = frames.map_or(track.duration as f64, |n| {
                base.trunc() + n.saturating_sub(pre) as f64 / sr
            });
            let toc = (demux.format_info().short_name == "mp3").then(|| net.st());
            let toc = toc.and_then(|st| {
                let mut tags = st.data.windows(116);
                let tag = tags.find(|w| w.starts_with(b"Xing\0\0\0"))?;
                (tag[7] & 7 == 7 && dur > 0.0).then(|| tag[16..].to_vec())
            });
            let mut s = Source {
                orate: if rate == 0 { sr as u32 } else { rate },
                track,
                demux,
                tid,
                net,
                dec,
                rs: None,
                tb,
                rate: sr,
                delay: if mkv { 0.0 } else { pre as f64 / sr },
                trim,
                roll,
                toc: toc.unwrap_or_default(),
                dur,
                base,
                done: 0,
                skip: pre as usize + (base.fract() * sr).round() as usize,
                aim: (mkv && pre == 0).then(|| base.fract()),
                lead: 0,
                owed: 0.0,
                eof: false,
                pcm: Vec::new(),
                off: 0,
                out: Vec::new(),
            };
            if !s.track.transcoded && offset > 0.0 {
                s.seek(offset)?;
            }
            Ok(s)
        })()
        .map_err(|e| e.to_string().replace(&url, "<stream>"))
    }

    pub(super) fn seek(&mut self, secs: f32) -> Res<()> {
        let target = secs as f64 + self.delay;
        let st = self.net.st();
        let len = st.len.unwrap_or(0);
        let need =
            len.min(((len as f64 * secs as f64 / self.dur) as u64).saturating_add(256 << 10));
        let have = usize::from(st.start == 0 && st.end() >= need);
        drop(st);
        let mode = [SeekMode::Coarse, SeekMode::Accurate][have];
        let half = |i: usize, b: &u8| f64::from(*b) + i.min(1) as f64 / 2.0;
        let byte = |i: usize| self.toc.get(i).map_or(256.0, |b| half(i, b)) / 256.0;
        let at = ((target - self.roll) / self.dur * 100.0).clamp(0.0, 99.99);
        let (i, part) = (at as usize, at.fract());
        let shift = match self.toc.is_empty() || have == 1 {
            true => 0.0,
            false => (byte(i) * (1.0 - part) + byte(i + 1) * part - at / 100.0) * self.dur,
        };
        let target = target + shift;
        let (track_id, mut past) = (self.tid, self.dur > 0.0 && secs as f64 >= self.dur);
        let t = self.demux.tracks().iter().find(|t| t.id == track_id);
        let start = t.ok_or("invalid track")?.start_ts;
        let mut base = secs as f64;
        let mkv = self.demux.format_info().short_name == "matroska";
        let mut go = |back: f64| {
            let time = Time::try_from_secs_f64((target - self.roll - back).max(0.0));
            let ts = time.and_then(|t| self.tb.calc_timestamp(t));
            let ts = ts.ok_or(SymError::SeekError(SeekErrorKind::OutOfRange))?;
            let to = SeekTo::Timestamp {
                ts: ts.max(start),
                track_id,
            };
            let to = self.demux.seek(mode, to)?;
            Ok(self.tb.calc_time_saturating(to.actual_ts).as_secs_f64())
        };
        if !past {
            let mut to = go([0.0, 6.0][usize::from(mkv)]);
            if mkv && to.as_ref().is_ok_and(|at| *at > target + 0.1) {
                to = go(33.0);
            }
            self.aim = mkv.then_some(target);
            match to {
                Ok(at) if mkv && at > target + 0.1 => Err("The seek went past its target.")?,
                Ok(at) => {
                    self.skip = ((target - at.max(0.0)) * self.rate).round().max(0.0) as usize;
                    base = base.max(at - shift - self.delay);
                }
                Err(SymError::SeekError(SeekErrorKind::OutOfRange)) => past = true,
                Err(e) => Err(e)?,
            }
        }
        (self.dec)(None, &mut self.pcm)?;
        (self.rs, self.off, self.base, self.done, self.eof) = (None, 0, base, 0, past);
        self.pcm.clear();
        self.out.clear();
        Ok(())
    }

    pub(super) fn moved(mut self, io: &Io, rate: u32, secs: f32) -> Result<Source, String> {
        let seq = self.net.st().len.is_none();
        if seq && self.dur > 0.0 && secs as f64 >= self.dur {
            let r = self.seek(self.dur as f32);
            return r.map(|()| self).map_err(|e| e.to_string());
        }
        if !seq && (self.seek(secs).is_ok() || stopped()) {
            return Ok(self);
        }
        let t = Track {
            transcoded: seq,
            ..self.track.clone()
        };
        Source::open(t, io, rate, secs, Net::new(AHEAD)).or_else(|e| match stopped() {
            true => Ok(self),
            false => Err(e),
        })
    }

    pub(super) fn pos(&self) -> f32 {
        (self.base + self.done as f64 / self.rate) as f32
    }

    pub(super) fn fill(&mut self, out: &mut [f32], rate: u32) -> Res<usize> {
        if rate != self.orate {
            (self.orate, self.rs) = (rate, None);
        }
        if self.orate as f64 == self.rate {
            self.rs = None;
        } else if self.rs.is_none() {
            let p = SincInterpolationParameters::new(128, WindowFunction::Blackman2)
                .interpolation(SincInterpolationType::Linear);
            let ratio = self.orate as f64 / self.rate;
            let rs = Async::new_sinc(ratio, 1.0, &p, CHUNK, 2, FixedAsync::Output)?;
            (self.lead, self.owed) = (rs.output_delay(), 0.0);
            self.rs = Some(rs);
        }
        let (gain, mut k) = (self.track.gain, 0);
        while k < out.len() {
            if self.out.is_empty() {
                let need = self.rs.as_ref().map_or(CHUNK, |r| r.input_frames_next()) * 2;
                if self.pcm.len() - self.off < need {
                    self.pcm.drain(..self.off);
                    self.off = 0;
                }
                while !self.eof && self.pcm.len() < need {
                    let p = match self.demux.next_packet() {
                        Err(SymError::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => None,
                        Err(SymError::ResetRequired) => {
                            let (tid, tb, _, sr, _, pre, dec) = codec(&*self.demux)?;
                            if sr != self.rate {
                                Err("The stream changed its sample rate.")?
                            }
                            (self.tid, self.tb, self.dec, self.skip) = (tid, tb, dec, pre.into());
                            continue;
                        }
                        r => r?,
                    };
                    let Some(p) = p else {
                        self.eof = true;
                        break;
                    };
                    if p.track_id != self.tid {
                        continue;
                    }
                    let n = self.pcm.len();
                    if let Some(to) = self.aim {
                        let at = self.tb.calc_time_saturating(p.pts).as_secs_f64();
                        self.skip = ((to - at) * self.rate).round().max(0.0) as usize;
                    }
                    match (self.dec)(Some(p), &mut self.pcm) {
                        Err(SymError::DecodeError(_) | SymError::IoError(_)) => continue,
                        r => self.skip = self.skip.saturating_sub(r?),
                    }
                    let k = (self.skip * 2).min(self.pcm.len() - n);
                    self.pcm.drain(n..n + k);
                    self.skip -= k / 2;
                    self.aim = self.aim.filter(|_| self.pcm.len() == n);
                    let left = (self.dur - self.base) * self.rate - self.done as f64;
                    let end = self.off + left.round().max(0.0) as usize * 2;
                    if self.trim && self.pcm.len() >= end {
                        self.pcm.truncate(end);
                        self.eof = true;
                    }
                }
                if let Some(rs) = &mut self.rs {
                    let avail = (self.pcm.len() - self.off) / 2;
                    if self.eof && avail == 0 && self.owed < 1.0 {
                        break;
                    }
                    let partial = avail < need / 2;
                    let idx = partial.then(|| Indexing::new().partial_len(avail));
                    self.out.resize(CHUNK * 2, 0.0);
                    let (nin, nout) = rs.process_into_buffer(
                        &InterleavedSlice::new(&self.pcm[self.off..], 2, avail)?,
                        &mut InterleavedSlice::new_mut(&mut self.out, 2, CHUNK)?,
                        idx.as_ref(),
                    )?;
                    let nin = nin.min(avail);
                    self.owed += nin as f64 * rs.resample_ratio();
                    (self.off, self.done) = (self.off + nin * 2, self.done + nin as u64);
                    let (drop, cap) = (self.lead.min(nout), self.owed.round().max(0.0) as usize);
                    let keep = (nout - drop).min(if partial { cap } else { nout });
                    (self.lead, self.owed) = (self.lead - drop, self.owed - keep as f64);
                    self.out.truncate((drop + keep) * 2);
                    self.out.drain(..drop * 2);
                    continue;
                }
            }
            let src = [&self.pcm[self.off..], &self.out][usize::from(!self.out.is_empty())];
            let m = src.len().min(out.len() - k);
            if m == 0 {
                break;
            }
            for (o, s) in out[k..k + m].iter_mut().zip(src) {
                *o = s * gain;
            }
            k += m;
            if self.out.is_empty() {
                (self.off, self.done) = (self.off + m, self.done + m as u64 / 2);
            } else {
                self.out.drain(..m);
            }
        }
        Ok(k / 2)
    }
}
