use std::cmp::Reverse;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

use anyhow::Context;
use memchr::memmem::Finder;

use super::*;
use crate::api::Lyrics;

const LYRICS_VERSION: u32 = 5;
const LYRICS_PAGE: usize = 500;
const LYRIC_HITS: usize = 50;

type TopHit = (u8, Reverse<u32>, usize, u64, usize);

struct PartFile(PathBuf, Option<BufWriter<File>>);

impl Drop for PartFile {
    fn drop(&mut self) {
        self.1 = None;
        let _ = (!self.0.as_os_str().is_empty()).then(|| std::fs::remove_file(&self.0));
    }
}

pub(crate) type LyricHits = (Vec<Song>, Vec<LyricHit>);

#[derive(Clone)]
pub(crate) struct LyricHit {
    pub(crate) time: Option<f32>,
    pub(crate) copy: usize,
    pub(crate) words: Vec<(String, bool)>,
}

#[derive(Default)]
pub struct LyricsLoad {
    pub status: String,
    turn: u64,
    pub(super) head: String,
    pub(super) done: String,
}

pub(super) fn search_lyrics(
    data: &Trio,
    by_id: &[u32],
    head: &str,
    query: &str,
    active: impl Fn() -> bool,
) -> anyhow::Result<LyricHits> {
    let words: Vec<&str> = query.split(' ').collect();
    let mut finders: Vec<_> = words.iter().map(Finder::new).collect();
    finders.sort_unstable_by_key(|a| Reverse(a.needle().len()));
    let phrase = Finder::new(query);
    if !active() {
        return Ok(Default::default());
    }
    let file = File::open(crate::api::cache_dir("lyrics")).context("The lyrics are not ready.")?;
    let mut reader = BufReader::with_capacity(64 << 10, file);
    let mut line = Vec::with_capacity(256);
    reader.read_until(b'\n', &mut line)?;
    let has_nl = line.last() == Some(&b'\n');
    anyhow::ensure!(
        line.strip_suffix(b"\n").unwrap_or(&line) == head.as_bytes(),
        "The lyrics are not ready."
    );
    if !has_nl {
        return Ok(Default::default());
    }
    let (mut at, songs, mut hits) = (
        line.len() as u64,
        &data.2,
        Vec::<TopHit>::with_capacity(LYRIC_HITS),
    );
    let ord = |h: &TopHit| (h.0, h.1, h.2);
    loop {
        if !active() {
            return Ok(Default::default());
        }
        line.clear();
        let n = reader.read_until(b'\n', &mut line)?;
        if n == 0 {
            break;
        }
        let start = at;
        at += n as u64;
        let tab = memchr::memchr(b'\t', &line).context("A bad lyrics file")?;
        let text = &line[tab + 1..];
        let text = &text[..memchr::memchr(b'\t', text).unwrap_or(text.len())];
        if !finders.iter().all(|w| w.find(text).is_some()) {
            continue;
        }
        let rank = u8::from(words.len() > 1 && phrase.find(text).is_none());
        if hits.len() == LYRIC_HITS && hits.iter().all(|w| rank > w.0) {
            continue;
        }
        let id = std::str::from_utf8(&line[..tab])?;
        let Some(i) = catalog::find_at(songs, by_id, id, |s| &s.id) else {
            continue;
        };
        let hit = (rank, Reverse(songs[i].play_count), i, start, n);
        if let Some(old) = hits.iter_mut().find(|h| h.2 == i) {
            if (hit.0, hit.1) <= (old.0, old.1) {
                *old = hit;
            }
        } else if hits.len() < LYRIC_HITS {
            hits.push(hit);
        } else if let Some(w) = hits.iter_mut().max_by_key(|h| ord(h))
            && ord(&hit) < ord(w)
        {
            *w = hit;
        }
    }
    hits.sort_unstable();
    let mut file = reader.into_inner();
    let n = hits.len();
    let (mut found, mut shown) = (Vec::with_capacity(n), Vec::with_capacity(n));
    for (_, _, i, start, len) in hits {
        if !active() {
            return Ok(Default::default());
        }
        file.seek(SeekFrom::Start(start))?;
        line.resize(len, 0);
        file.read_exact(&mut line)?;
        let text = std::str::from_utf8(&line)?.trim_end();
        let lines = text.splitn(3, '\t').nth(2).context("A bad lyrics file")?;
        found.push(songs[i].clone());
        shown.push(best_lyric(lines, query, &words));
    }
    Ok((found, shown))
}

fn best_lyric(lines: &str, query: &str, words: &[&str]) -> LyricHit {
    let parts = lines.split('\x1f');
    let lines: Vec<_> = parts
        .map(|l| l.split_once('\x1e').unwrap_or_default())
        .collect();
    let folded: Vec<_> = lines.iter().map(|(_, t)| crate::api::fold(t)).collect();
    let (mut best, mut most, mut pair) = ((0, &lines[..1]), 0, String::new());
    for (i, span) in (1..=2).flat_map(|n| lines.windows(n).enumerate()) {
        let text = if span.len() > 1 {
            pair.clear();
            pair.extend([folded[i].as_str(), " ", folded[i + 1].as_str()]);
            pair.trim()
        } else {
            folded[i].as_str()
        };
        if text.contains(query) {
            best = (i, span);
            break;
        }
        let count = words.iter().filter(|w| text.contains(*w)).count();
        if count > most {
            (most, best) = (count, (i, span));
        }
    }
    let ((first, span), letters) = (best, query.chars().any(char::is_alphanumeric));
    let copy = folded[..first]
        .iter()
        .filter(|l| **l == folded[first])
        .count();
    let text = span
        .get(1)
        .map(|next| format!("{} / {}", span[0].1, next.1));
    let line: Vec<_> = text.as_deref().unwrap_or(span[0].1).split(' ').collect();
    let keep = |(i, w): (usize, &&str)| {
        let f = crate::api::fold(w);
        (!f.is_empty() && (!letters || f.chars().any(char::is_alphanumeric))).then_some((i, f))
    };
    let tokens: Vec<_> = line.iter().enumerate().filter_map(keep).collect();
    let mut marks = vec![false; line.len()];
    let matches = |(i, (_, t)): (usize, &(usize, String))| match i {
        _ if words.len() == 1 => t.contains(words[0]),
        0 => t.ends_with(words[0]),
        i if i + 1 == words.len() => t.starts_with(words[i]),
        _ => t == words[i],
    };
    for s in tokens
        .windows(words.len())
        .filter(|s| s.iter().enumerate().all(matches))
    {
        s.iter().for_each(|(i, _)| marks[*i] = true);
    }
    if !marks.contains(&true) {
        tokens
            .iter()
            .for_each(|(i, t)| marks[*i] = words.iter().any(|w| t.contains(*w)));
    }
    let time = span[0].0.parse::<f32>().ok().map(|ms| ms / 1000.0);
    let words = line.into_iter().map(String::from).zip(marks).collect();
    LyricHit { time, copy, words }
}

fn hit_time(lyrics: &Lyrics, hit: &LyricHit) -> Option<f32> {
    let text = hit
        .words
        .iter()
        .map(|(w, _)| w.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let want = crate::api::fold(text.split(" / ").next().unwrap_or_default());
    let want_words: HashSet<&str> = want.split(' ').collect();
    let (mut top, mut hits, mut folded) = ((false, 0), Vec::new(), String::new());
    for (time, line) in &lyrics.lines {
        let Some(time) = time else { continue };
        crate::api::fold_into(&mut folded, line);
        let n = folded.split(' ').filter(|w| want_words.contains(w)).count();
        let score = (folded == want, n);
        if n == 0 || score < top {
            continue;
        }
        if score > top {
            (top, hits) = (score, Vec::new());
        }
        hits.push(i128::from(*time) - i128::from(lyrics.offset));
    }
    let ms = match hit.time {
        Some(at) => {
            let at = (at * 1000.0).round() as i128;
            hits.into_iter().min_by_key(|&t| t.abs_diff(at))
        }
        None => hits.get(hit.copy).or_else(|| hits.last()).copied(),
    };
    ms.map(|ms| ms as f32 / 1000.0)
}

impl App {
    pub(super) fn lyrics_head(&self) -> Option<String> {
        let s = self.session.as_ref().filter(|s| s.server.native)?;
        let scan = self.catalog.as_ref()?.marks.split('\n').next()?;
        Some(format!("{LYRICS_VERSION}\t{}\t{scan}", s.server.id))
    }

    fn lyrics_fail(&mut self, verb: &str, e: impl std::fmt::Display) -> Effect {
        self.lyrics.status = format!("Could not {verb} the lyrics. {e}");
        self.lyrics.head.clear();
        None
    }

    pub(super) fn load_lyrics(&mut self) -> Effect {
        let head = self.lyrics_head();
        let head = head.filter(|_| self.cfg.settings.lyrics_search);
        if let Some(head) = &head
            && (*head == self.lyrics.head || *head == self.lyrics.done)
        {
            return None;
        }
        self.pages.stop_words();
        self.lyrics.turn += 1;
        (self.lyrics.head, self.lyrics.done) = (head.clone().unwrap_or_default(), String::new());
        let (path, turn) = (crate::api::cache_dir("lyrics"), self.lyrics.turn);
        let drop_parts = || {
            let dir = std::fs::read_dir(crate::api::cache_dir(""));
            for f in dir.into_iter().flatten().flatten() {
                if f.file_name().to_string_lossy().starts_with("lyrics.part") {
                    let _ = std::fs::remove_file(f.path());
                }
            }
        };
        if !self.cfg.settings.lyrics_search {
            self.lyrics.status.clear();
            let remove = move || (drop_parts(), std::fs::remove_file(path));
            return Some(Task::future(off(remove)).discard());
        }
        let Some(head) = head else {
            self.lyrics.status = "The lyrics load after the library index.".into();
            return None;
        };
        let read = off(move || {
            drop_parts();
            let mut lines = BufReader::new(File::open(path).ok()?).lines();
            (lines.next()?.ok()? == head).then(|| lines.count())
        });
        self.perform(read, move |a, songs| match songs {
            _ if turn != a.lyrics.turn => None,
            Some(songs) => a.lyrics_ready(songs),
            None => a.lyrics_step(turn, None, 0, 0, 0),
        })
    }

    pub(super) fn lyrics_ready(&mut self, songs: usize) -> Effect {
        self.pages.stop_words();
        self.lyrics.status = format!("The lyrics of {songs} songs are ready.");
        self.lyrics.done = take(&mut self.lyrics.head);
        for (k, c) in &mut self.pages.cache {
            c.stale |= k.starts_with("words:");
        }
        Some(self.request_all(self.page_keys()))
    }

    fn lyrics_step(
        &mut self,
        turn: u64,
        part: Option<PartFile>,
        start: usize,
        songs: usize,
        total: usize,
    ) -> Effect {
        let Some(head) = (turn == self.lyrics.turn).then(|| self.lyrics_head())? else {
            self.lyrics.head.clear();
            return None;
        };
        let part_path = crate::api::cache_dir("lyrics").with_extension(format!("part{turn}"));
        let mut part = part.unwrap_or_else(|| PartFile(part_path, None));
        let rem = total.saturating_sub(start);
        let batch = either(start > 0, rem.div_ceil(LYRICS_PAGE).clamp(1, 4), 1);
        let load = move |s: Session| async move {
            let pages = (0..batch).map(|i| s.lyrics_page(start + i * LYRICS_PAGE, LYRICS_PAGE));
            let pages = iced::futures::future::try_join_all(pages).await?;
            let write = move || {
                let out = match &mut part.1 {
                    Some(out) => out,
                    slot => {
                        std::fs::create_dir_all(part.0.parent().expect("a cache folder"))?;
                        let mut out = BufWriter::new(File::create(&part.0)?);
                        writeln!(out, "{head}")?;
                        slot.insert(out)
                    }
                };
                let (mut rows, mut total, mut found, mut more) = (0, total, 0, true);
                for (lines, count, n) in pages {
                    lines.iter().try_for_each(|line| writeln!(out, "{line}"))?;
                    (rows, found, total) = (rows + count, found + lines.len(), total.max(n));
                    if count < LYRICS_PAGE {
                        more = false;
                        break;
                    }
                }
                std::io::Result::Ok((part, rows, total, found, more))
            };
            anyhow::Ok(off(write).await?)
        };
        let sent = Instant::now();
        self.ask(load, move |a, result| {
            let (mut part, rows, total, found, more) = match result {
                _ if turn != a.lyrics.turn => return None,
                Ok(step) => step,
                Err(e) => {
                    a.lyrics_fail("load", &e);
                    return is_expired(&e).then(|| {
                        a.index_due = Some(Instant::now());
                        a.renew_session("lib".into(), sent)
                    })?;
                }
            };
            let (start, songs) = (start + rows, songs + found);
            if more && (total == 0 || start < total) {
                a.lyrics.status = format!("Loading the lyrics: {start} of {total} songs.");
                return a.lyrics_step(turn, Some(part), start, songs, total);
            }
            let finish = move || {
                let f = part.1.take().expect("lyrics part file").into_inner()?;
                f.sync_all()?;
                crate::api::trim();
                std::fs::rename(&part.0, crate::api::cache_dir("lyrics"))?;
                part.0.clear();
                std::io::Result::Ok(())
            };
            a.perform(off(finish), move |a, done| match done {
                _ if turn != a.lyrics.turn => None,
                Ok(()) => a.lyrics_ready(songs),
                Err(e) => a.lyrics_fail("save", e),
            })
        })
    }

    pub(crate) fn play_line(&mut self, key: &str, row: usize, wait: bool) -> Effect {
        let (songs, shown) = self.data::<LyricHits>(key)?;
        let (song, hit) = (songs.get(row)?, shown.get(row)?);
        let lyrics = format!("lyrics:{}", song.id);
        let all = self.data::<Vec<Lyrics>>(&lyrics);
        let synced = all.and_then(|all| all.iter().find(|l| l.synced && !l.lines.is_empty()));
        let at = if let Some(synced) = synced {
            hit_time(synced, hit)
        } else if all.is_none() && hit.time.is_none() && wait {
            let (key, id, route) = (key.to_owned(), song.id.clone(), self.route.clone());
            let (seq, now) = (self.play_seq, self.current_song().map(|s| s.id.clone()));
            let wanted = id.clone();
            let load = |s: Session| async move { s.lyrics(&wanted).await };
            return self.ask(load, move |a, all| {
                let put = a.page_loaded(lyrics, 0, any(all).map_err(|e| e.to_string()));
                let song = a.current_song().map(|s| s.id.clone());
                let same = a.play_seq == seq && a.route == route && song == now;
                let row = a
                    .data::<LyricHits>(&key)
                    .filter(|_| same)
                    .and_then(|(s, _)| s.iter().position(|s| s.id == id));
                batch![put, row.and_then(|row| a.play_line(&key, row, false))]
            });
        } else {
            hit.time
        }
        .map(|at| (at + self.cfg.settings.lyrics_offset).max(0.0));
        let no_dialog = self.modal.is_none();
        let play = if self.loaded && self.current_song().is_some_and(|s| s.id == song.id) {
            self.play_here(at)
        } else {
            let at = at.unwrap_or(0.0);
            self.handle(Message::Play(songs.clone(), row, "Lyrics".into(), at))
        };
        if no_dialog && let Some(held) = self.held_message.take_if(|_| self.modal.is_some()) {
            let open = task(move |a| batch![a.handle(held.clone()), a.nav("lyrics".into())]);
            self.held_message = Some(open);
        }
        let nav = self.modal.is_none().then(|| self.nav("lyrics".into()));
        batch![play, nav.flatten()]
    }
}
