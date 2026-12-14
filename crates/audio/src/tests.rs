use super::*;

fn source(data: Vec<u8>) -> Http {
    let net = Net::new(AHEAD);
    let mut st = net.st();
    st.len = Some(data.len() as u64);
    st.data = data;
    st.eof = true;
    drop(st);
    Http {
        net,
        pos: 0,
        _task: JoinSet::new(),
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
    #[expect(deprecated, reason = "Use ring without a second TLS provider")]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (p, mut events) = Player::new(Handle::current(), Client::new());
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(p);
    let event = tokio::time::timeout(Duration::from_secs(2), events.recv()).await;
    assert_eq!(event.expect("the audio thread stops"), None);
}

#[tokio::test]
async fn partial_audio_requires_matching_bounds_and_bytes() {
    use std::io::{BufRead, BufReader, Write};
    #[expect(deprecated, reason = "Use ring without a second TLS provider")]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let http = Client::builder().no_proxy().build().expect("client");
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
            assert_eq!(range(&r), None);
            continue;
        }
        assert_eq!(range(&r), Some((0, 4, 4)));
        let net = Net::new(AHEAD);
        net.st().len = Some(4);
        if i == 6 {
            let h = tokio::spawn(fetch(net.clone(), http.clone(), url.clone(), r));
            tokio::time::timeout(Duration::from_secs(2), async {
                while net.st().end() != 4 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("valid range");
            h.abort();
            assert_eq!(net.st().data, b"abcd");
        } else {
            tokio::time::timeout(
                Duration::from_secs(2),
                fetch(net.clone(), http.clone(), url.clone(), r),
            )
            .await
            .expect("bad range stops");
            assert!(net.st().err.is_some());
            assert!(net.st().end() <= 4);
        }
    }
    send.join().expect("server");
}
