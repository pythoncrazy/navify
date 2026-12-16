#[path = "../tests/common/mod.rs"]
mod common;

use super::*;
use std::io::Read;
use symphonia::core::io::MediaSource;

fn assert_passes_through(data: &[u8]) {
    let net = Net::new(AHEAD);
    let mut buffer = net.buffer();
    buffer.len = Some(data.len() as u64);
    (buffer.data, buffer.eof) = (data.to_vec(), true);
    drop(buffer);
    let mut http = Http {
        net,
        pos: 0,
        _tasks: JoinSet::new(),
    };
    assert_eq!(http.byte_len(), Some(data.len() as u64));
    let mut got = Vec::new();
    http.read_to_end(&mut got).expect("read");
    assert_eq!(got, data);
}

#[test]
fn short_ogg_pages_pass_through_without_a_rewrite() {
    let mut data = b"OggS\0\x02".to_vec();
    data.resize(26, 0);
    data.extend([3, 255, 255, 19]);
    data.extend(b"OpusHead");
    (0..=data.len()).for_each(|end| assert_passes_through(&data[..end]));
}

#[test]
fn empty_tags_do_not_hide_audio() {
    let mut data = b"OggS\0".to_vec();
    data.resize(27, 0);
    data.extend(b"OpusTags");
    data.extend([0; 8]);
    assert_passes_through(&data);
}

#[tokio::test]
async fn dropping_an_idle_player_closes_the_event_stream() {
    let http = common::client();
    let (p, mut events) = Player::new(Handle::current(), http);
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(p);
    let event = tokio::time::timeout(Duration::from_secs(2), events.recv()).await;
    assert_eq!(event.expect("the audio thread stops"), None);
}

#[tokio::test]
async fn partial_audio_requires_matching_bounds_and_bytes() {
    let closed = "Connection: close";
    let cases = [
        ("4-2/5", "", closed),
        ("0-5/5", "", closed),
        ("0-18446744073709551615/4", "", closed),
        ("0-3/4", "", closed),
        ("0-3/4", "ab", closed),
        ("0-3/4", "abcde", closed),
        (
            "0-3/4",
            "abcd",
            "Connection: keep-alive\r\nContent-Length: 4",
        ),
    ];
    let mut replies = cases.into_iter();
    let url = common::proxy(move |_| {
        let (range, body, headers) = replies.next().expect("a request");
        let head = format!("206 Partial Content\r\nContent-Range: bytes {range}\r\n{headers}");
        (head, body.into())
    });
    let url: Url = url.parse().expect("url");
    for (range, body, headers) in cases {
        let (net, http) = (Net::new(AHEAD), common::client());
        let r = http.get(url.clone()).send().await.expect("get");
        assert_eq!(reusable(&r), headers != closed);
        if range != "0-3/4" {
            assert_eq!(content_range(&r), None);
            continue;
        }
        assert_eq!(content_range(&r), Some((0..4, 4)));
        net.buffer().len = Some(4);
        let remote = Remote {
            net: net.clone(),
            http,
            url: url.clone(),
        };
        let done = tokio::time::timeout(Duration::from_secs(2), remote.fetch(r)).await;
        if body == "abcd" {
            assert!(done.is_err(), "The download waits for the reader.");
            assert_eq!(net.buffer().data, b"abcd");
        } else {
            done.expect("bad range stops");
            assert!(net.buffer().error.is_some());
            assert!(net.buffer().end() <= 4);
        }
    }
}

#[test]
fn a_file_that_is_not_audio_gives_a_clear_error() {
    let url = common::proxy(|req| common::part(&[b'x'; 9000], req));
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let track = Track {
        url,
        ..Default::default()
    };
    let io = (rt.handle().clone(), common::client());
    let error = render(io, vec![track], 48_000, 0.0, 0.0).expect_err("not audio");
    assert_eq!(error.to_string(), "Navify cannot play this audio format.");
}

#[test]
#[ignore = "needs FFmpeg"]
fn a_rewind_of_a_long_mp3_gives_the_first_samples() {
    let data = common::encode(
        "anoisesrc=d=600:r=48000:a=0.2:seed=1",
        "-ac 2 -q:a 0 -f mp3",
    );
    let url = common::proxy(move |req| common::part(&data, req));
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _runtime = rt.enter();
    let io = (rt.handle().clone(), common::client());
    let t = Track {
        url,
        gain: 1.0,
        ..Default::default()
    };
    let open = |at| Source::open(t.clone(), &io, at, Net::new(AHEAD)).expect("open");
    let read = |s: &mut Source| {
        let mut out = vec![0.0; 9600];
        assert_eq!(s.fill(&mut out, 48_000).expect("read"), 4800);
        out
    };
    let (first, mut late) = (read(&mut open(0.0)), open(500.0));
    read(&mut late);
    assert!(late.net.buffer().start > 0);
    late.seek(0.0).expect("rewind");
    assert_eq!(late.pos(), 0.0);
    assert_eq!(read(&mut late), first);
}
