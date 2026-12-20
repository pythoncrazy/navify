mod common;

use common::{client, encode, part, proxy};
use navify_audio::{Track, render};

const RATE: usize = 48_000;
const NOISE: &str = "anoisesrc=d=8:r=48000:a=0.2:seed=1";
const LARGE_FLAC: &str = "-ac 2 -sample_fmt s32 -frame_size 32768 -c:a flac -f ogg";

fn play(data: &[u8], at: f32) -> Vec<f32> {
    try_play(data, at).expect("render")
}

fn try_play(data: &[u8], at: f32) -> Result<Vec<f32>, Box<dyn std::error::Error>> {
    let data = data.to_vec();
    let url = proxy(move |req| part(&data, req));
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let io = (rt.handle().clone(), client());
    let track = Track {
        url,
        gain: 1.0,
        ..Track::default()
    };
    render(io, vec![track], RATE as u32, at, 0.0)
}

fn assert_seek(data: &[u8], full: &[f32], frame: usize) {
    let tail = play(data, frame as f32 / RATE as f32);
    assert_eq!(tail.len(), full.len() - frame * 2, "length from {frame}");
    let pairs = tail.iter().zip(&full[frame * 2..]);
    let error = pairs.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    assert!(error < 1e-4, "error {error} from {frame}");
}

#[test]
#[ignore = "needs FFmpeg"]
fn ogg_seek_finds_packets_that_span_pages() {
    let data = encode(NOISE, LARGE_FLAC);
    let full = play(&data, 0.0);
    assert_eq!(full.len(), 8 * RATE * 2);
    for frame in [RATE, 3 * RATE, 7 * RATE] {
        assert_seek(&data, &full, frame);
    }
}

#[test]
#[ignore = "needs FFmpeg"]
fn vorbis_seek_keeps_the_last_samples() {
    let data = encode(
        "anoisesrc=d=2:r=48000:a=0.2:seed=1",
        "-c:a libvorbis -f ogg",
    );
    let full = play(&data, 0.0);
    assert_eq!(full.len(), 2 * RATE * 2);
    assert_seek(&data, &full, 2 * RATE - 50);
}

#[test]
#[ignore = "needs FFmpeg"]
fn ogg_time_starts_at_the_first_granule_position() {
    let data = encode(NOISE, "-output_ts_offset 5 -c:a flac -f ogg");
    let full = play(&data, 0.0);
    assert_eq!(full.len(), 8 * RATE * 2);
    assert_seek(&data, &full, 2 * RATE);
}

#[test]
#[ignore = "needs FFmpeg"]
fn a_truncated_ogg_file_plays_to_its_end() {
    let data = encode(NOISE, LARGE_FLAC);
    let data = &data[..data.len() / 2];
    let full = play(data, 0.0);
    assert!(full.len() > 3 * RATE * 2);
    assert_seek(data, &full, 2 * RATE);
}

#[test]
#[ignore = "needs FFmpeg"]
fn ogg_seek_works_in_a_chained_file() {
    let link = |secs| {
        let source = format!("anoisesrc=d={secs}:r=48000:a=0.2:seed=1");
        encode(&source, "-c:a flac -f ogg")
    };
    let data = [link(8), link(2)].concat();
    let full = play(&data, 0.0);
    assert_eq!(full.len(), 10 * RATE * 2);
    assert_seek(&data, &full, RATE);
}

#[test]
#[ignore = "needs FFmpeg"]
fn a_damaged_page_does_not_stop_an_ogg_open() {
    let mut data = encode("anoisesrc=d=4:r=48000:a=0.2:seed=1", "-c:a flac -f ogg");
    let pages = data.windows(4).enumerate().filter(|(_, w)| w == b"OggS");
    let page = pages.map(|(i, _)| i).nth(2).expect("first audio page");
    data[page + 200] ^= 1;
    assert!(play(&data, 0.0).len() > 2 * RATE * 2);
}

#[test]
#[ignore = "needs FFmpeg"]
fn mp3_without_a_length_header_plays_to_its_end() {
    let data = encode(
        "anoisesrc=d=20:r=48000:a=0.2:seed=1,volume=0.0001:enable='gt(t,5)'",
        "-q:a 4 -write_xing 0 -f mp3",
    );
    assert!(play(&data, 0.0).len() >= 20 * RATE * 2);
}

#[test]
#[ignore = "needs FFmpeg"]
fn mp3_and_aac_seeks_give_the_samples_of_the_full_decode() {
    for args in ["-b:a 128k -f mp3", "-b:a 128k -aac_pns 0 -f adts"] {
        let data = encode(NOISE, args);
        let full = play(&data, 0.0);
        for frame in [RATE, 3 * RATE + 100, 6 * RATE + 777] {
            assert_seek(&data, &full, frame);
        }
    }
}

#[test]
#[ignore = "needs FFmpeg"]
fn mp3_seek_uses_the_time_table() {
    let data = encode(
        "anoisesrc=d=600:r=48000:a=0.2:seed=1,volume=0.0001:enable='lt(t,300)'",
        "-ac 2 -q:a 0 -f mp3",
    );
    let left = play(&data, 200.0).len() as f32 / (RATE * 2) as f32;
    assert!((left - 400.0).abs() < 5.0, "{left} s after the seek");
}

#[test]
#[ignore = "needs FFmpeg"]
fn a_damaged_aac_packet_does_not_stop_the_song() {
    let mut data = encode(NOISE, "-b:a 128k -f adts");
    let full = play(&data, 0.0).len();
    let frames = std::iter::successors(Some(0), |&at| {
        let head = data.get(at + 3..at + 6)?;
        let len = u32::from_be_bytes([0, head[0] & 3, head[1], head[2]]) >> 5;
        Some(at + len as usize)
    });
    let [at, end] = [100, 101].map(|n| frames.clone().nth(n).expect("AAC frame"));
    data[(at + end) / 2..end].iter_mut().for_each(|b| *b ^= 255);
    assert!(play(&data, 0.0).len() + 8192 > full);
}

#[test]
#[ignore = "needs FFmpeg"]
fn aac_in_mp4_has_no_encoder_padding() {
    for (secs, args, itunes) in [
        (2.5, "", false),
        (2.5, " -movflags +faststart", false),
        (2.5, "", true),
        (40.0, "", false),
    ] {
        let sound = &format!("sine=f=440:r=48000:d={secs}");
        let wave = play(&encode(sound, "-ac 2 -f wav"), 0.0);
        let args = format!("-ac 2 -b:a 192k -c:a aac{args} -f ipod");
        let mut data = encode(sound, &args);
        if itunes {
            let at = data.windows(4).position(|w| w == b"elst").expect("edits");
            data[at..at + 4].copy_from_slice(b"free");
            data.extend(b"\0\0\0\x70freeiTunSMPB\0\0\0\x58data\0\0\0\x01\0\0\0\0");
            data.extend(b" 00000000 00000400 00000340 000000000001D4C0 00000000 00000000\0\0\0\0\0\0\0\0\0\0\0\0\0\0");
        }
        let full = play(&data, 0.0);
        assert_eq!(full.len(), wave.len());
        let error = full.iter().zip(&wave).map(|(a, b)| (a - b).powi(2));
        assert!(error.sum::<f32>() / (wave.len() as f32) < 1e-5);
        assert_seek(&data, &full, RATE + 777);
        assert_seek(&data, &full, full.len() / 2 - 100);
    }
}

#[test]
#[ignore = "needs FFmpeg"]
fn a_bad_itunes_length_does_not_cut_the_song() {
    let sound = "sine=f=440:r=48000:d=2.5";
    let wave = play(&encode(sound, "-ac 2 -f wav"), 0.0);
    let mut data = encode(sound, "-ac 2 -b:a 192k -c:a aac -f ipod");
    data.extend(b"\0\0\0\x70freeiTunSMPB\0\0\0\x58data\0\0\0\x01\0\0\0\0");
    data.extend(b" 00000000 00000400 00000340 FFFFFFFFFFFFFFFF 00000000 00000000\0\0\0\0\0\0\0\0\0\0\0\0\0\0");
    let full = play(&data, 0.0);
    assert!(
        full.len() >= wave.len(),
        "{} of {} samples",
        full.len(),
        wave.len()
    );
}

#[test]
#[ignore = "needs FFmpeg"]
fn flac_seeks_give_the_samples_of_the_full_decode() {
    let wide = "-sample_fmt s32 -bits_per_raw_sample 32 -strict experimental";
    let quiet = format!("{NOISE},volume=0.001:enable='lt(t,4)'");
    for (source, args, code) in [
        (NOISE, "-ac 2 -sample_fmt s16", "pcm_s16le"),
        (&quiet, "-ac 1 -sample_fmt s16", "pcm_s16le"),
        (
            NOISE,
            "-ac 2 -sample_fmt s32 -frame_size 32768",
            "pcm_s24le",
        ),
        (
            NOISE,
            &format!("-ac 2 {wide} -ch_mode mid_side"),
            "pcm_s32le",
        ),
        (
            NOISE,
            &format!("-ac 2 {wide} -ch_mode left_side"),
            "pcm_s32le",
        ),
        (
            NOISE,
            &format!("-ac 2 {wide} -ch_mode right_side"),
            "pcm_s32le",
        ),
    ] {
        let channels = args.split(' ').nth(1).expect("channels");
        let wave = play(
            &encode(source, &format!("-ac {channels} -c:a {code} -f wav")),
            0.0,
        );
        let mut data = encode(source, &format!("{args} -c:a flac -f flac"));
        for unknown_length in [false, true] {
            if unknown_length {
                data[12..18].fill(0);
            }
            let full = play(&data, 0.0);
            let equal = |(a, b): (&f32, &f32)| (a - b).abs() < 1e-6;
            assert!(
                full.len() == wave.len() && full.iter().zip(&wave).all(equal),
                "{args}"
            );
            for frame in [1, RATE, 3 * RATE + 100, 6 * RATE + 777, 8 * RATE - 1] {
                assert_seek(&data, &full, frame);
            }
        }
    }
}

#[test]
#[ignore = "needs FFmpeg"]
fn a_flac_file_with_no_sample_count_plays_to_its_end() {
    let mut data = encode(NOISE, "-ac 2 -c:a flac -f flac");
    data[21] &= 0xf0;
    data[22..26].fill(0);
    let url = proxy(move |req| part(&data, req));
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let io = (rt.handle().clone(), client());
    let track = Track {
        url,
        gain: 1.0,
        duration: 8.5,
        ..Track::default()
    };
    let pcm = render(io, vec![track], RATE as u32, 0.0, 0.0).expect("render");
    assert_eq!(pcm.len(), 8 * RATE * 2);
}

#[test]
#[ignore = "needs FFmpeg"]
fn an_incomplete_flac_file_gives_an_error() {
    let data = encode(NOISE, "-ac 2 -c:a flac -f flac");
    for at in [0.0, 3.0] {
        let error = try_play(&data[..data.len() / 2], at)
            .map(|p| p.len())
            .expect_err("incomplete");
        assert_eq!(error.to_string(), "The audio file is not complete.");
    }
}

#[test]
#[ignore = "needs FFmpeg"]
fn matroska_seeks_find_the_correct_time() {
    let noise = "anoisesrc=d=20:r=48000:a=0.2:seed=1";
    let data = encode(noise, "-ac 2 -c:a flac -f matroska");
    let full = play(&data, 0.0);
    for secs in [0.5, 7.25, 12.5, 19.5] {
        assert_seek(&data, &full, (secs * RATE as f32) as usize);
    }
    for args in ["libvorbis -f webm", "libopus -f webm", "aac -f matroska"] {
        let data = encode(noise, &format!("-ac 2 -c:a {args}"));
        let left = (play(&data, 0.0).len() - play(&data, 7.25).len()) as f32;
        let secs = left / (RATE * 2) as f32;
        assert!((secs - 7.25).abs() < 0.005, "{secs} s with {args}");
    }
}

#[test]
#[ignore = "needs FFmpeg"]
fn matroska_seeks_find_the_time_in_long_clusters() {
    let noise = "anoisesrc=d=40:r=48000:a=0.2:seed=1";
    let args = "-ac 2 -c:a flac -cluster_time_limit 15000 -cluster_size_limit 50M -f matroska";
    let data = encode(noise, args);
    let full = play(&data, 0.0);
    for secs in [25.0, 37.0] {
        assert_seek(&data, &full, secs as usize * RATE);
    }
}

#[test]
#[ignore = "needs FFmpeg"]
fn a_broken_end_of_a_song_does_not_stop_the_crossfade() {
    let songs = [1, 2].map(|seed| {
        let source = format!("anoisesrc=d=8:r=48000:a=0.2:seed={seed}");
        encode(&source, "-ac 2 -c:a pcm_s16le -f wav")
    });
    let url = proxy(move |req| {
        if req.contains("/new") {
            return part(&songs[1], req);
        }
        let (head, mut body) = part(&songs[0], req);
        let mut numbers = head.split(&['s', '-', ' ']).filter_map(|n| n.parse().ok());
        let start: usize = numbers.next_back().expect("a range");
        body.truncate((songs[0].len() - 200_000).saturating_sub(start));
        (head, body)
    });
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let io = (rt.handle().clone(), client());
    let tracks = ["old", "new"].map(|name| Track {
        id: name.into(),
        url: format!("{url}{name}"),
        gain: 1.0,
        duration: 8.0,
        ..Track::default()
    });
    let pcm = render(io, tracks.into(), RATE as u32, 0.0, 3.0).expect("render");
    assert_eq!(pcm.len() / 2, (5 * RATE).next_multiple_of(512) + 8 * RATE);
}
