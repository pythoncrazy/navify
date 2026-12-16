use super::*;

#[derive(Default)]
pub(super) struct Mixer {
    pub(super) rate: u32,
    pub(super) cur: Option<Source>,
    pub(super) inc: Option<Source>,
    pub(super) old: Option<Source>,
    fade: (usize, usize),
    pub(super) pre: Pre,
    pub(super) warm: Pre,
    pub(super) bad: Option<String>,
    b: Vec<f32>,
}

impl Mixer {
    pub(super) fn early(t: &Track, io: &Io, rate: u32, at: f32, warm: bool) -> Pre {
        let (io, net, track) = (io.clone(), t.net(), t.clone());
        let n = net.clone();
        let h = Opening::new(move || {
            let _runtime = io.0.enter();
            if warm {
                thread::park_timeout(Duration::from_millis(80));
            }
            Source::open(track, &io, rate, at, n)
        });
        Some((t.clone(), Some(h), net, at))
    }

    pub(super) fn take_pre(pre: &mut Pre, io: &Io, rate: u32) -> Option<Result<Source, String>> {
        let (t, h, net, at) = pre.take()?;
        net.full();
        let s = match h {
            Some(mut h) => {
                h.worker().thread().unpark();
                match wait(&io.0, &mut h.result) {
                    Ok(r) => Some(r.unwrap_or_else(|_| Err("The audio worker stopped.".into()))),
                    Err(e) => {
                        *pre = Some((t, Some(h), net, at));
                        return Some(Err(e.to_string()));
                    }
                }
            }
            None => None,
        };
        let s = s.unwrap_or_else(|| Source::open(t.clone(), io, rate, at, Net::new(AHEAD)));
        Some(s.map(|s| Source { track: t, ..s }))
    }

    pub(super) fn seek(&mut self, io: &Io, secs: f32) -> Result<(), String> {
        let c = self.inc.take().or(self.cur.take());
        self.cur = c.map(|c| c.moved(io, self.rate, secs)).transpose()?;
        Ok(())
    }

    pub(super) fn step(
        &mut self,
        io: &Io,
        out: &mut [f32],
        cf: f32,
    ) -> Res<(usize, Option<Event>)> {
        let rate = self.rate;
        let Some(cur) = &mut self.cur else {
            return Ok((0, None));
        };
        let rem = cur.dur - cur.pos() as f64;
        let soon = rem <= LEAD + cf as f64;
        if let Some((t, None, ..)) = &self.pre
            && (soon || !t.transcoded)
        {
            self.pre = Self::early(t, io, rate, 0.0, false);
        }
        if let Some(p) = self.pre.as_ref().filter(|_| soon) {
            p.2.full();
        }
        let ready = self.pre.as_ref().and_then(|p| p.1.as_ref());
        let ready = ready.is_some_and(|h| h.worker().is_finished());
        let mut ev = None;
        let next = self.pre.as_ref().map(|p| p.0.duration as f64 / 2.0);
        let len = (cf as f64).min(cur.dur / 2.0);
        let len = len.min(next.filter(|&d| d > 0.0).unwrap_or(len));
        let fade = cf > 0.0 && cur.dur > 0.0 && rem <= len;
        if fade && self.inc.is_none() && ready {
            match Self::take_pre(&mut self.pre, io, rate) {
                Some(Ok(s)) => {
                    ev = Some(Event::Started(s.track.id.clone()));
                    self.fade = (0, (rem.max(0.05) * rate as f64) as usize);
                    self.inc = Some(s);
                }
                e => self.bad = e.and_then(Result::err).filter(|_| !stopped()),
            }
        }
        let n = cur.fill(out, rate)?;
        out[n * 2..].fill(0.0);
        if let Some(inc) = &mut self.inc {
            self.b.resize(out.len(), 0.0);
            let m = inc.fill(&mut self.b, rate)?;
            self.b[m * 2..].fill(0.0);
            let (pos, len) = self.fade;
            let (oc, bc) = (out.as_chunks_mut::<2>().0, self.b.as_chunks::<2>().0);
            for (i, (o, b)) in oc.iter_mut().zip(bc).enumerate() {
                let (s, c) = (((pos + i) as f32 / len as f32).min(1.0) * FRAC_PI_2).sin_cos();
                o.iter_mut().zip(b).for_each(|(o, b)| *o = *o * c + b * s);
            }
            self.fade.0 += out.len() / 2;
            if self.fade.0 >= len {
                self.old = std::mem::replace(&mut self.cur, self.inc.take());
            }
            return Ok((n.max(m), ev));
        }
        if n == out.len() / 2 {
            return Ok((n, ev));
        }
        self.old = self.cur.take();
        let bad = self.bad.take().map(Err);
        match bad.or_else(|| Self::take_pre(&mut self.pre, io, rate)) {
            Some(Ok(mut s)) => {
                let m = match s.fill(&mut out[n * 2..], rate) {
                    Err(_) if stopped() => 0,
                    m => m?,
                };
                let id = s.track.id.clone();
                self.cur = Some(s);
                Ok((n + m, Some(Event::Started(id))))
            }
            Some(Err(_)) if stopped() => {
                self.cur = self.old.take();
                Ok((n, None))
            }
            Some(Err(e)) => Ok((n, Some(Event::Error(e)))),
            None => Ok((n, Some(Event::Ended))),
        }
    }
}

#[doc(hidden)]
pub fn render(io: Io, tracks: Vec<Track>, rate: u32, at: f32, cf: f32) -> Res<Vec<f32>> {
    let _runtime = io.0.enter();
    let (mut mix, mut it) = (Mixer::default(), tracks.into_iter());
    mix.rate = rate;
    let first = it.next().ok_or("no tracks")?;
    mix.cur = Some(Source::open(first, &io, rate, at, Net::new(AHEAD))?);
    let pre = |t: Track| {
        let n = t.net();
        (t, None, n, 0.0)
    };
    mix.pre = it.next().map(pre);
    let (mut out, mut buf) = (Vec::new(), vec![0.0; CHUNK * 2]);
    while mix.cur.is_some() {
        while let Some((_, Some(h), ..)) = &mix.pre
            && !h.worker().is_finished()
        {
            thread::sleep(Duration::from_millis(1));
        }
        let (n, ev) = mix.step(&io, &mut buf, cf)?;
        match ev {
            Some(Event::Error(e)) => Err(e)?,
            Some(Event::Started(_)) => mix.pre = it.next().map(pre),
            _ => {}
        }
        out.extend_from_slice(&buf[..n * 2]);
    }
    Ok(out)
}
