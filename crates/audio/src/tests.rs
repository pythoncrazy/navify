#[path = "../tests/common/mod.rs"]
mod common;

use super::*;
use std::io::Read;
use symphonia::core::io::MediaSource;

fn source(data: Vec<u8>) -> Http {
    let net = Net::new(AHEAD);
    let mut buffer = net.buffer();
    buffer.len = Some(data.len() as u64);
    (buffer.data, buffer.eof) = (data, true);
    drop(buffer);
    Http {
        net,
        pos: 0,
        _tasks: JoinSet::new(),
    }
}

#[test]
fn short_ogg_pages_pass_through_without_a_rewrite() {
    let mut data = b"OggS\0\x02".to_vec();
    data.resize(26, 0);
    data.extend([3, 255, 255, 19]);
    data.extend(b"OpusHead");
    for end in 0..=data.len() {
        let mut http = source(data[..end].to_vec());
        let mut got = Vec::new();
        http.read_to_end(&mut got).expect("read");
        assert_eq!(got, data[..end]);
    }
}

#[test]
fn empty_tags_do_not_hide_audio() {
    let mut data = b"OggS\0".to_vec();
    data.resize(27, 0);
    data.extend(b"OpusTags");
    data.extend([0; 8]);
    let mut http = source(data.clone());
    assert_eq!(http.byte_len(), Some(data.len() as u64));
    let mut got = Vec::new();
    http.read_to_end(&mut got).expect("read");
    assert_eq!(got, data);
}

#[tokio::test]
async fn dropping_an_idle_player_closes_the_event_stream() {
    let http = common::client().build().expect("client");
    let (p, mut events) = Player::new(Handle::current(), http);
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(p);
    let event = tokio::time::timeout(Duration::from_secs(2), events.recv()).await;
    assert_eq!(event.expect("the audio thread stops"), None);
}

#[tokio::test]
async fn partial_audio_requires_matching_bounds_and_bytes() {
    use std::io::{BufRead, BufReader, Write};
    let http = common::client().build().expect("client");
    let server = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let url: Url = format!("http://{}/", server.local_addr().expect("address"))
        .parse()
        .expect("url");
    let send = thread::spawn(move || {
        for (i, (range, body)) in [
            ("4-2/5", ""),
            ("0-5/5", ""),
            ("0-18446744073709551615/4", ""),
            ("0-3/4", ""),
            ("0-3/4", "ab"),
            ("0-3/4", "abcde"),
            ("0-3/4", "abcd"),
        ]
        .into_iter()
        .enumerate()
        {
            let (mut c, _) = server.accept().expect("accept");
            BufReader::new(&c)
                .lines()
                .map_while(Result::ok)
                .take_while(|l| !l.is_empty())
                .for_each(drop);
            let tail = match i {
                6 => "Connection: keep-alive\r\nContent-Length: 4",
                _ => "Connection: close",
            };
            write!(
                c,
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {range}\r\n{tail}\r\n\r\n{body}"
            )
            .expect("response");
        }
    });
    for i in 0..7 {
        let r = http.get(url.clone()).send().await.expect("get");
        assert_eq!(reusable(&r), i == 6);
        if i < 3 {
            assert_eq!(Span::of(&r), None);
            continue;
        }
        assert_eq!(
            Span::of(&r),
            Some(Span {
                start: 0,
                end: 4,
                total: 4
            })
        );
        let net = Net::new(AHEAD);
        net.buffer().len = Some(4);
        if i == 6 {
            let h = tokio::spawn(fetch(net.clone(), http.clone(), url.clone(), r));
            tokio::time::timeout(Duration::from_secs(2), async {
                while net.buffer().end() != 4 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("valid range");
            h.abort();
            assert_eq!(net.buffer().data, b"abcd");
        } else {
            tokio::time::timeout(
                Duration::from_secs(2),
                fetch(net.clone(), http.clone(), url.clone(), r),
            )
            .await
            .expect("bad range stops");
            assert!(net.buffer().error.is_some());
            assert!(net.buffer().end() <= 4);
        }
    }
    send.join().expect("server");
}

#[test]
#[ignore = "needs FFmpeg"]
fn a_rewind_of_a_long_mp3_gives_the_first_samples() {
    let data = common::encode(
        "anoisesrc=d=600:r=48000:a=0.2:seed=1",
        "-ac 2 -q:a 0 -f mp3",
    );
    let addr = common::proxy(move |req| common::part(&data, req));
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _runtime = rt.enter();
    let http = common::client().build().expect("client");
    let (io, url) = ((rt.handle().clone(), http), format!("http://{addr}/"));
    let t = Track {
        url,
        gain: 1.0,
        ..Default::default()
    };
    let open = |at| Source::open(t.clone(), &io, 48_000, at, Net::new(AHEAD)).expect("open");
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
