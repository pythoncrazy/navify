use std::io::{BufRead, BufReader, Write};
use std::process::Command;

pub fn client() -> reqwest::Client {
    #[expect(deprecated, reason = "Use ring without a second TLS provider")]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder().no_proxy();
    let client = client.timeout(std::time::Duration::from_secs(20));
    client.build().expect("client")
}

pub fn encode(source: &str, args: &str) -> Vec<u8> {
    let id = (std::process::id(), std::thread::current().id());
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp");
    std::fs::create_dir_all(&folder).expect("the test folder");
    let path = folder.join(format!("navify-decode-{id:?}"));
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

pub fn proxy(mut body: impl FnMut(&str) -> (String, Vec<u8>) + Send + 'static) -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}/", l.local_addr().expect("address"));
    std::thread::spawn(move || {
        for mut c in l.incoming().map(|c| c.expect("accept")) {
            let mut req = String::new();
            let mut reader = BufReader::new(&c);
            while reader.read_line(&mut req).expect("request") > 0 && !req.ends_with("\r\n\r\n") {}
            if req.is_empty() {
                continue;
            }
            let (head, body) = body(&req);
            let _ = write!(c, "HTTP/1.1 {head}\r\n\r\n").and_then(|()| c.write_all(&body));
        }
    });
    url
}

pub fn part(data: &[u8], request: &str) -> (String, Vec<u8>) {
    let request = request.to_ascii_lowercase();
    let mut lines = request.lines();
    let range = lines.find_map(|line| line.strip_prefix("range: bytes="));
    let (lo, hi) = range.and_then(|r| r.split_once('-')).expect("byte bounds");
    let (end, hi) = (data.len() - 1, hi.parse().expect("end"));
    let (lo, hi) = match lo.parse::<usize>() {
        Ok(lo) => (lo, end.min(hi)),
        Err(_) => ((end + 1).saturating_sub(hi), end),
    };
    let head = format!(
        "206 Partial Content\r\nConnection: close\r\nContent-Length: {}\r\n\
         Content-Range: bytes {lo}-{hi}/{}",
        hi + 1 - lo,
        end + 1
    );
    (head, data[lo..=hi].to_vec())
}
