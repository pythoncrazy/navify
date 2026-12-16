use std::io::{BufRead, BufReader, Write};
use std::process::Command;

pub fn client() -> reqwest::ClientBuilder {
    #[expect(deprecated, reason = "Use ring without a second TLS provider")]
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder().no_proxy()
}

pub fn encode(source: &str, args: &str) -> Vec<u8> {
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

pub fn proxy(body: impl Fn(&str) -> (String, Vec<u8>) + Send + 'static) -> std::net::SocketAddr {
    let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let at = l.local_addr().expect("address");
    std::thread::spawn(move || {
        for mut c in l.incoming().map(|c| c.expect("accept")) {
            let mut req = String::new();
            let mut reader = BufReader::new(&c);
            while reader.read_line(&mut req).expect("request") > 0 && !req.ends_with("\r\n\r\n") {}
            if req.is_empty() {
                continue;
            }
            let (status, body) = body(&req);
            let head = format!("HTTP/1.1 {status}\r\nConnection: close\r\n\r\n");
            let _ = c
                .write_all(head.as_bytes())
                .and_then(|_| c.write_all(&body));
        }
    });
    at
}

pub fn part(data: &[u8], request: &str) -> (String, Vec<u8>) {
    let request = request.to_ascii_lowercase();
    let range = request.split("range: bytes=").nth(1).expect("range");
    let (lo, hi) = range
        .lines()
        .next()
        .and_then(|r| r.split_once('-'))
        .expect("byte bounds");
    let (end, hi) = (data.len() - 1, hi.parse().expect("end"));
    let (lo, hi) = match lo.parse::<usize>() {
        Ok(lo) => (lo, end.min(hi)),
        Err(_) => ((end + 1).saturating_sub(hi), end),
    };
    let head = format!(
        "206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {lo}-{hi}/{}",
        hi + 1 - lo,
        end + 1
    );
    (head, data[lo..=hi].to_vec())
}
