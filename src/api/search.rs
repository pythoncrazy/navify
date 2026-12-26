use std::cmp::Reverse;
use std::collections::BinaryHeap;

use icu_normalizer::DecomposingNormalizerBorrowed;
use memchr::memmem::Finder;

use super::Trio;

type Hit = (u8, Reverse<u32>, usize);

fn push_hit(hits: &mut BinaryHeap<Hit>, limit: usize, hit: Hit) {
    if hits.len() < limit {
        hits.push(hit);
    } else if let Some(mut worst) = hits.peek_mut()
        && hit < *worst
    {
        *worst = hit;
    }
}

fn starts_a_word(f: &Finder<'_>, name: &[u8]) -> bool {
    let mut off = 0;
    while let Some(pos) = f.find(&name[off..]) {
        let at = off + pos;
        if at == 0 || name[at - 1] == b' ' {
            return true;
        }
        let Some(sp) = memchr::memchr(b' ', &name[at..]) else {
            return false;
        };
        off = at + sp + 1;
    }
    false
}

pub struct Index(pub(crate) String, pub(crate) Vec<u32>);

pub type Hay = [Index; 3];

impl Index {
    pub(crate) fn new<'a>(rows: impl Iterator<Item = [&'a str; 3]>) -> Self {
        let cap = rows.size_hint().0.saturating_mul(64);
        Self::with_cap(rows, cap, ' ')
    }

    pub(crate) fn separated<'a>(rows: impl Iterator<Item = [&'a str; 3]>) -> Self {
        let cap = rows.size_hint().0.saturating_mul(64);
        Self::with_cap(rows, cap, '\n')
    }

    fn with_cap<'a>(rows: impl Iterator<Item = [&'a str; 3]>, bytes: usize, sep: char) -> Self {
        let mut ends = Vec::with_capacity(rows.size_hint().0);
        let mut text = String::with_capacity(bytes);
        let (mut cache, mut seen) = (String::new(), hashbrown::HashMap::new());
        for [name, artist, album] in rows {
            append_folded(&mut text, name);
            text.push('\n');
            for (i, field) in [artist, album].into_iter().enumerate() {
                if i == 1 {
                    text.push(sep);
                }
                if field.is_empty() {
                    continue;
                }
                let (s, e) = *seen
                    .entry((field.as_ptr(), field.len()))
                    .or_insert_with(|| {
                        let s = cache.len();
                        append_folded(&mut cache, field);
                        (s, cache.len())
                    });
                text.push_str(&cache[s..e]);
            }
            ends.push(text.len() as u32);
        }
        if text.capacity() - text.len() > 64 << 10 {
            text.shrink_to_fit();
        }
        Self(text, ends)
    }

    pub(crate) fn find_rows(&self, query: &str) -> Vec<u32> {
        let finder = Finder::new(query);
        let (bytes, len) = (self.0.as_bytes(), query.len());
        let (mut rows, mut at, mut next) = (Vec::new(), 0usize, 0usize);
        while let Some(pos) = finder.find(&bytes[at..]) {
            let found = at + pos;
            let row = match (self.1[next] as usize) > found {
                true => next,
                false => next + self.1[next..].partition_point(|&e| e as usize <= found),
            };
            next = row + 1;
            at = self.1[row] as usize;
            if found + len <= at {
                rows.push(row as u32);
            }
        }
        rows
    }

    pub(crate) fn row_has(&self, row: u32, finder: &Finder<'_>) -> bool {
        let row = row as usize;
        let start = row.checked_sub(1).map_or(0, |p| self.1[p] as usize);
        finder
            .find(&self.0.as_bytes()[start..self.1[row] as usize])
            .is_some()
    }

    pub(crate) fn best<T: Clone>(
        &self,
        rows: &[T],
        query: &str,
        limit: usize,
        plays: impl Fn(&T) -> u32,
    ) -> Vec<T> {
        if limit == 0 {
            return Vec::new();
        }
        let (mut words, mut anchor, multi) = (Vec::new(), 0, query.contains(' '));
        for w in query.split(' ').filter(|_| multi) {
            if !words.contains(&w) {
                if words.get(anchor).is_none_or(|a: &&str| w.len() >= a.len()) {
                    anchor = words.len();
                }
                words.push(w);
            }
        }
        let finders: Vec<_> = words.iter().map(Finder::new).collect();
        let qf = Finder::new(query);
        let finder = finders.get(anchor).unwrap_or(&qf);
        let anchor_len = finder.needle().len();
        let bytes = self.0.as_bytes();
        let (mut at, mut next) = (0usize, 0usize);
        let mut hits: BinaryHeap<Hit> = BinaryHeap::with_capacity(limit);
        while let Some(pos) = finder.find(&bytes[at..]) {
            let found = at + pos;
            let row = match (self.1[next] as usize) > found {
                true => next,
                false => next + self.1[next..].partition_point(|&e| e as usize <= found),
            };
            let start = row.checked_sub(1).map_or(0, |i| self.1[i] as usize);
            next = row + 1;
            at = self.1[row] as usize;
            if found + anchor_len > at {
                continue;
            }
            let p = plays(&rows[row]);
            let cap = match hits.peek().filter(|_| hits.len() == limit) {
                None => 5,
                Some(&(r, Reverse(wp), _)) if p > wp => r,
                Some(&(r, ..)) if r > 0 => r - 1,
                _ => continue,
            };
            let row_bytes = &bytes[start..at];
            let other = |(i, f): (usize, &Finder<'_>)| i == anchor || f.find(row_bytes).is_some();
            let r = if let Some(rest) = row_bytes.strip_prefix(query.as_bytes()) {
                let r = u8::from(!(rest.is_empty() || rest[0] == b'\n'));
                if r <= cap { r } else { continue }
            } else if cap < 2 || (multi && !finders.iter().enumerate().all(other)) {
                continue;
            } else {
                let nl = memchr::memchr(b'\n', row_bytes).unwrap_or(row_bytes.len());
                let name = &row_bytes[..nl];
                let in_name = !multi && found + anchor_len <= start + nl;
                match () {
                    _ if !multi && found >= start + nl && cap == 5 => 5,
                    _ if !multi && found >= start + nl => continue,
                    _ if starts_a_word(&qf, name) => 2,
                    _ if cap < 3 => continue,
                    _ if multi && finders.iter().all(|f| starts_a_word(f, name)) => 3,
                    _ if cap < 4 => continue,
                    _ if in_name || qf.find(name).is_some() => 4,
                    _ if cap == 5 => 5,
                    _ => continue,
                }
            };
            push_hit(&mut hits, limit, (r, Reverse(p), row));
        }
        let hits = hits.into_sorted_vec();
        hits.into_iter().map(|(_, _, i)| rows[i].clone()).collect()
    }
}

pub(crate) fn latin(c: char) -> Option<&'static str> {
    let pairs = "ßss æae œoe þth øo đd ðd łl ıi ςσ";
    (!c.is_ascii()).then(|| pairs.split(' ').find_map(|p| p.strip_prefix(c)))?
}

fn append_folded(out: &mut String, s: &str) {
    let start = out.len();
    if s.is_ascii() {
        let mut space = false;
        for &b in s.as_bytes() {
            if b.is_ascii_alphanumeric() {
                if std::mem::take(&mut space) {
                    out.push(' ');
                }
                out.push(b.to_ascii_lowercase() as char);
            } else if matches!(b, b' ' | 0x09..=0x0d) && out.len() > start {
                space = true;
            }
        }
    } else {
        let put = |c: char| match c {
            _ if let Some(plain) = latin(c) => out.push_str(plain),
            _ if c.is_alphanumeric() || matches!(c, '\u{3099}' | '\u{309a}') => out.push(c),
            _ if c.is_whitespace() && out.len() > start && !out.ends_with(' ') => out.push(' '),
            _ => {}
        };
        let chars = DecomposingNormalizerBorrowed::new_nfkd().normalize_iter(s.chars());
        chars.flat_map(char::to_lowercase).for_each(put);
    }
    if out.len() == start {
        out.extend(s.split_whitespace().flat_map(|w| [w, " "]));
    }
    if out.len() > start && out.ends_with(' ') {
        out.pop();
    }
}

pub(crate) fn fold_into(out: &mut String, s: &str) {
    out.clear();
    append_folded(out, s);
}

pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    append_folded(&mut out, s);
    out
}

pub fn hay((artists, albums, songs): &Trio) -> Hay {
    [
        Index::new(artists.iter().map(|a| [&*a.name, "", ""])),
        Index::with_cap(
            albums.iter().map(|a| [&*a.name, &*a.artist, ""]),
            albums
                .iter()
                .map(|a| a.name.len() + a.artist.len() + 2)
                .sum(),
            ' ',
        ),
        Index::with_cap(
            songs.iter().map(|s| [&*s.title, &*s.artist, &*s.album]),
            songs
                .iter()
                .map(|s| s.title.len() + s.artist.len() + s.album.len() + 2)
                .sum(),
            ' ',
        ),
    ]
}

pub(crate) fn top<T>(
    rows: &[T],
    limit: usize,
    ranks: impl Iterator<Item = (usize, u8)>,
    plays: impl Fn(&T) -> u32,
) -> impl Iterator<Item = usize> {
    let mut hits = BinaryHeap::new();
    for (i, rank) in ranks {
        push_hit(&mut hits, limit, (rank, Reverse(plays(&rows[i])), i));
    }
    hits.into_sorted_vec().into_iter().map(|(_, _, i)| i)
}

pub fn rank(row: &str, query: &str) -> Option<u8> {
    if let Some(rest) = row.strip_prefix(query) {
        return Some(u8::from(!(rest.is_empty() || rest.starts_with('\n'))));
    }
    if !query.split(' ').all(|word| row.contains(word)) {
        return None;
    }
    let name = row.split('\n').next().unwrap_or_default();
    let word = |text: &str| starts_a_word(&Finder::new(text), name.as_bytes());
    Some(match () {
        _ if word(query) => 2,
        _ if query.contains(' ') && query.split(' ').all(word) => 3,
        _ => 4 + u8::from(!name.contains(query)),
    })
}

pub fn find((artists, albums, songs): &Trio, hay: &Hay, query: &str, limit: usize) -> Trio {
    let query = &*fold(query);
    if query.is_empty() || limit == 0 {
        return Trio::default();
    }
    let [by_artist, by_album, by_song] = hay;
    (
        by_artist.best(artists, query, limit, |a| a.album_count),
        by_album.best(albums, query, limit, |a| a.play_count),
        by_song.best(songs, query, limit, |s| s.play_count),
    )
}
