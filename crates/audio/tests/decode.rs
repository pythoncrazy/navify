use navify_audio::{Track, render};
use std::io::{BufRead, BufReader, Write};
use std::process::Command;

const RATE: usize = 48_000;

fn encode(source: &str, args: &str) -> Vec<u8> {
    let id = (std::process::id(), std::thread::current().id());
    let path = std::env::temp_dir().join(format!("navify-decode-{id:?}"));
    let run = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", source])
        .args(args.split(' '))
        .arg(&path)
        .output()
        .expect("FFmpeg");
    let error = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "{error}");
    let data = std::fs::read(&path).expect("read audio");
    std::fs::remove_file(&path).expect("remove test audio");
    data
}

fn play(data: &[u8], at: f32) -> Vec<f32> {
    #[expect(deprecated, reason = "Use ring without a second TLS provider")]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}/", l.local_addr().expect("address"));
    let data = data.to_vec();
    std::thread::spawn(move || {
        for mut c in l.incoming().map(|c| c.expect("accept")) {
            let lines = BufReader::new(&c).lines().map_while(Result::ok);
            let head: Vec<_> = lines.take_while(|s| !s.is_empty()).collect();
            let range = head.iter().find_map(|s| s.strip_prefix("range: bytes="));
            let Some((lo, hi)) = range.and_then(|r| r.split_once('-')) else {
                continue;
            };
            let (end, hi) = (data.len() - 1, hi.parse().expect("end"));
            let (lo, hi) = match lo.parse::<usize>() {
                Ok(lo) => (lo, end.min(hi)),
                Err(_) => ((end + 1).saturating_sub(hi), end),
            };
            let _ = write!(
                c,
                "HTTP/1.1 206 Partial Content\r\nConnection: close\r\nContent-Length: {}\r\nContent-Range: bytes {lo}-{hi}/{}\r\n\r\n",
                hi + 1 - lo,
                end + 1
            )
            .and_then(|()| c.write_all(&data[lo..=hi]));
        }
    });
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let http = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("client");
    let (gain, track) = (1.0, Track::default());
    let track = Track { url, gain, ..track };
    render(
        (rt.handle().clone(), http),
        vec![track],
        RATE as u32,
        at,
        0.0,
    )
    .expect("render")
}

fn assert_seek(data: &[u8], full: &[f32], frame: usize) {
    let tail = play(data, frame as f32 / RATE as f32);
    assert_eq!(tail.len(), full.len() - frame * 2, "length from {frame}");
    let error = tail
        .iter()
        .zip(&full[frame * 2..])
        .map(|(a, b)| (a - b).abs());
    let error = error.fold(0.0, f32::max);
    assert!(error < 1e-4, "error {error} from {frame}");
}

#[test]
#[ignore = "needs FFmpeg"]
fn ogg_seek_finds_packets_that_span_pages() {
    let data = encode(
        "anoisesrc=d=8:r=48000:a=0.2:seed=1",
        "-ac 2 -sample_fmt s32 -frame_size 32768 -c:a flac -f ogg",
    );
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
    let data = encode(
        "anoisesrc=d=8:r=48000:a=0.2:seed=1",
        "-output_ts_offset 5 -c:a flac -f ogg",
    );
    let full = play(&data, 0.0);
    assert_eq!(full.len(), 8 * RATE * 2);
    assert_seek(&data, &full, 2 * RATE);
}

#[test]
#[ignore = "needs FFmpeg"]
fn a_truncated_ogg_file_plays_to_its_end() {
    let data = encode(
        "anoisesrc=d=8:r=48000:a=0.2:seed=1",
        "-ac 2 -sample_fmt s32 -frame_size 32768 -c:a flac -f ogg",
    );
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
        let data = encode("anoisesrc=d=8:r=48000:a=0.2:seed=1", args);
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
    let mut data = encode("anoisesrc=d=8:r=48000:a=0.2:seed=1", "-b:a 128k -f adts");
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
    let sound = "sine=f=440:r=48000:d=2.5";
    let wave = play(&encode(sound, "-ac 2 -f wav"), 0.0);
    for (args, itunes) in [("", false), (" -movflags +faststart", false), ("", true)] {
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
        assert_seek(&data, &full, 5 * RATE / 2 - 100);
    }
}
