use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};

use anyhow::Context;
use memchr::memmem::Finder;

use super::*;
use crate::api::Lyrics;

const LYRICS_VERSION: u32 = 5;
const LYRICS_PAGE: usize = 500;
const LYRIC_HITS: usize = 50;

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
    finders.sort_unstable_by_key(|f| Reverse(f.needle().len()));
    let phrase = Finder::new(query);
    if !active() {
        return Ok(LyricHits::default());
    }
    let file = File::open(crate::api::cache_dir("lyrics"));
    let file = file.context("The lyrics are not ready.")?;
    let mut file = BufReader::with_capacity(1 << 16, file);
    let (mut buf, mut at) = (Vec::new(), 0);
    let songs = &data.2;
    let mut hits: BinaryHeap<(u8, Reverse<u32>, usize, u64, usize)> =
        BinaryHeap::with_capacity(LYRIC_HITS);
    while file.read_until(b'\n', &mut buf)? > 0 {
        if !active() {
            return Ok(LyricHits::default());
        }
        let start = at;
        at += buf.len() as u64;
        if start == 0 {
            let header = buf.strip_suffix(b"\n").unwrap_or(&buf);
            anyhow::ensure!(header == head.as_bytes(), "The lyrics are not ready.");
        } else {
            let tab = memchr::memchr(b'\t', &buf).context("A bad lyrics file")?;
            let text = &buf[tab + 1..];
            let text = &text[..memchr::memchr(b'\t', text).unwrap_or(text.len())];
            if finders.iter().all(|word| word.find(text).is_some()) {
                let rank = u8::from(words.len() > 1 && phrase.find(text).is_none());
                let keep =
                    hits.len() < LYRIC_HITS || hits.peek().is_some_and(|worst| rank <= worst.0);
                if keep {
                    let id = std::str::from_utf8(&buf[..tab])?;
                    if let Ok(found) = by_id.binary_search_by(|&i| (*songs[i as usize].id).cmp(id))
                    {
                        let i = by_id[found] as usize;
                        let hit = (rank, Reverse(songs[i].play_count), i, start, buf.len());
                        if hits.len() < LYRIC_HITS {
                            hits.push(hit);
                        } else if let Some(mut worst) = hits.peek_mut()
                            && hit < *worst
                        {
                            *worst = hit;
                        }
                    }
                }
            }
        }
        buf.clear();
    }
    let best = hits.into_sorted_vec();
    let mut found = Vec::with_capacity(best.len());
    let mut shown = Vec::with_capacity(best.len());
    let raw = file.get_mut();
    for (_, _, i, start, len) in best {
        if !active() {
            return Ok(LyricHits::default());
        }
        raw.seek(SeekFrom::Start(start))?;
        buf.resize(len, 0);
        raw.read_exact(&mut buf)?;
        let text = std::str::from_utf8(&buf)?.trim_end();
        let lines = text.splitn(3, '\t').nth(2).context("A bad lyrics file")?;
        found.push(songs[i].clone());
        shown.push(best_lyric(lines, query, &words));
    }
    Ok((found, shown))
}

fn best_lyric(lines: &str, query: &str, words: &[&str]) -> LyricHit {
    let lines = lines.split('\x1f').map(|line| line.split_once('\x1e'));
    let lines: Vec<_> = lines.map(Option::unwrap_or_default).collect();
    let folded: Vec<_> = lines
        .iter()
        .map(|(_, text)| crate::api::fold(text))
        .collect();
    let mut pair = String::new();
    let mut best = (0, &lines[..1]);
    let mut most = 0;
    for (i, span) in (1..=2).flat_map(|n| lines.windows(n).enumerate()) {
        let text = match span.len() {
            1 => folded[i].as_str(),
            _ => match (folded[i].as_str(), folded[i + 1].as_str()) {
                ("", b) => b,
                (a, "") => a,
                (a, b) => {
                    pair.clear();
                    pair.extend([a, " ", b]);
                    &pair
                }
            },
        };
        if text.contains(query) {
            best = (i, span);
            break;
        }
        let count = words.iter().filter(|w| text.contains(*w)).count();
        if count > most {
            most = count;
            best = (i, span);
        }
    }
    let (first, span) = best;
    let (time, line) = span[0];
    let copy = folded[..first]
        .iter()
        .filter(|l| **l == folded[first])
        .count();
    let text = span.get(1).map(|next| format!("{line} / {}", next.1));
    let ms = time.parse::<f32>().ok();
    let line: Vec<_> = text.as_deref().unwrap_or(line).split(' ').collect();
    let letters = query.chars().any(char::is_alphanumeric);
    let tokens = line.iter().enumerate().filter_map(|(i, word)| {
        let folded = crate::api::fold(word);
        let keep = !folded.is_empty() && (!letters || folded.chars().any(char::is_alphanumeric));
        keep.then_some((i, folded))
    });
    let tokens: Vec<_> = tokens.collect();
    let mut marks = vec![false; line.len()];
    let matches = |i, text: &str| match i {
        _ if words.len() == 1 => text.contains(words[0]),
        0 => text.ends_with(words[0]),
        i if i + 1 == words.len() => text.starts_with(words[i]),
        _ => text == words[i],
    };
    for span in tokens.windows(words.len()) {
        let mut parts = span.iter().enumerate();
        if parts.all(|(i, (_, text))| matches(i, text)) {
            for (i, _) in span {
                marks[*i] = true;
            }
        }
    }
    if !marks.contains(&true) {
        for (i, text) in tokens {
            marks[i] = words.iter().any(|word| text.contains(*word));
        }
    }
    LyricHit {
        time: ms.map(|ms| ms / 1000.0),
        copy,
        words: line.into_iter().map(String::from).zip(marks).collect(),
    }
}

fn hit_time(lyrics: &Lyrics, hit: &LyricHit) -> Option<f32> {
    let words = hit.words.iter().map(|(word, _)| word.as_str());
    let text = words.collect::<Vec<_>>().join(" ");
    let want = crate::api::fold(text.split(" / ").next().unwrap_or_default());
    let likeness = |line: &str| {
        let line = crate::api::fold(line);
        let common = line.split(' ').filter(|w| want.split(' ').any(|v| v == *w));
        (line == want, common.count())
    };
    let lines = lyrics.lines.iter();
    let lines = lines.filter_map(|(time, line)| {
        let ms = i128::from((*time)?) - i128::from(lyrics.offset);
        Some((ms, likeness(line)))
    });
    let lines: Vec<_> = lines.collect();
    let top = lines.iter().map(|l| l.1).max().filter(|&(_, n)| n > 0);
    let mut hits = lines.iter().filter(|l| Some(l.1) == top).map(|l| l.0);
    let time = match hit.time {
        Some(at) => hits.min_by_key(|&time| time.abs_diff((at * 1000.0).round() as i128)),
        None => hits.clone().nth(hit.copy).or_else(|| hits.next_back()),
    };
    time.map(|ms| ms as f32 / 1000.0)
}

impl App {
    pub(super) fn lyrics_head(&self) -> Option<String> {
        let s = self.session.as_ref().filter(|s| s.server.native)?;
        let scan = self.catalog.as_ref()?.marks.split('\n').next()?;
        Some(format!("{LYRICS_VERSION}\t{}\t{scan}", s.server.id))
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
            let dir = crate::api::cache_dir("");
            for file in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let name = file.file_name();
                if name.to_string_lossy().starts_with("lyrics.part") {
                    let _ = std::fs::remove_file(file.path());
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
        self.lyrics.done = std::mem::take(&mut self.lyrics.head);
        let pages = self.pages.cache.iter_mut();
        let words = pages.filter(|(key, _)| key.starts_with("words:"));
        words.for_each(|(_, cached)| cached.stale = true);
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
        if turn != self.lyrics.turn {
            return None;
        }
        let Some(head) = self.lyrics_head() else {
            self.lyrics.head.clear();
            return None;
        };
        let part = crate::api::cache_dir("lyrics").with_extension(format!("part{turn}"));
        let file = part.clone();
        let batch = if start > 0 && total > start {
            (total - start).div_ceil(LYRICS_PAGE).min(4)
        } else {
            1
        };
        let load = move |s: Session| async move {
            let pages = iced::futures::future::try_join_all(
                (0..batch).map(|i| s.lyrics_page(start + i * LYRICS_PAGE, LYRICS_PAGE)),
            )
            .await?;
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
                for (lines, count, page_total) in pages {
                    lines.iter().try_for_each(|line| writeln!(out, "{line}"))?;
                    rows += count;
                    found += lines.len();
                    total = total.max(page_total);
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
                    a.lyrics.status = format!("Could not load the lyrics. {e}");
                    a.lyrics.head.clear();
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
            let path = crate::api::cache_dir("lyrics");
            let finish = move || {
                let save = || {
                    out.into_inner()?.sync_all()?;
                    crate::api::trim();
                    std::fs::rename(&part, path)
                };
                save().inspect_err(|_| drop(std::fs::remove_file(&part)))
            };
            a.perform(off(finish), move |a, done| match done {
                _ if turn != a.lyrics.turn => None,
                Ok(()) => a.lyrics_ready(songs),
                Err(e) => {
                    a.lyrics.status = format!("Could not save the lyrics. {e}");
                    a.lyrics.head.clear();
                    None
                }
            })
        })
    }

    pub(crate) fn play_line(&mut self, key: &str, row: usize, wait: bool) -> Effect {
        let (songs, shown) = self.data::<LyricHits>(key)?;
        let (song, hit) = (songs.get(row)?, shown.get(row)?);
        let lyrics = format!("lyrics:{}", song.id);
        let all = self.data::<Vec<Lyrics>>(&lyrics);
        let synced = all.and_then(|all| all.iter().find(|l| l.synced && !l.lines.is_empty()));
        let lag = self.cfg.settings.lyrics_offset;
        let at = if let Some(synced) = synced {
            hit_time(synced, hit).map(|at| at + lag)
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
                let row = row.and_then(|(songs, _)| songs.iter().position(|s| s.id == id));
                batch![put, row.and_then(|row| a.play_line(&key, row, false))]
            });
        } else {
            hit.time.map(|at| at + lag)
        };
        let at = at.map(|at| at.max(0.0));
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
