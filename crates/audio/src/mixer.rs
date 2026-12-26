use super::*;
use std::f64::consts::FRAC_PI_2;

#[derive(Default)]
pub struct Mixer {
    pub rate: u32,
    pub current: Option<Source>,
    pub incoming: Option<Source>,
    pub previous: Option<Source>,
    pub next: Option<Preload>,
    pub next_error: Option<(String, String)>,
    pub warm: Option<Preload>,
    fade_pos: usize,
    fade_len: usize,
    reopened: Option<(String, f32, u32)>,
    incoming_samples: Vec<f32>,
}

impl Mixer {
    pub fn latest(&self) -> Option<&Source> {
        self.incoming.as_ref().or(self.current.as_ref())
    }
    pub fn latest_mut(&mut self) -> Option<&mut Source> {
        self.incoming.as_mut().or(self.current.as_mut())
    }
    pub fn clear(&mut self) {
        (self.current, self.incoming) = (None, None);
    }

    pub fn step(&mut self, io: &Io, out: &mut [f32], secs: f32) -> Res<(usize, Option<Event>)> {
        if self.current.is_none() {
            return Ok((0, None));
        }
        let event = self.prepare_next(io, f64::from(secs));
        let current = self.current.as_mut().expect("an open track");
        let filled = match current.fill(out, self.rate) {
            Err(_) if self.incoming.is_some() && !stopped() => 0,
            Err(_) if event.is_some() => return Ok((0, event)),
            Err(e) => {
                self.reopen(false, io, e)?;
                return self.step(io, out, secs);
            }
            Ok(filled) => filled,
        };
        out[filled * 2..].fill(0.0);
        if self.incoming.is_some() {
            return Ok(match (self.mix_incoming(io, out, filled), event) {
                (Err(e), Some(Event::Started(id))) if !stopped() => {
                    (self.incoming, self.next_error) = (None, Some((id, e.to_string())));
                    (filled, None)
                }
                (Err(_), event @ Some(_)) => (filled, event),
                (mixed, event) => match filled.max(mixed?) {
                    0 if event.is_none() && self.incoming.is_none() => self.change_track(io, out),
                    frames => (frames, event),
                },
            });
        }
        if filled == out.len() / 2 {
            return Ok((filled, event));
        }
        let (more, event) = self.change_track(io, &mut out[filled * 2..]);
        Ok((filled + more, event))
    }

    fn prepare_next(&mut self, io: &Io, crossfade: f64) -> Option<Event> {
        let current = self.current.as_ref().expect("an open track");
        let left = current.duration - f64::from(current.pos());
        let mut fade = crossfade.min(current.duration / 2.0);
        if let Some(next) = &mut self.next {
            let near_end = left <= 30.0 + crossfade;
            if near_end || !next.track.transcoded {
                next.start(io, Duration::ZERO);
            }
            if near_end && let Some(opening) = &next.opening {
                opening.net.load_full();
            }
            if next.track.duration > 0.0 {
                fade = fade.min(f64::from(next.track.duration) / 2.0);
            }
        }
        let ok = crossfade > 0.0 && current.duration > 0.0 && left <= fade;
        if !ok || self.incoming.is_some() || !self.next.as_ref().is_some_and(Preload::is_open) {
            return None;
        }
        match self.take_next(io) {
            Some((id, Ok(source))) => {
                let secs = if left > 0.0 { left } else { 0.05 };
                let len = ((secs * f64::from(self.rate)) as usize).max(1);
                (self.fade_pos, self.fade_len, self.incoming) = (0, len, Some(source));
                return Some(Event::Started(id));
            }
            Some((id, Err(e))) if !stopped() => self.next_error = Some((id, e)),
            _ => self.next_error = None,
        }
        None
    }

    fn change_track(&mut self, io: &Io, out: &mut [f32]) -> (usize, Option<Event>) {
        self.previous = self.current.take();
        let err = self.next_error.take().map(|(id, e)| (id, Err(e)));
        match err.or_else(|| self.take_next(io)) {
            Some((id, Ok(mut source))) => {
                let filled = match source.fill(out, self.rate) {
                    Err(_) if stopped() => 0,
                    Err(e) => return (0, Some(Event::Failed(id, e.to_string()))),
                    Ok(filled) => filled,
                };
                self.current = Some(source);
                (filled, Some(Event::Started(id)))
            }
            Some((_, Err(_))) if stopped() => {
                self.current = self.previous.take();
                (0, None)
            }
            Some((id, Err(e))) => (0, Some(Event::Failed(id, e))),
            None => (0, Some(Event::Ended)),
        }
    }

    fn take_next(&mut self, io: &Io) -> Option<(String, Result<Source, String>)> {
        let id = self.next.as_ref()?.track.id.clone();
        Some((id, Preload::take(&mut self.next, io)?))
    }

    fn mix_incoming(&mut self, io: &Io, out: &mut [f32], current_filled: usize) -> Res<usize> {
        let incoming = self.incoming.as_mut().expect("an incoming track");
        self.incoming_samples.resize(out.len(), 0.0);
        let filled = match incoming.fill(&mut self.incoming_samples, self.rate) {
            Err(e) => {
                self.reopen(true, io, e)?;
                return self.mix_incoming(io, out, current_filled);
            }
            Ok(filled) => filled,
        };
        self.incoming_samples[filled * 2..].fill(0.0);
        let count = current_filled.max(filled);
        let fade_end = self.fade_len.saturating_sub(self.fade_pos).min(count);
        let step = FRAC_PI_2 / self.fade_len as f64;
        let (ds, dc) = step.sin_cos();
        let frames = out[..fade_end * 2].as_chunks_mut::<2>().0;
        let samples = self.incoming_samples[..fade_end * 2].as_chunks::<2>().0;
        for (block, (dst, src)) in frames
            .chunks_mut(CHUNK)
            .zip(samples.chunks(CHUNK))
            .enumerate()
        {
            let (mut sin, mut cos) = ((self.fade_pos + block * CHUNK) as f64 * step).sin_cos();
            for (out, new) in dst.iter_mut().zip(src) {
                let (rise, fall) = ((sin as f32).clamp(0.0, 1.0), (cos as f32).clamp(0.0, 1.0));
                *out = [out[0] * fall + new[0] * rise, out[1] * fall + new[1] * rise];
                (sin, cos) = (sin * dc + cos * ds, cos * dc - sin * ds);
            }
        }
        if fade_end < count {
            out[fade_end * 2..count * 2]
                .copy_from_slice(&self.incoming_samples[fade_end * 2..count * 2]);
        }
        self.fade_pos += count;
        if count == 0 || self.fade_pos >= self.fade_len {
            self.previous = replace(&mut self.current, self.incoming.take());
        }
        Ok(filled)
    }

    fn reopen(&mut self, incoming: bool, io: &Io, e: Box<dyn Error>) -> Res<()> {
        let (c, i) = (&mut self.current, &mut self.incoming);
        let slot = if incoming { i } else { c };
        let source = slot.as_ref().expect("an open track");
        if !source.track.transcoded || stopped() {
            return Err(e);
        }
        let (id, pos) = (source.track.id.clone(), source.pos());
        let count = match &self.reopened {
            Some((p, at, n)) if *p == id && (*at == pos || *n >= 8) => return Err(e),
            Some((p, _, n)) if *p == id => *n + 1,
            _ => 1,
        };
        *slot = Some(slot.take().expect("an open track").moved_to(io, pos)?);
        self.reopened = Some((id, pos, count));
        Ok(())
    }
}

#[doc(hidden)]
pub fn render(io: Io, tracks: Vec<Track>, rate: u32, at: f32, crossfade: f32) -> Res<Vec<f32>> {
    let (at, crossfade) = (clean_secs(at), clean_secs(crossfade));
    let _runtime = io.0.enter();
    let mut tracks = tracks.into_iter();
    let first = tracks.next().ok_or("no tracks")?;
    let mut upcoming = tracks.map(|track| Preload::new(track, 0.0));
    let mut mixer = Mixer::default();
    (mixer.rate, mixer.next) = (rate, upcoming.next());
    mixer.current = Some(Source::open(first, &io, at, Net::new(AHEAD))?);
    let (mut pcm, mut chunk) = (Vec::new(), [0.0; CHUNK * 2]);
    while mixer.current.is_some() {
        let opening = |n: &Preload| n.opening.is_some() && !n.is_open();
        while mixer.next.as_ref().is_some_and(opening) {
            thread::sleep(Duration::from_millis(1));
        }
        let (frames, event) = mixer.step(&io, &mut chunk, crossfade)?;
        match event {
            Some(Event::Error(e) | Event::Failed(_, e)) => Err(e)?,
            Some(Event::Started(_)) => mixer.next = upcoming.next(),
            _ => {}
        }
        pcm.extend_from_slice(&chunk[..frames * 2]);
    }
    Ok(pcm)
}
