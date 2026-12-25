use std::cmp::Reverse;
use std::collections::BinaryHeap;

use icu_normalizer::DecomposingNormalizerBorrowed;

use super::Trio;

pub struct Index {
    text: String,
    ends: Vec<u32>,
}

pub type Hay = [Index; 3];

impl Index {
    fn new<'a>(rows: impl Iterator<Item = [&'a str; 3]>) -> Self {
        let mut ends = Vec::with_capacity(rows.size_hint().0);
        let mut text = String::new();
        for [name, artist, album] in rows {
            append_folded(&mut text, name);
            text.push('\n');
            append_folded(&mut text, artist);
            text.push(' ');
            append_folded(&mut text, album);
            ends.push(text.len() as u32);
        }
        text.shrink_to_fit();
        Self { text, ends }
    }

    fn best<T: Clone>(
        &self,
        rows: &[T],
        query: &str,
        limit: usize,
        plays: impl Fn(&T) -> u32,
    ) -> Vec<T> {
        if limit == 0 {
            return Vec::new();
        }
        let multi = query.contains(' ');
        let mut words = Vec::new();
        if multi {
            for word in query.split(' ') {
                if !words.contains(&word) {
                    words.push(word);
                }
            }
        }
        let anchor_at = words
            .iter()
            .enumerate()
            .max_by_key(|(_, w)| w.len())
            .map_or(0, |(i, _)| i);
        let word_finders: Vec<_> = words.iter().map(memchr::memmem::Finder::new).collect();
        let single_finder = (!multi).then(|| memchr::memmem::Finder::new(query));
        let finder = single_finder
            .as_ref()
            .unwrap_or_else(|| &word_finders[anchor_at]);
        let anchor_len = finder.needle().len();
        let query_finder = multi.then(|| memchr::memmem::Finder::new(query));
        let query_bytes = query.as_bytes();
        let starts_a_word = |finder: &memchr::memmem::Finder<'_>, name: &[u8]| {
            let step = finder.needle().len().max(1);
            let mut off = 0;
            while let Some(pos) = finder.find(&name[off..]) {
                let at = off + pos;
                if at == 0 || name[at - 1] == b' ' {
                    return true;
                }
                off = at + step;
            }
            false
        };
        let bytes = self.text.as_bytes();
        let (mut at, mut next) = (0usize, 0usize);
        let mut hits: BinaryHeap<(u8, Reverse<u32>, usize)> = BinaryHeap::with_capacity(limit);
        while let Some(pos) = finder.find(&bytes[at..]) {
            let found = at + pos;
            let tail = &self.ends[next..];
            let row = if (tail[0] as usize) > found {
                next
            } else {
                next + tail.partition_point(|&end| end as usize <= found)
            };
            let start = row.checked_sub(1).map_or(0, |i| self.ends[i] as usize);
            next = row + 1;
            at = self.ends[row] as usize;
            if found + anchor_len > at {
                continue;
            }
            let p = plays(&rows[row]);
            let cap = if hits.len() < limit {
                5
            } else {
                let &(worst_rank, Reverse(worst_plays), _) = hits.peek().expect("non-empty heap");
                if p > worst_plays {
                    worst_rank
                } else {
                    let Some(better) = worst_rank.checked_sub(1) else {
                        continue;
                    };
                    better
                }
            };
            let row_bytes = &bytes[start..at];
            let r = if let Some(rest) = row_bytes.strip_prefix(query_bytes) {
                let r = u8::from(!(rest.is_empty() || rest[0] == b'\n'));
                if r <= cap { r } else { continue }
            } else {
                if cap < 2 {
                    continue;
                }
                if multi
                    && !word_finders
                        .iter()
                        .enumerate()
                        .all(|(i, f)| i == anchor_at || f.find(row_bytes).is_some())
                {
                    continue;
                }
                let nl = memchr::memchr(b'\n', row_bytes).unwrap_or(row_bytes.len());
                let name = &row_bytes[..nl];
                let qf = query_finder.as_ref().unwrap_or(finder);
                if !multi && found >= start + nl {
                    if cap < 5 {
                        continue;
                    }
                    5
                } else if starts_a_word(qf, name) {
                    2
                } else if cap < 3 {
                    continue;
                } else if multi && word_finders.iter().all(|f| starts_a_word(f, name)) {
                    3
                } else if cap < 4 {
                    continue;
                } else if (!multi && found + anchor_len <= start + nl) || qf.find(name).is_some() {
                    4
                } else if cap == 5 {
                    5
                } else {
                    continue;
                }
            };
            let hit = (r, Reverse(p), row);
            if hits.len() < limit {
                hits.push(hit);
            } else if let Some(mut worst) = hits.peek_mut()
                && hit < *worst
            {
                *worst = hit;
            }
        }
        hits.into_sorted_vec()
            .into_iter()
            .map(|(_, _, i)| rows[i].clone())
            .collect()
    }
}

pub(crate) fn latin(c: char) -> Option<&'static str> {
    Some(match c {
        'ß' => "ss",
        'æ' => "ae",
        'œ' => "oe",
        'þ' => "th",
        'ø' => "o",
        'đ' | 'ð' => "d",
        'ł' => "l",
        'ı' => "i",
        'ς' => "σ",
        _ => return None,
    })
}

fn append_folded(out: &mut String, s: &str) {
    let start = out.len();
    let mut put = |c: char| match c {
        _ if let Some(plain) = latin(c) => out.push_str(plain),
        _ if c.is_alphanumeric() || matches!(c, '\u{3099}' | '\u{309a}') => out.push(c),
        _ if c.is_whitespace() && out.len() > start && !out.ends_with(' ') => out.push(' '),
        _ => {}
    };
    if s.is_ascii() {
        s.chars().for_each(|c| put(c.to_ascii_lowercase()));
    } else {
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

pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    append_folded(&mut out, s);
    out
}

pub fn hay((artists, albums, songs): &Trio) -> Hay {
    [
        Index::new(artists.iter().map(|a| [&a.name, "", ""])),
        Index::new(albums.iter().map(|a| [&*a.name, &a.artist, ""])),
        Index::new(songs.iter().map(|s| [&*s.title, &s.artist, &s.album])),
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
        let hit = (rank, Reverse(plays(&rows[i])), i);
        if hits.len() < limit {
            hits.push(hit);
        } else if let Some(mut worst) = hits.peek_mut()
            && hit < *worst
        {
            *worst = hit;
        }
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
    let starts_a_word = |text: &str| {
        let mut found = name.match_indices(text);
        found.any(|(at, _)| at == 0 || name.as_bytes()[at - 1] == b' ')
    };
    Some(match () {
        _ if starts_a_word(query) => 2,
        _ if query.contains(' ') && query.split(' ').all(starts_a_word) => 3,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn best_matches_full_rank_scan_for_varied_queries() {
        let vocab = [
            "dark", "side", "moon", "the", "a", "aa", "of", "sun", "night", "light", "rock",
            "cafe", "love", "time", "song", "band", "live", "mix",
        ];
        let mut seed = 42u64;
        let phrase = |seed: &mut u64, words: usize| {
            (0..words)
                .map(|_| {
                    *seed = seed
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1_442_695_040_888_963_407);
                    vocab[((*seed >> 32) as usize) % vocab.len()]
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        let next = |seed: &mut u64, n: usize| -> usize {
            *seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((*seed >> 32) as usize) % n
        };
        let rows: Vec<(usize, String, String, String, u32)> = (0..400)
            .map(|i| {
                let n1 = 1 + next(&mut seed, 4);
                let n2 = 1 + next(&mut seed, 3);
                let n3 = 1 + next(&mut seed, 3);
                let p = next(&mut seed, 20) as u32;
                (
                    i,
                    phrase(&mut seed, n1),
                    phrase(&mut seed, n2),
                    phrase(&mut seed, n3),
                    p,
                )
            })
            .collect();
        let index = Index::new(
            rows.iter()
                .map(|(_, n, a, b, _)| [n.as_str(), a.as_str(), b.as_str()]),
        );
        let mut queries: Vec<String> = vec![
            "a".into(),
            "aa".into(),
            "a a".into(),
            "the the".into(),
            "side dark".into(),
            "dark side".into(),
            "moon side dark".into(),
            "zzzz".into(),
            "bandlive".into(),
            "rockcafe".into(),
        ];
        for _ in 0..250 {
            let n = 1 + next(&mut seed, 3);
            queries.push(phrase(&mut seed, n));
        }
        for q in &queries {
            let query = fold(q);
            for limit in [1, 5, 20] {
                let got: Vec<usize> = index
                    .best(&rows, &query, limit, |r| r.4)
                    .into_iter()
                    .map(|r| r.0)
                    .collect();
                let ranks = (0..rows.len()).filter_map(|i| {
                    let start = i.checked_sub(1).map_or(0, |p| index.ends[p] as usize);
                    let end = index.ends[i] as usize;
                    Some((i, rank(&index.text[start..end], &query)?))
                });
                let expected: Vec<usize> = top(&rows, limit, ranks, |r| r.4).collect();
                assert_eq!(got, expected, "query={query:?} limit={limit}");
            }
        }
    }
}
