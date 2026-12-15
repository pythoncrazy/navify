mod common;

use common::{encode, part, proxy};
use navify_audio::{Track, render};
use std::sync::OnceLock;
use symphonia::core::formats::{SeekMode, SeekTo, probe::Hint};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::units::Timestamp;
use tokio::runtime::{Handle, Runtime};

const RATE: u32 = 48_000;

fn setup(titles: &str, format: Option<&str>) -> ((Handle, reqwest::Client), Vec<Track>) {
    static RT: OnceLock<Runtime> = OnceLock::new();
    #[expect(deprecated, reason = "Use ring without a second TLS provider")]
    let _ = rustls::crypto::ring::default_provider().install_default();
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
        let duration = s["duration"].as_f64().expect("duration") as f32;
        let (gain, transcoded) = (1.0, format.is_some());
        Track {
            id,
            url,
            gain,
            transcoded,
            duration,
            rate: 0,
            kbps: 0,
        }
    };
    let rt = RT.get_or_init(|| Runtime::new().expect("runtime"));
    let tracks = titles.split(' ').map(track).collect();
    ((rt.handle().clone(), reqwest::Client::new()), tracks)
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
        let got = pcm.len() as f32 / 2.0 / RATE as f32;
        assert!(
            (got - want).abs() <= tol,
            "{case}: {got:.4} s, not {want:.4} s"
        );
    }
    for (seek, want) in [(0.0, 3.0), (1.0, 2.0), (0.375, 2.625), (1.375, 1.625)] {
        let (io, mut t) = setup("One", Some("mp3"));
        let up = t[0].url.clone();
        let at = proxy(move |req| {
            let off = req.split("timeOffset=").nth(1).map(|s| s.split(' ').next());
            let url = format!("{up}&timeOffset={}", off.flatten().unwrap_or("0"));
            let body = reqwest::blocking::get(url).and_then(|r| r.bytes());
            ("200 OK".into(), body.expect("get").to_vec())
        });
        (t[0].url, t[0].transcoded) = (format!("http://{at}/?a=1"), false);
        let pcm = render(io, t, RATE, seek, 0.0).expect("render without range support");
        let got = pcm.len() as f32 / 2.0 / RATE as f32;
        assert!(
            (got - want).abs() <= 0.08,
            "no range, seek {seek}: {got:.4} s"
        );
    }
    let (io, mut t) = setup("Four", None);
    let up = t[0].url.clone();
    let at = proxy(move |_| {
        let body = reqwest::blocking::get(&up).and_then(|r| r.bytes());
        ("200 OK".into(), body.expect("get").repeat(2))
    });
    (t[0].url, t[0].transcoded, t[0].duration) = (format!("http://{at}/live"), true, 0.0);
    let pcm = render(io, t, RATE, 0.0, 0.0).expect("render a chained stream");
    let got = pcm.len() as f32 / 2.0 / RATE as f32;
    assert!((got - 4.0).abs() <= 0.05, "chained stream: {got:.4} s");
    let (io, t) = setup("One", None);
    let peak = |gain| {
        let mut t = t.clone();
        t[0].gain = gain;
        let pcm = render(io.clone(), t, RATE, 0.0, 0.0).expect("render");
        pcm.iter().fold(0f32, |m, s| m.max(s.abs()))
    };
    let ratio = peak(0.25) / peak(1.0);
    assert!((ratio - 0.25).abs() <= 0.001, "gain ratio {ratio}");
    let (io, mut t) = setup("One Two", Some("mp3"));
    t[0].duration += 0.5;
    let pcm = render(io, t, RATE, 0.0, 1.0).expect("render early end");
    let peak = |a: f32, b: f32| {
        let at = |s: f32| (s * RATE as f32) as usize * 2;
        pcm[at(a)..at(b)].iter().fold(0f32, |m, s| m.max(s.abs()))
    };
    assert!(peak(3.02, 3.1) < 0.9 * peak(4.0, 4.4), "the fade jumps");
    let (io, t) = setup("Five", None);
    let pcm = render(io, t, RATE, 0.0, 0.0).expect("render 5.1");
    let side = |j| {
        pcm.iter()
            .skip(j)
            .step_by(2)
            .fold(0f32, |m, s| m.max(s.abs()))
    };
    assert!(side(0) > 0.02 && side(1) > 0.02, "5.1 center is missing");
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs the local test server"]
fn player_sends_events_on_null_device() {
    use navify_audio::{Event, Player};
    use std::time::Duration;
    let alsa = std::env::var_os("ALSA_CONFIG_PATH");
    let alsa = alsa.filter(|p| std::path::Path::new(p).is_file());
    assert!(
        alsa.is_some(),
        "set ALSA_CONFIG_PATH to the full path of tests/null.conf"
    );
    let ((rt, http), t) = setup("One Two", None);
    let (p, mut rx) = Player::new(rt.clone(), http);
    p.warm(t[0].clone(), 0.0);
    p.play(t[0].clone(), 0.0);
    p.queue_next(Some(t[1].clone()));
    let mut got = Vec::new();
    while got.last() != Some(&Event::Ended) {
        let e =
            rt.block_on(async { tokio::time::timeout(Duration::from_secs(20), rx.recv()).await });
        let e = e.unwrap_or_else(|_| panic!("no event in 20 s after {got:?}"));
        got.push(e.expect("engine is running").1);
    }
    assert_eq!(got, [Event::Started(t[1].id.clone()), Event::Ended]);
}

#[test]
#[ignore = "needs FFmpeg with libvorbis"]
fn seeking_in_a_long_vorbis_stream_preserves_the_last_samples() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    #[expect(deprecated, reason = "Use ring without a second TLS provider")]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let comment = "a".repeat(96 * 1024);
    let data = encode(
        "anoisesrc=d=360:r=48000:a=0.05:seed=123",
        &format!("-metadata comment={comment} -c:a libvorbis -q:a 6 -f ogg"),
    );
    assert!(data[..100_000].iter().filter(|&&b| b == b'a').count() >= 96 * 1024);
    let jumped = Arc::new(AtomicBool::new(false));
    let jump = jumped.clone();
    let addr = proxy(move |req| {
        let (head, body) = part(&data, req);
        if !req.contains("bytes=-") && !head.contains("bytes 0-") {
            jump.store(true, Ordering::Relaxed);
        }
        (head, body)
    });
    let rt = Runtime::new().expect("runtime");
    let track = Track {
        url: format!("http://{addr}/"),
        gain: 1.0,
        duration: 360.0,
        ..Default::default()
    };
    let io = (
        rt.handle().clone(),
        reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .expect("client"),
    );
    let play = |at| render(io.clone(), vec![track.clone()], RATE, at, 0.0).expect("render");
    let tail = play(341.125);
    assert!(jumped.load(Ordering::Relaxed));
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
    let read = |f: &mut dyn symphonia::core::formats::FormatReader| {
        f.next_packet().expect("read").expect("packet").data
    };
    let first = read(&mut *f);
    for _ in 1..10 {
        drop(read(&mut *f));
    }
    let start = SeekTo::Timestamp {
        ts: Timestamp::ZERO,
        track_id: 0,
    };
    f.seek(SeekMode::Accurate, start).expect("rewind");
    assert!(
        read(&mut *f) == first,
        "Rewind must return the first FLAC frame."
    );
    let large = "-sample_fmt s32 -frame_size 32768 ";
    let end = || SeekTo::Timestamp {
        ts: Timestamp::new(95_999),
        track_id: 0,
    };
    for unknown in [false, true] {
        let mut f = open(large, unknown, false);
        let tail = std::iter::from_fn(|| f.next_packet().expect("read FLAC"))
            .last()
            .expect("last packet");
        assert!(tail.data.len() > 65536);
        let at = f
            .seek(SeekMode::Accurate, end())
            .expect("seek to the last sample");
        assert_eq!(at.actual_ts, tail.pts);
        assert!(
            read(&mut *f) == tail.data,
            "Seek must return the last FLAC frame."
        );
    }
    let mut f = open(large, false, true);
    f.seek(SeekMode::Accurate, end())
        .expect("seek to the damaged frame");
    assert!(matches!(
        f.next_packet(),
        Err(symphonia::core::errors::Error::DecodeError(_))
    ));
}
