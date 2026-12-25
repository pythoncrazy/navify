use super::*;
use std::f32::consts::FRAC_PI_2;

const LOAD_FULL_SECS: f64 = 30.0;
const LATE_FADE_SECS: f64 = 0.05;
const MAX_REOPENS: u32 = 8;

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

    pub fn undo_transition(&mut self, io: &Io) {
        let current = || std::mem::replace(&mut self.current, self.previous.take());
        if let Some(next) = self.incoming.take().or_else(current) {
            self.next = Some(Preload::rewind(next, io));
        }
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
                reopen(&mut self.current, &mut self.reopened, io, e)?;
                return self.step(io, out, secs);
            }
            Ok(filled) => filled,
        };
        out[filled * 2..].fill(0.0);
        if self.incoming.is_some() {
            match (self.mix_incoming(io, out, filled), event) {
                (Err(e), Some(Event::Started(id))) if !stopped() => {
                    (self.incoming, self.next_error) = (None, Some((id, e.to_string())));
                    return Ok((filled, None));
                }
                (Err(_), event @ Some(_)) => return Ok((filled, event)),
                (mixed, event) => {
                    let frames = filled.max(mixed?);
                    if frames > 0 || event.is_some() || self.incoming.is_some() {
                        return Ok((frames, event));
                    }
                    return Ok(self.change_track(io, out));
                }
            }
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
            let near_end = left <= LOAD_FULL_SECS + crossfade;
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
        let in_fade = crossfade > 0.0 && current.duration > 0.0 && left <= fade;
        let next_is_open = self.next.as_ref().is_some_and(Preload::is_open);
        if !in_fade || self.incoming.is_some() || !next_is_open {
            return None;
        }
        match self.take_next(io) {
            Some((id, Ok(source))) => {
                self.fade_pos = 0;
                let secs = if left > 0.0 { left } else { LATE_FADE_SECS };
                self.fade_len = ((secs * f64::from(self.rate)) as usize).max(1);
                self.incoming = Some(source);
                return Some(Event::Started(id));
            }
            Some((id, Err(e))) if !stopped() => self.next_error = Some((id, e)),
            _ => self.next_error = None,
        }
        None
    }

    fn change_track(&mut self, io: &Io, out: &mut [f32]) -> (usize, Option<Event>) {
        self.previous = self.current.take();
        let next = match self.next_error.take() {
            Some((id, e)) => Some((id, Err(e))),
            None => self.take_next(io),
        };
        match next {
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
                reopen(&mut self.incoming, &mut self.reopened, io, e)?;
                return self.mix_incoming(io, out, current_filled);
            }
            Ok(filled) => filled,
        };
        self.incoming_samples[filled * 2..].fill(0.0);
        let count = current_filled.max(filled);
        let samples = self.incoming_samples[..count * 2].as_chunks::<2>().0;
        let frames = out[..count * 2]
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(samples);
        for (i, (out, new)) in frames.enumerate() {
            let part = ((self.fade_pos + i) as f32 / self.fade_len as f32).min(1.0);
            let (rise, fall) = (part * FRAC_PI_2).sin_cos();
            *out = [out[0] * fall + new[0] * rise, out[1] * fall + new[1] * rise];
        }
        self.fade_pos += count;
        if count == 0 || self.fade_pos >= self.fade_len {
            self.previous = std::mem::replace(&mut self.current, self.incoming.take());
        }
        Ok(filled)
    }
}

fn reopen(
    slot: &mut Option<Source>,
    reopened: &mut Option<(String, f32, u32)>,
    io: &Io,
    e: Box<dyn Error>,
) -> Res<()> {
    let source = slot.as_ref().expect("an open track");
    if !source.track.transcoded || stopped() {
        return Err(e);
    }
    let (id, pos) = (source.track.id.clone(), source.pos());
    let count = match reopened {
        Some((prev, at, _)) if *prev == id && *at == pos => return Err(e),
        Some((prev, _, count)) if *prev == id && *count >= MAX_REOPENS => return Err(e),
        Some((prev, _, count)) if *prev == id => *count + 1,
        _ => 1,
    };
    *slot = Some(slot.take().expect("an open track").moved_to(io, pos)?);
    *reopened = Some((id, pos, count));
    Ok(())
}

#[doc(hidden)]
pub fn render(io: Io, tracks: Vec<Track>, rate: u32, at: f32, crossfade: f32) -> Res<Vec<f32>> {
    let _runtime = io.0.enter();
    let mut tracks = tracks.into_iter();
    let first = tracks.next().ok_or("no tracks")?;
    let mut upcoming = tracks.map(|track| Preload::new(track, 0.0));
    let mut mixer = Mixer {
        rate,
        current: Some(Source::open(first, &io, at, Net::new(AHEAD))?),
        next: upcoming.next(),
        ..Mixer::default()
    };
    let (mut pcm, mut chunk) = (Vec::new(), vec![0.0; CHUNK * 2]);
    while mixer.current.is_some() {
        let is_opening = |next: &Preload| next.opening.is_some() && !next.is_open();
        while mixer.next.as_ref().is_some_and(is_opening) {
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
