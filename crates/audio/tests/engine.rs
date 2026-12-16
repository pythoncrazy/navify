mod common;

use common::{client, encode, part, proxy};
use navify_audio::{Track, render};
use std::sync::OnceLock;
use symphonia::core::errors::Error;
use symphonia::core::formats::{FormatReader, SeekMode, SeekTo, probe::Hint};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::units::Timestamp;
use tokio::runtime::{Handle, Runtime};

const RATE: u32 = 48_000;
const OK: &str = "200 OK\r\nConnection: close";

fn setup(titles: &str, format: Option<&str>) -> ((Handle, reqwest::Client), Vec<Track>) {
    static RT: OnceLock<Runtime> = OnceLock::new();
    let http = client();
    let [host, user, pass] = ["URL", "USERNAME", "PASSWORD"].map(|k| {
        let k = format!("NAVIFY_TEST_LOCAL_{k}");
        std::env::var(&k).unwrap_or_else(|_| panic!("{k} is not set"))
    });
    let hex: String = pass.bytes().map(|b| format!("{b:02x}")).collect();
    let auth = format!("u={user}&p=enc:{hex}&v=1.16.1&c=navify-test&f=json");
    let q = format!("{host}/rest/search3?{auth}&query=&songCount=100&albumCount=0&artistCount=0");
    let r = reqwest::blocking::get(q).expect("search");
    let v: serde_json::Value = r.json().expect("json");
    let songs = v["subsonic-response"]["searchResult3"]["song"].as_array();
    let songs = songs.expect("songs");
    let fmt = format.map(|f| format!("&format={f}")).unwrap_or_default();
    let track = |t| {
        let s = songs.iter().find(|s| s["title"] == t).expect("song");
        let id = s["id"].as_str().expect("id").to_string();
        let url = format!("{host}/rest/stream?{auth}&id={id}{fmt}");
        Track {
            id,
            url,
            gain: 1.0,
            transcoded: format.is_some(),
            duration: s["duration"].as_f64().expect("duration") as f32,
            ..Track::default()
        }
    };
    let rt = RT.get_or_init(|| Runtime::new().expect("runtime"));
    let tracks = titles.split(' ').map(track).collect();
    ((rt.handle().clone(), http), tracks)
}

fn secs(pcm: &[f32]) -> f32 {
    pcm.len() as f32 / 2.0 / RATE as f32
}

fn peak<'a>(samples: impl IntoIterator<Item = &'a f32>) -> f32 {
    samples.into_iter().fold(0.0, |max, s| s.abs().max(max))
}

fn fetch(url: &str) -> Vec<u8> {
    let body = reqwest::blocking::get(url).and_then(|r| r.bytes());
    body.expect("get").to_vec()
}

#[test]
#[ignore = "needs the local test server"]
fn render_gives_exact_length_and_gain() {
    for (titles, format, seek, fade, want, tol) in [
        ("One Two", None, 0.0, 0.0, 5.0, 0.005),
        ("Three Four", None, 0.0, 0.0, 5.0, 0.03),
        ("One Two", None, 0.0, 1.0, 4.0, 0.02),
        ("One", None, 1.0, 0.0, 2.0, 0.005),
        ("Three", None, 1.0, 0.0, 2.0, 0.03),
        ("Four", None, 1.0, 0.0, 1.0, 0.03),
        ("One", None, 9.0, 0.0, 0.0, 0.03),
        ("Three", None, 9.0, 0.0, 0.0, 0.03),
        ("Four", None, 9.0, 0.0, 0.0, 0.03),
        ("One", Some("mp3"), 1.0, 0.0, 2.0, 0.08),
    ] {
        let (io, t) = setup(titles, format);
        let case = format!("{titles} {format:?} seek {seek} fade {fade}");
        let pcm = render(io, t, RATE, seek, fade).unwrap_or_else(|e| panic!("{case}: {e}"));
        let got = secs(&pcm);
        assert!((got - want).abs() <= tol, "{case}: {got} s, not {want} s");
    }
    for (seek, want) in [(0.0, 3.0), (1.0, 2.0), (0.375, 2.625), (1.375, 1.625)] {
        let (io, mut t) = setup("One", Some("mp3"));
        let up = t[0].url.clone();
        let url = proxy(move |req| {
            let off = req.split("timeOffset=").nth(1).map(|s| s.split(' ').next());
            let off = off.flatten().unwrap_or("0");
            (OK.into(), fetch(&format!("{up}&timeOffset={off}")))
        });
        (t[0].url, t[0].transcoded) = (format!("{url}?a=1"), false);
        let got = secs(&render(io, t, RATE, seek, 0.0).expect("render without range support"));
        assert!((got - want).abs() <= 0.08, "no range, seek {seek}: {got} s");
    }
    let (io, mut t) = setup("Four", None);
    let up = t[0].url.clone();
    let url = proxy(move |_| (OK.into(), fetch(&up).repeat(2)));
    (t[0].url, t[0].transcoded, t[0].duration) = (url, true, 0.0);
    let got = secs(&render(io, t, RATE, 0.0, 0.0).expect("render a chained stream"));
    assert!((got - 4.0).abs() <= 0.05, "chained stream: {got} s");
    let (io, t) = setup("One", None);
    let gained = |gain| {
        let mut t = t.clone();
        t[0].gain = gain;
        peak(&render(io.clone(), t, RATE, 0.0, 0.0).expect("render"))
    };
    let ratio = gained(0.25) / gained(1.0);
    assert!((ratio - 0.25).abs() <= 0.001, "gain ratio {ratio}");
    let (io, mut t) = setup("One Two", Some("mp3"));
    t[0].duration += 0.5;
    let pcm = render(io, t, RATE, 0.0, 1.0).expect("render early end");
    let [a, b, c, d] = [3.02, 3.1, 4.0, 4.4].map(|s| (s * RATE as f32) as usize * 2);
    assert!(peak(&pcm[a..b]) < 0.9 * peak(&pcm[c..d]), "the fade jumps");
    let (io, t) = setup("Five", None);
    let pcm = render(io, t, RATE, 0.0, 0.0).expect("render 5.1");
    let [left, right] = [0, 1].map(|side| peak(pcm.iter().skip(side).step_by(2)));
    assert!(left > 0.02 && right > 0.02, "5.1 center is missing");
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs the local test server"]
fn player_sends_events_on_null_device() {
    use navify_audio::{Event, Player};
    use std::time::Duration;
    let alsa = std::env::var_os("ALSA_CONFIG_PATH").unwrap_or_default();
    let is_set = std::path::Path::new(&alsa).is_file();
    assert!(is_set, "set ALSA_CONFIG_PATH to the full path of null.conf");
    let ((rt, http), t) = setup("One Two", None);
    let (p, mut rx) = Player::new(rt.clone(), http);
    p.warm(t[0].clone(), 0.0);
    p.play(t[0].clone(), 0.0);
    p.queue_next(Some(t[1].clone()));
    let mut got = Vec::new();
    while got.last() != Some(&Event::Ended) {
        let e = async { tokio::time::timeout(Duration::from_secs(20), rx.recv()).await };
        let e = rt.block_on(e);
        let e = e.unwrap_or_else(|_| panic!("no event in 20 s after {got:?}"));
        got.push(e.expect("engine is running").1);
    }
    assert_eq!(got, [Event::Started(t[1].id.clone()), Event::Ended]);
}

#[test]
#[ignore = "needs FFmpeg with libvorbis"]
fn seeking_in_a_long_vorbis_stream_preserves_the_last_samples() {
    let comment = "a".repeat(96 * 1024);
    let data = encode(
        "anoisesrc=d=360:r=48000:a=0.05:seed=123",
        &format!("-metadata comment={comment} -c:a libvorbis -q:a 6 -f ogg"),
    );
    assert!(data[..100_000].iter().filter(|&&b| b == b'a').count() >= 96 * 1024);
    let (jumps, jumped) = std::sync::mpsc::channel();
    let url = proxy(move |req| {
        let (head, body) = part(&data, req);
        if !req.contains("bytes=-") && !head.contains("bytes 0-") {
            let _ = jumps.send(());
        }
        (head, body)
    });
    let rt = Runtime::new().expect("runtime");
    let track = Track {
        url,
        gain: 1.0,
        duration: 360.0,
        ..Default::default()
    };
    let io = (rt.handle().clone(), client());
    let play = |at| render(io.clone(), vec![track.clone()], RATE, at, 0.0).expect("render");
    let tail = play(341.125);
    assert!(jumped.try_recv().is_ok(), "the seek read all the data");
    assert_eq!(tail.len(), 906_000 * 2);
    let full = play(0.);
    assert_eq!(full.len(), 360 * RATE as usize * 2);
    assert!(full.ends_with(&tail));
    assert!(play(359.96875) == full[full.len() - 3000..]);
}

#[test]
#[ignore = "needs FFmpeg"]
fn rewind_returns_the_original_flac_frames() {
    let open = |extra: &str, unknown: bool, damaged: bool| {
        let args = format!("{extra}-c:a flac -f flac");
        let mut data = encode("anoisesrc=d=2:r=48000:a=0.05:seed=123", &args);
        if unknown {
            data[12..18].fill(0);
        }
        if damaged {
            *data.last_mut().expect("FLAC footer") ^= 1;
        }
        let src = MediaSourceStream::new(Box::new(std::io::Cursor::new(data)), Default::default());
        symphonia::default::get_probe()
            .probe(&Hint::new(), src, Default::default(), Default::default())
            .expect("FLAC")
    };
    let mut f = open("", false, false);
    let read = |f: &mut dyn FormatReader| f.next_packet().expect("read").expect("packet").data;
    let first = read(&mut *f);
    for _ in 1..10 {
        drop(read(&mut *f));
    }
    let seek = |f: &mut dyn FormatReader, ts| {
        let (ts, track_id) = (Timestamp::new(ts), 0);
        let to = SeekTo::Timestamp { ts, track_id };
        f.seek(SeekMode::Accurate, to).expect("seek").actual_ts
    };
    seek(&mut *f, 0);
    assert!(read(&mut *f) == first, "the first frame is different");
    let large = "-sample_fmt s32 -frame_size 32768 ";
    for unknown in [false, true] {
        let mut f = open(large, unknown, false);
        let packets = std::iter::from_fn(|| f.next_packet().expect("read FLAC"));
        let tail = packets.last().expect("last packet");
        assert!(tail.data.len() > 65536);
        assert_eq!(seek(&mut *f, 95_999), tail.pts);
        assert!(read(&mut *f) == tail.data, "the last frame is different");
    }
    let mut f = open(large, false, true);
    seek(&mut *f, 95_999);
    assert!(matches!(f.next_packet(), Err(Error::DecodeError(_))));
}
