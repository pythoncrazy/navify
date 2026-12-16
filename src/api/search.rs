use super::Trio;

type Index = (String, Vec<u32>);

pub type Hay = [Index; 3];

fn append_folded(out: &mut String, s: &str) {
    let start = out.len();
    let mut put = |c: char| match c {
        'ß' => out.push_str("ss"),
        'æ' => out.push_str("ae"),
        'œ' => out.push_str("oe"),
        'þ' => out.push_str("th"),
        'ø' => out.push('o'),
        'đ' | 'ð' => out.push('d'),
        'ł' => out.push('l'),
        'ı' => out.push('i'),
        'ς' => out.push('σ'),
        _ if c.is_alphanumeric() || matches!(c, '\u{3099}' | '\u{309a}') => out.push(c),
        _ if c.is_whitespace() && out.len() > start && !out.ends_with(' ') => out.push(' '),
        _ => {}
    };
    if s.is_ascii() {
        s.chars().for_each(|c| put(c.to_ascii_lowercase()));
    } else {
        icu_normalizer::DecomposingNormalizerBorrowed::new_nfkd()
            .normalize_iter(s.chars())
            .flat_map(char::to_lowercase)
            .for_each(put);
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
    fn index<'a>(rows: impl Iterator<Item = (&'a str, &'a str, &'a str)>) -> Index {
        let mut ends = Vec::with_capacity(rows.size_hint().0);
        let mut text = String::new();
        for (name, artist, album) in rows {
            append_folded(&mut text, name);
            text.push('\n');
            append_folded(&mut text, artist);
            text.push(' ');
            append_folded(&mut text, album);
            ends.push(text.len() as u32);
        }
        text.shrink_to_fit();
        (text, ends)
    }
    [
        index(artists.iter().map(|a| (&*a.name, "", ""))),
        index(albums.iter().map(|a| (&*a.name, &*a.artist, ""))),
        index(songs.iter().map(|s| (&*s.title, &*s.artist, &*s.album))),
    ]
}

pub(crate) fn top<T>(
    rows: &[T],
    n: usize,
    ranks: impl Iterator<Item = Option<u8>>,
    plays: impl Fn(&T) -> u32,
) -> impl Iterator<Item = usize> {
    let mut hits = std::collections::BinaryHeap::new();
    for (i, (row, rank)) in rows.iter().zip(ranks).enumerate() {
        let Some(rank) = rank else { continue };
        let key = (rank, std::cmp::Reverse(plays(row)), i);
        if hits.len() < n {
            hits.push(key);
        } else if let Some(mut worst) = hits.peek_mut()
            && key < *worst
        {
            *worst = key;
        }
    }
    hits.into_sorted_vec().into_iter().map(|(_, _, i)| i)
}

pub fn rank(all: &str, q: &str) -> Option<u8> {
    if let Some(rest) = all.strip_prefix(q) {
        return Some(u8::from(!(rest.is_empty() || rest.starts_with('\n'))));
    }
    if !q.split(' ').all(|w| all.contains(w)) {
        return None;
    }
    let name = all.split('\n').next().unwrap_or_default();
    let starts = |w: &str| {
        let mut at = name.match_indices(w).map(|m| m.0);
        at.any(|i| i == 0 || name.as_bytes()[i - 1] == b' ')
    };
    Some(match () {
        _ if starts(q) => 2,
        _ if q.split(' ').all(starts) => 3,
        _ => 4 + u8::from(!name.contains(q)),
    })
}

pub fn find((artists, albums, songs): &Trio, hay: &Hay, query: &str, n: usize) -> Trio {
    let q = fold(query);
    if q.is_empty() || n == 0 {
        return Trio::default();
    }
    let (q, word) = (&*q, q.rsplit(' ').next().unwrap_or_default());
    let ranks = |i: usize| {
        let (text, ends) = &hay[i];
        let ends = if text.contains(word) { &ends[..] } else { &[] };
        ends.iter().scan(0u32, move |start, &end| {
            let row = &text[*start as usize..end as usize];
            *start = end;
            Some(rank(row, q))
        })
    };
    (
        top(artists, n, ranks(0), |a| a.album_count)
            .map(|i| artists[i].clone())
            .collect(),
        top(albums, n, ranks(1), |a| a.play_count)
            .map(|i| albums[i].clone())
            .collect(),
        top(songs, n, ranks(2), |s| s.play_count)
            .map(|i| songs[i].clone())
            .collect(),
    )
}
