use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

use anyhow::Context;
use memchr::memmem::Finder;

use super::*;
use crate::api::Lyrics;

const LYRICS_VERSION: u32 = 5;
const LYRICS_PAGE: usize = 500;
const LYRIC_HITS: usize = 50;
const CACHE_ROWS_CAP: usize = 16_384;
const CACHE_TEXT_CAP: usize = 4 << 20;
const UNRESOLVED: u32 = u32::MAX;
const MISSING: u32 = u32::MAX - 1;

type TopHit = (u8, Reverse<u32>, usize, u64, usize);
type Narrow = (String, Vec<(u32, u64, u32, u32)>, Vec<u8>);

#[derive(PartialEq, Eq)]
struct LyricsKey {
    path: PathBuf,
    head: String,
    meta: (u64, Option<SystemTime>, (u64, u64)),
    sample: [u8; 64],
    songs: (usize, Option<Id>, Option<Id>, Option<Id>),
}

struct LyricsCache(LyricsKey, Vec<u32>, Option<Arc<Narrow>>);

static LYRICS_CACHE: Mutex<Option<LyricsCache>> = Mutex::new(None);

fn clear_lyrics_cache() {
    *LYRICS_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn push_lyric_hit(hits: &mut BinaryHeap<TopHit>, hit: TopHit) {
    let key = |h: &TopHit| (h.0, h.1, h.2);
    if hits.len() == LYRIC_HITS && hits.peek().is_some_and(|w| key(&hit) > key(w)) {
        return;
    }
    if hits.iter().any(|h| h.2 == hit.2) {
        let mut items: Vec<_> = hits.drain().collect();
        if let Some(old) = items.iter_mut().find(|h| h.2 == hit.2)
            && (hit.0, hit.1) <= (old.0, old.1)
        {
            *old = hit;
        }
        return hits.extend(items);
    }
    if hits.len() < LYRIC_HITS {
        hits.push(hit);
    } else if let Some(mut worst) = hits.peek_mut() {
        *worst = hit;
    }
}

fn read_some(file: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    loop {
        match file.read(buf) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            res => return res,
        }
    }
}

fn song_at_hint(songs: &[Song], by_id: &[u32], id: &str, hint: &mut usize) -> Option<usize> {
    let end = (*hint + 4).min(by_id.len());
    for (off, &idx) in by_id[*hint..end].iter().enumerate() {
        match (*songs[idx as usize].id).cmp(id) {
            std::cmp::Ordering::Equal => {
                *hint += off + 1;
                return Some(idx as usize);
            }
            std::cmp::Ordering::Greater => break,
            std::cmp::Ordering::Less => {}
        }
    }
    let at = by_id
        .binary_search_by(|&i| (*songs[i as usize].id).cmp(id))
        .ok()?;
    *hint = at + 1;
    Some(by_id[at] as usize)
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
        return Ok(LyricHits::default());
    }
    let path = crate::api::cache_dir("lyrics");
    let mut file = File::open(&path).context("The lyrics are not ready.")?;
    let meta = file.metadata()?;
    let (mut probe, mut probe_len) = ([0u8; 256], 0usize);
    while probe_len < probe.len() {
        match read_some(&mut file, &mut probe[probe_len..])? {
            0 => break,
            n => probe_len += n,
        }
    }
    if probe_len == 0 {
        return Ok(LyricHits::default());
    }
    let header_nl = memchr::memchr(b'\n', &probe[..probe_len]);
    if header_nl.is_some() || probe_len < probe.len() {
        let end = header_nl.unwrap_or(probe_len);
        anyhow::ensure!(
            &probe[..end] == head.as_bytes(),
            "The lyrics are not ready."
        );
        if header_nl.is_none() {
            return Ok(LyricHits::default());
        }
    }
    let sample_src = header_nl.map_or(&probe[..probe_len], |nl| &probe[nl + 1..probe_len]);
    let mut sample = [0u8; 64];
    let copy = sample_src.len().min(sample.len());
    sample[..copy].copy_from_slice(&sample_src[..copy]);
    #[cfg(unix)]
    let dev_ino = {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    };
    #[cfg(not(unix))]
    let dev_ino = (0, 0);
    let songs = &data.2;
    let key = LyricsKey {
        path,
        head: head.to_owned(),
        meta: (meta.len(), meta.modified().ok(), dev_ino),
        sample,
        songs: (
            songs.len(),
            songs.first().map(|s| s.id.clone()),
            songs.get(songs.len() / 2).map(|s| s.id.clone()),
            songs.last().map(|s| s.id.clone()),
        ),
    };
    let can_narrow = |prev: &str| {
        !prev.is_empty() && prev.split(' ').all(|p| words.iter().any(|q| q.contains(p)))
    };
    let (narrow, mut line_songs) = {
        let mut guard = LYRICS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_mut().filter(|c| c.0 == key) {
            Some(c) => {
                let narrow = c.2.as_ref().filter(|n| can_narrow(&n.0)).cloned();
                let ids = if narrow.is_none() {
                    take(&mut c.1)
                } else {
                    Vec::new()
                };
                (narrow, ids)
            }
            None => (None, Vec::new()),
        }
    };
    let mut hits: BinaryHeap<TopHit> = BinaryHeap::with_capacity(LYRIC_HITS);
    if let Some(prev) = narrow {
        let (mut next_rows, mut next_text, mut prev_end) = (Vec::new(), Vec::new(), 0usize);
        for &(song_idx, start, len, text_end) in &prev.1 {
            if !active() {
                return Ok(LyricHits::default());
            }
            let text = &prev.2[prev_end..text_end as usize];
            prev_end = text_end as usize;
            if finders.iter().all(|w| w.find(text).is_some()) {
                let rank = u8::from(words.len() > 1 && phrase.find(text).is_none());
                let i = song_idx as usize;
                push_lyric_hit(
                    &mut hits,
                    (rank, Reverse(songs[i].play_count), i, start, len as usize),
                );
                next_text.extend_from_slice(text);
                next_rows.push((song_idx, start, len, next_text.len() as u32));
            }
        }
        let next = Arc::new((query.to_owned(), next_rows, next_text));
        let mut guard = LYRICS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = guard.as_mut().filter(|c| c.0 == key) {
            c.2 = Some(next);
        }
    } else {
        let (mut next_rows, mut next_text, mut collect) = (Vec::new(), Vec::new(), true);
        let (mut row, mut hint, mut scratch) = (0usize, 0usize, Vec::new());
        let mut at = header_nl.map_or_else(
            || {
                scratch.extend_from_slice(&probe[..probe_len]);
                0
            },
            |nl| (nl + 1) as u64,
        );
        let mut scan_line = |line: &[u8], start: u64| -> anyhow::Result<bool> {
            if !active() {
                return Ok(false);
            }
            if start == 0 {
                let header = line.strip_suffix(b"\n").unwrap_or(line);
                anyhow::ensure!(header == head.as_bytes(), "The lyrics are not ready.");
                return Ok(true);
            }
            let idx = row;
            row += 1;
            let tab = memchr::memchr(b'\t', line).context("A bad lyrics file")?;
            let text = &line[tab + 1..];
            let text = &text[..memchr::memchr(b'\t', text).unwrap_or(text.len())];
            if !finders.iter().all(|w| w.find(text).is_some()) {
                return Ok(true);
            }
            let rank = u8::from(words.len() > 1 && phrase.find(text).is_none());
            if !collect && hits.len() == LYRIC_HITS && hits.peek().is_some_and(|w| rank > w.0) {
                return Ok(true);
            }
            let found = match line_songs.get(idx).copied().unwrap_or(UNRESOLVED) {
                UNRESOLVED => {
                    let hit =
                        song_at_hint(songs, by_id, std::str::from_utf8(&line[..tab])?, &mut hint);
                    if line_songs.len() <= idx {
                        line_songs.resize(idx + 1, UNRESOLVED);
                    }
                    line_songs[idx] = hit.map_or(MISSING, |i| i as u32);
                    hit
                }
                MISSING => None,
                i => Some(i as usize),
            };
            if let Some(i) = found {
                push_lyric_hit(
                    &mut hits,
                    (rank, Reverse(songs[i].play_count), i, start, line.len()),
                );
                if collect {
                    let fits = next_rows.len() < CACHE_ROWS_CAP
                        && next_text.len().saturating_add(text.len()) <= CACHE_TEXT_CAP
                        && u32::try_from(line.len()).is_ok();
                    if fits {
                        next_text.extend_from_slice(text);
                        next_rows.push((
                            i as u32,
                            start,
                            line.len() as u32,
                            next_text.len() as u32,
                        ));
                    } else {
                        (collect, next_rows, next_text) = (false, Vec::new(), Vec::new());
                    }
                }
            }
            Ok(true)
        };
        let mut feed = |avail: &[u8]| -> anyhow::Result<bool> {
            let mut off = 0;
            if !scratch.is_empty() {
                let Some(nl) = memchr::memchr(b'\n', avail) else {
                    scratch.extend_from_slice(avail);
                    return Ok(true);
                };
                scratch.extend_from_slice(&avail[..=nl]);
                if !scan_line(&scratch, at)? {
                    return Ok(false);
                }
                at += scratch.len() as u64;
                scratch.clear();
                off = nl + 1;
            }
            while let Some(nl) = memchr::memchr(b'\n', &avail[off..]) {
                let line = &avail[off..off + nl + 1];
                if !scan_line(line, at)? {
                    return Ok(false);
                }
                at += line.len() as u64;
                off += nl + 1;
            }
            scratch.extend_from_slice(&avail[off..]);
            Ok(true)
        };
        let mut completed =
            header_nl.is_none() || feed(&probe[header_nl.unwrap_or(0) + 1..probe_len])?;
        if completed && probe_len == probe.len() {
            let mut chunk = vec![0u8; 1 << 16];
            loop {
                let n = read_some(&mut file, &mut chunk)?;
                if n == 0 || !feed(&chunk[..n])? {
                    completed &= n == 0;
                    break;
                }
            }
        }
        if completed && !scratch.is_empty() {
            completed = scan_line(&scratch, at)?;
        }
        let narrow =
            completed.then(|| collect.then(|| Arc::new((query.to_owned(), next_rows, next_text))));
        let mut guard = LYRICS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_mut().filter(|c| c.0 == key) {
            Some(c) => {
                if line_songs.len() >= c.1.len() {
                    c.1 = line_songs;
                }
                if let Some(narrow) = narrow {
                    c.2 = narrow;
                }
            }
            None => *guard = Some(LyricsCache(key, line_songs, narrow.flatten())),
        }
        if !completed {
            return Ok(LyricHits::default());
        }
    }
    let (mut found, mut shown, mut buf) = (
        Vec::with_capacity(hits.len()),
        Vec::with_capacity(hits.len()),
        Vec::new(),
    );
    for (_, _, i, start, len) in hits.into_sorted_vec() {
        if !active() {
            return Ok(LyricHits::default());
        }
        file.seek(SeekFrom::Start(start))?;
        buf.resize(len, 0);
        file.read_exact(&mut buf)?;
        let text = std::str::from_utf8(&buf)?.trim_end();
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
    let (first, span) = best;
    let (time, line) = span[0];
    let prev = &folded[..first];
    let copy = prev.iter().filter(|l| **l == folded[first]).count();
    let text = span.get(1).map(|next| format!("{line} / {}", next.1));
    let line: Vec<_> = text.as_deref().unwrap_or(line).split(' ').collect();
    let letters = query.chars().any(char::is_alphanumeric);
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
    for span in tokens.windows(words.len()) {
        if span.iter().enumerate().all(matches) {
            span.iter().for_each(|(i, _)| marks[*i] = true);
        }
    }
    if !marks.contains(&true) {
        for (i, text) in tokens {
            marks[i] = words.iter().any(|word| text.contains(*word));
        }
    }
    let time = time.parse::<f32>().ok().map(|ms| ms / 1000.0);
    let words = line.into_iter().map(String::from).zip(marks).collect();
    LyricHit { time, copy, words }
}

fn hit_time(lyrics: &Lyrics, hit: &LyricHit) -> Option<f32> {
    let words = hit.words.iter().map(|(w, _)| w.as_str());
    let text = words.collect::<Vec<_>>().join(" ");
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
            top = score;
            hits.clear();
        }
        hits.push(i128::from(*time) - i128::from(lyrics.offset));
    }
    let time = match hit.time {
        Some(at) => {
            let at = (at * 1000.0).round() as i128;
            hits.into_iter().min_by_key(|&t| t.abs_diff(at))
        }
        None => hits.get(hit.copy).or_else(|| hits.last()).copied(),
    };
    time.map(|ms| ms as f32 / 1000.0)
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
        clear_lyrics_cache();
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
        clear_lyrics_cache();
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
        out: Option<BufWriter<File>>,
        start: usize,
        songs: usize,
        total: usize,
    ) -> Effect {
        let Some(head) = (turn == self.lyrics.turn).then(|| self.lyrics_head())? else {
            self.lyrics.head.clear();
            return None;
        };
        let part = crate::api::cache_dir("lyrics").with_extension(format!("part{turn}"));
        let file = part.clone();
        let rem = total.saturating_sub(start);
        let batch = either(start > 0, rem.div_ceil(LYRICS_PAGE).clamp(1, 4), 1);
        let load = move |s: Session| async move {
            let pages = (0..batch).map(|i| s.lyrics_page(start + i * LYRICS_PAGE, LYRICS_PAGE));
            let pages = iced::futures::future::try_join_all(pages).await?;
            let write = move || {
                let mut out = match out {
                    Some(out) => out,
                    None => {
                        std::fs::create_dir_all(file.parent().expect("a cache folder"))?;
                        let mut out = BufWriter::new(File::create(file)?);
                        writeln!(out, "{head}")?;
                        out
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
                std::io::Result::Ok((out, rows, total, found, more))
            };
            anyhow::Ok(off(write).await?)
        };
        let sent = Instant::now();
        self.ask(load, move |a, result| {
            let remove = |part| Task::future(off(move || std::fs::remove_file(part))).discard();
            let (out, rows, total, found, more) = match result {
                _ if turn != a.lyrics.turn => return Some(remove(part)),
                Ok(step) => step,
                Err(e) => {
                    a.lyrics_fail("load", &e);
                    let renew = is_expired(&e).then(|| {
                        a.index_due = Some(Instant::now());
                        a.renew_session("lib".into(), sent)
                    });
                    return batch![remove(part), renew.flatten()];
                }
            };
            let (start, songs) = (start + rows, songs + found);
            if more && (total == 0 || start < total) {
                a.lyrics.status = format!("Loading the lyrics: {start} of {total} songs.");
                return a.lyrics_step(turn, Some(out), start, songs, total);
            }
            let finish = move || {
                let save = || {
                    out.into_inner()?.sync_all()?;
                    crate::api::trim();
                    std::fs::rename(&part, crate::api::cache_dir("lyrics"))
                };
                save().inspect_err(|_| drop(std::fs::remove_file(&part)))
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
                let all = all.map(|all| Arc::new(all) as AnyData);
                let put = a.page_loaded(lyrics, 0, all.map_err(|e| e.to_string()));
                let song = a.current_song().map(|s| s.id.clone());
                let same = a.play_seq == seq && a.route == route && song == now;
                let row = a.data::<LyricHits>(&key).filter(|_| same);
                let row = row.and_then(|(s, _)| s.iter().position(|s| s.id == id));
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
            let open = task(move |a| batch![a.update(held.clone()), a.nav("lyrics".into())]);
            self.held_message = Some(open);
        }
        let nav = self.modal.is_none().then(|| self.nav("lyrics".into()));
        batch![play, nav.flatten()]
    }
}
