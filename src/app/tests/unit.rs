use std::rc::Rc;
use std::time::{Duration, SystemTime};

use iced::font::Weight;
use serde_json::Value;

use crate::api::json::{LyricsRow, rows};
use crate::api::search::{Index, top};
use crate::api::{Album, Artist, Song, fold, parse, rank, server_address};
use crate::config::{Config, dir};
use crate::theme::{MEMO, glyphs};

#[test]
fn streaming_rows_keep_earlier_values_when_alias_fields_are_null() {
    let raw = r#"[{
        "id": "s1", "title": "Caf\u00e9 \"Live\"\u2029One",
        "trackNumber": 7, "track": null, "discNumber": 2, "duration": 210.5,
        "sampleRate": 48000, "samplingRate": null, "bitRate": 320, "playCount": 9,
        "rating": 5, "userRating": null,
        "rgTrackGain": -6.5, "trackGain": null, "rgAlbumGain": -4.0, "albumGain": null,
        "rgTrackPeak": 0.95, "trackPeak": null, "rgAlbumPeak": 0.98, "albumPeak": null,
        "artist": "The Band", "artistId": "ar-42_h1",
        "createdAt": "2026-01-01", "created": null,
        "starred": "2026-02-02", "starredAt": null,
        "unknown": {"nested": [1, null, {"ok": true}]}
    }]"#;
    let (_, streamed) = rows::<Song>(raw.as_bytes(), &[]).expect("stream songs");
    let parsed: Vec<Song> = parse(serde_json::from_str(raw).expect("value")).expect("parse");
    assert_eq!(
        serde_json::to_value(&streamed).expect("json"),
        serde_json::to_value(&parsed).expect("json")
    );

    let artist_raw = r#"[{
        "id": "ar-1_h2", "name": "Caf\u00e9\u0085Band",
        "albumCount": 3, "songCount": 12, "playCount": 4,
        "mbzArtistId": "mb-1", "musicBrainzId": null,
        "coverArt": "ar-1_h2", "cover": null, "starred": "2026-01-01",
        "extra": {"a": [1, 2, {"b": "c"}]}
    }]"#;
    let (_, streamed_a) = rows::<Artist>(artist_raw.as_bytes(), &[]).expect("stream artists");
    let parsed_a: Vec<Artist> =
        parse(serde_json::from_str(artist_raw).expect("value")).expect("parse");
    assert_eq!(streamed_a, parsed_a);
}

#[test]
fn streaming_rows_reject_malformed_and_mismatched_json() {
    for bad in [
        r#"{"subsonic-response": null}"#,
        r#"{}"#,
        r#"{"subsonic-response": []}"#,
        r#"{"subsonic-response": {"status": "ok", "album": {"song": {"id": "1"}}}}"#,
        r#"{"subsonic-response": {"status": "ok", "album": {"song": [{"id": 123}]}}}"#,
        r#"{"subsonic-response": {"status": "ok", "album": {"song": [{"duration": "bad"}]}}}"#,
        r#"{"subsonic-response": {"status": "ok", "album": {"song": [null]}}}"#,
        r#"{"subsonic-response": {"status": "ok", "album": {}}, "subsonic-response": {}}"#,
    ] {
        let res = rows::<Song>(bad.as_bytes(), &["subsonic-response", "album", "song"]);
        assert!(res.is_err(), "accepted malformed json: {bad}");
    }
}

#[test]
fn streaming_lyrics_rows_match_value_rows_and_ignore_extra_fields() {
    let raw = r#"[
        {
            "id": "s1\u2029x", "title": "Song", "artist": "Band",
            "participants": {"artist": [{"id": "a1", "name": "Band"}]},
            "replayGain": {"trackGain": -5.0}, "tags": {"genre": ["Rock"]},
            "lyrics": "[{\"offset\":500,\"line\":[{\"start\":1500,\"value\":\"Hi\"}]}]"
        },
        {"id": "s2", "lyrics": null, "duration": 180},
        {"id": "s3", "duration": 90},
        {"id": "s4", "lyrics": "plain text"},
        {"id": "s5", "lyrics": [{"line": [{"value": "raw array"}]}]},
        {"id": 99, "lyrics": "[{\"line\":[{\"value\":\"no id\"}]}]"}
    ]"#;
    let (_, streamed) = rows::<LyricsRow>(raw.as_bytes(), &[]).expect("stream lyrics");
    let (_, values) = rows::<Value>(raw.as_bytes(), &[]).expect("value lyrics");
    let got: Vec<_> = streamed
        .iter()
        .map(|r| (r.id.as_deref(), r.lyrics.as_deref()))
        .collect();
    let want: Vec<_> = values
        .iter()
        .map(|v| (v["id"].as_str(), v["lyrics"].as_str()))
        .collect();
    assert_eq!(got, want);
}

#[test]
fn best_matches_full_rank_scan_for_varied_queries() {
    let vocab = [
        "dark", "side", "moon", "the", "a", "aa", "of", "sun", "night", "light", "rock", "cafe",
        "love", "time", "song", "band", "live", "mix",
    ];
    let mut seed = 42u64;
    let next = |seed: &mut u64, n: usize| -> usize {
        *seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((*seed >> 32) as usize) % n
    };
    let phrase = |seed: &mut u64, words: usize| {
        (0..words)
            .map(|_| vocab[next(seed, vocab.len())])
            .collect::<Vec<_>>()
            .join(" ")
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
                let start = i.checked_sub(1).map_or(0, |p| index.1[p] as usize);
                let end = index.1[i] as usize;
                Some((i, rank(&index.0[start..end], &query)?))
            });
            let expected: Vec<usize> = top(&rows, limit, ranks, |r| r.4).collect();
            assert_eq!(got, expected, "query={query:?} limit={limit}");
        }
    }
}

#[test]
fn starts_a_word_finds_overlapping_word_start_matches() {
    assert_eq!(rank("cola la la\n ", "la la"), Some(2));
    let rows = [(0usize, "la x la"), (1usize, "cola la la")];
    let index = Index::new(rows.iter().map(|(_, n)| [*n, "", ""]));
    let got: Vec<usize> = index
        .best(&rows, "la la", 2, |_| 0)
        .into_iter()
        .map(|(i, _)| i)
        .collect();
    assert_eq!(got, [1, 0]);
}

#[test]
fn a_start_removes_old_temporary_config_files() {
    let dir = dir("config").join("navify");
    std::fs::create_dir_all(&dir).expect("a folder");
    let (old, new) = (dir.join("navify-1-1.tmp"), dir.join("navify-1-2.tmp"));
    let hours_ago = SystemTime::now() - Duration::from_secs(7200);
    for (file, age) in [(&old, hours_ago), (&new, SystemTime::now())] {
        let file = std::fs::File::create(file).expect("a file");
        file.set_modified(age).expect("a time");
    }
    Config::load();
    assert!(!old.exists() && new.exists());
    std::fs::remove_file(new).expect("removed");
}

#[test]
fn a_server_address_keeps_its_host_and_drops_the_credentials() {
    let address = |input| server_address(input).expect("a valid address");
    assert_eq!(address("app"), ("https://app".into(), "app".into()));
    assert_eq!(address("http://app/").0, "http://app");
    assert_eq!(
        address("https://:secret@host/nd/app/#/album").0,
        "https://host/nd"
    );
    assert_eq!(address("u:p@[::1]:4533/app?x=1").0, "https://[::1]:4533");
}

#[test]
fn glyphs_cache_hits_previous_generation_across_rollover() {
    let first = glyphs("rollover-sentinel", 14.0, Weight::Normal);
    for i in 0..MEMO {
        let _ = glyphs(&format!("fill-{i}"), 14.0, Weight::Normal);
    }
    let after = glyphs("rollover-sentinel", 14.0, Weight::Normal);
    assert!(Rc::ptr_eq(&first, &after));
}

#[test]
fn compact_rg_and_song_layout_guard_non_finite_values() {
    use crate::api::{Album, Rg};
    use std::sync::Arc;

    assert_eq!(std::mem::size_of::<Rg>(), 16);
    assert_eq!(std::mem::size_of::<Song>(), 256);

    let empty = Rg::default();
    assert_eq!(empty, Rg::new([None, None, None, None]));
    assert_eq!(
        empty,
        Rg::new([
            Some(f32::NAN),
            Some(f32::INFINITY),
            Some(f32::NEG_INFINITY),
            None
        ])
    );
    assert_eq!(
        (
            empty.track_gain(),
            empty.album_gain(),
            empty.track_peak(),
            empty.album_peak()
        ),
        (None, None, None, None)
    );

    let rg = Rg::new([Some(-6.5), None, Some(0.98), Some(f32::INFINITY)]);
    assert_eq!(rg.track_gain(), Some(-6.5));
    assert_eq!(rg.album_gain(), None);
    assert_eq!(rg.track_peak(), Some(0.98));
    assert_eq!(rg.album_peak(), None);
    let json = serde_json::to_value(rg).expect("serialize rg");
    assert_eq!(
        json,
        serde_json::json!({"trackGain": -6.5f32, "trackPeak": 0.98f32})
    );
    assert_eq!(
        serde_json::from_value::<Rg>(json).expect("deserialize rg"),
        rg
    );

    let (s1, s2) = (Song::default(), Song::default());
    assert!(Arc::ptr_eq(&s1.album, &s2.album));
    assert!(Arc::ptr_eq(&s1.created, &s2.created));
    assert!(Arc::ptr_eq(&s1.artists, &s2.artists));
    let (a1, a2) = (Artist::default(), Artist::default());
    assert!(Arc::ptr_eq(&a1.id, &a2.id));
    let (al1, al2) = (Album::default(), Album::default());
    assert!(Arc::ptr_eq(&al1.artists, &al2.artists));

    let raw = br#"[
        {"id": "1", "title": "A", "artist": "Band", "artistId": "ar1", "created": "2026-01-01", "artists": [{"id": "ar1", "name": "Band"}]},
        {"id": "2", "title": "B", "artist": "Band", "artistId": "ar1", "created": "2026-01-01", "artists": [{"id": "ar1", "name": "Band"}]}
    ]"#;
    let (_, songs) = crate::api::POOL
        .sync_scope(Default::default(), || rows::<Song>(raw, &[]))
        .expect("pooled songs");
    assert!(Arc::ptr_eq(&songs[0].created, &songs[1].created));
    assert!(Arc::ptr_eq(&songs[0].artists, &songs[1].artists));
    assert!(Arc::ptr_eq(
        &songs[0].artists[0].cover,
        &songs[1].artists[0].cover
    ));
}

#[test]
fn ascii_and_unicode_folding_match_reference_and_dedup_index() {
    let reference = |s: &str| {
        let mut out = String::new();
        let put = |c: char| match c {
            _ if let Some(plain) = crate::api::latin(c) => out.push_str(plain),
            _ if c.is_alphanumeric() || matches!(c, '\u{3099}' | '\u{309a}') => out.push(c),
            _ if c.is_whitespace() && !out.is_empty() && !out.ends_with(' ') => out.push(' '),
            _ => {}
        };
        let chars =
            icu_normalizer::DecomposingNormalizerBorrowed::new_nfkd().normalize_iter(s.chars());
        chars.flat_map(char::to_lowercase).for_each(put);
        if out.is_empty() {
            out.extend(s.split_whitespace().flat_map(|w| [w, " "]));
        }
        if out.ends_with(' ') {
            out.pop();
        }
        out
    };
    let all_ascii: String = (0u8..128).map(char::from).collect();
    for sample in [
        "",
        "   ",
        "!!! ---",
        "  Hello,   World!  ",
        "a-b",
        "a - b",
        "a\x0bb\tc\nd\x0ce\rf",
        "AC/DC (Live 1991)",
        &all_ascii,
        "Café Björk Straße Œuvre Æther Øresund Łódź İstanbul ς",
        "がぎぐげご パピプペポ",
        "   \u{2014}   ",
    ] {
        assert_eq!(fold(sample), reference(sample), "sample={sample:?}");
    }

    let artist: std::sync::Arc<str> = "Björk".into();
    let album: std::sync::Arc<str> = "Homogenic (1997)".into();
    let rows = [
        ["Hunter", &*artist, &*album],
        ["Jóga", &*artist, &*album],
        ["Bachelorette", &*artist, ""],
    ];
    let idx = Index::new(rows.into_iter());
    assert_eq!(
        idx.0,
        "hunter\nbjork homogenic 1997joga\nbjork homogenic 1997bachelorette\nbjork "
    );
}

#[test]
fn streaming_album_rows_match_normalize_and_parse_across_navidrome_and_subsonic() {
    let raw = r#"[
        {
            "id": "al-nd-1",
            "name": "Caf\u00e9\u2029Album",
            "artist": "",
            "albumArtist": "Main\u0085Band",
            "artistId": "",
            "albumArtistId": "ar-main",
            "year": null,
            "maxYear": 2024,
            "songCount": 11,
            "duration": 2450.5,
            "playCount": 19,
            "starred": "2026-01-02T03:04:05Z",
            "compilation": null,
            "isCompilation": true,
            "created": "",
            "createdAt": "2025-12-01T00:00:00Z",
            "imageHash": "h99",
            "genre": "Indie",
            "genres": [{"id": "g1", "name": "Indie\u001eRock"}, {"name": "", "value": "Alt"}],
            "releaseDate": "2024-03-15",
            "tags": {"releasetype": ["album", "live\u2029set"], "recordlabel": ["Sub\u0085Pop"]},
            "participants": {
                "artist": [{"id": "ar1", "name": "One"}],
                "albumartist": [{"id": "ar-main", "name": "Main Band"}]
            },
            "unknown": {"nested": [1, true, null]}
        },
        {
            "id": "al-sub-2",
            "name": "Split Album",
            "artist": "Alice / Bob",
            "albumArtist": "Ignored Fallback",
            "artistId": "ar-a",
            "albumArtistId": "ar-ignored",
            "year": 1999,
            "maxYear": 2020,
            "songCount": 8,
            "duration": 1800,
            "playCount": 4,
            "starred": false,
            "compilation": false,
            "isCompilation": true,
            "coverArt": "al-sub-2_abc",
            "created": "2020-01-01",
            "createdAt": "2021-02-02",
            "mbzAlbumType": "album / ep, live",
            "recordLabels": [{"name": "4AD"}, {"other": 1}],
            "releaseDate": {"year": 1999, "month": 7, "day": 4},
            "artists": [{"id": "ar-a", "name": "Alice"}, {"id": "ar-b", "name": "Bob"}]
        },
        {
            "id": "al-sub-3",
            "name": "Partial Date & Synthesized Artist",
            "artist": "Solo Artist",
            "artistId": "ar-solo",
            "hasCoverArt": false,
            "releaseTypes": ["single"],
            "tags": {"releasetype": ["ignored"]},
            "labels": ["Direct Label"],
            "releaseDate": {"year": 2021, "month": 0, "day": 9}
        },
        {
            "id": "al-empty",
            "name": "Minimal",
            "releaseDate": {"year": 0}
        }
    ]"#;
    let (_, streamed) = crate::api::POOL
        .sync_scope(Default::default(), || rows::<Album>(raw.as_bytes(), &[]))
        .expect("stream albums");
    let parsed: Vec<Album> = crate::api::POOL
        .sync_scope(Default::default(), || {
            parse(serde_json::from_str(raw).expect("value"))
        })
        .expect("parse albums");
    assert_eq!(
        serde_json::to_value(&streamed).expect("streamed json"),
        serde_json::to_value(&parsed).expect("parsed json")
    );
    assert_eq!(&*streamed[0].artist, "Main Band");
    assert_eq!(&*streamed[0].cover, "al-nd-1#h99");
    assert_eq!(streamed[0].year, 2024);
    assert!(streamed[0].compilation && streamed[0].starred);
    assert_eq!(&*streamed[1].artist, "Alice, Bob");
    assert_eq!(&*streamed[1].cover, "sub-2#abc");
    assert_eq!(&*streamed[1].release_date, "1999-07-04");
    assert_eq!(streamed[1].release_types, ["album", "ep", "live"]);
    assert_eq!(streamed[1].labels, ["4AD"]);
    assert_eq!(&*streamed[2].cover, "");
    assert_eq!(&*streamed[2].release_date, "2021");
    assert_eq!(streamed[2].release_types, ["single"]);
    assert_eq!(streamed[2].labels, ["Direct Label"]);
    assert_eq!(streamed[2].artists.len(), 1);
    assert_eq!(&*streamed[3].release_date, "");
}
