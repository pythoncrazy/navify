#[path = "../tests/common/mod.rs"]
mod common;

use super::*;
use std::io::Read;
use symphonia::core::io::{MediaSource, MediaSourceStream, Monitor, ReadBytes};

fn assert_passes_through(data: &[u8]) {
    let net = Net::new(AHEAD);
    let mut buffer = net.buffer();
    buffer.len = Some(data.len() as u64);
    (buffer.data, buffer.eof) = (data.to_vec(), true);
    drop(buffer);
    let mut http = Http {
        net,
        pos: 0,
        _tasks: Default::default(),
    };
    assert_eq!(http.byte_len(), Some(data.len() as u64));
    let mut got = Vec::new();
    http.read_to_end(&mut got).expect("read");
    assert_eq!(got, data);
}

#[test]
fn a_short_first_read_keeps_the_mp4_head() {
    let net = Net::new(AHEAD);
    let mut buffer = net.buffer();
    (buffer.len, buffer.probed) = (Some(12), Some(Vec::new()));
    buffer.data = b"\0\0\0\x0c".to_vec();
    drop(buffer);
    let mut http = Http {
        net: net.clone(),
        pos: 0,
        _tasks: Default::default(),
    };
    let mut out = [0; 12];
    assert_eq!(http.read(&mut out).expect("read"), 4);
    net.buffer().data.extend(b"ftypM4A ");
    assert_eq!(http.read(&mut out).expect("read"), 8);
    let head = net.buffer().probed.clone();
    assert_eq!(head.as_deref(), Some(&b"\0\0\0\x0cftypM4A "[..]));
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

fn after_tags(data: Vec<u8>) -> (u64, bool) {
    let source = Box::new(std::io::Cursor::new(data));
    let mut reader = MediaSourceStream::new(source, Default::default());
    let skipped = skip_tags(&mut reader, 0).expect("read tags");
    (reader.pos(), skipped)
}

#[test]
fn empty_tags_do_not_hide_audio_in_a_large_file() {
    let mut data = b"OggS\0".to_vec();
    data.resize(27, 0);
    data.extend(b"OpusTags");
    data.extend([0; 8]);
    data.resize(150_000, 0);
    assert_eq!(after_tags(data), (0, false));
}

#[test]
fn a_large_comment_can_have_more_tags_before_the_audio() {
    let mut bytes = b"OggS\0".to_vec();
    bytes.resize(26, 0);
    bytes.extend([2, 255, 255]);
    bytes.extend(b"OpusTags");
    bytes.extend(0u32.to_le_bytes());
    bytes.extend(2u32.to_le_bytes());
    bytes.extend((260u32 * 510 - 20).to_le_bytes());
    bytes.resize(260 * 539 + 28, 0);
    bytes.extend(6u32.to_le_bytes());
    bytes.extend(b"NAME=x");
    let at = bytes.len() as u64;
    let head = |page: u32| {
        let mut head = [0; 27];
        head[..4].copy_from_slice(b"OggS");
        head[18..22].copy_from_slice(&page.to_le_bytes());
        head
    };
    let with = |page| [&*bytes, &head(page)].concat();
    assert_eq!(after_tags(with(262)), (0, false));
    assert_eq!(after_tags(with(261)), (at, true));
    let short = &bytes[..260 * 539 + 28 - 27];
    let other_sizes = [short, &head(260), &head(261)].concat();
    assert_eq!(after_tags(other_sizes), (0, false));
}

#[test]
fn the_last_tag_page_does_not_hide_the_audio() {
    for art in (1_800_000u32..1_808_200).step_by(500) {
        let mut tags = b"OpusTags\0\0\0\0\x01\0\0\0".to_vec();
        tags.extend(art.to_le_bytes());
        tags.resize(20 + art as usize, 0);
        let (mut bytes, mut number) = (Vec::new(), 1u32);
        let mut page = |flags, body: &[u8], last: bool| {
            bytes.extend(b"OggS\0");
            bytes.push(flags);
            bytes.extend([0; 12]);
            bytes.extend(number.to_le_bytes());
            bytes.extend([0; 4]);
            let n = body.len() / 255 + usize::from(last);
            bytes.push(n as u8);
            bytes.extend((0..n).map(|i| (body.len() - i * 255).min(255) as u8));
            bytes.extend(body);
            number += 1;
            bytes.len() as u64
        };
        let mut at = 0;
        for (i, body) in tags.chunks(8160).enumerate() {
            at = page(u8::from(i > 0), body, body.len() < 8160);
        }
        page(0, &[0; 4000], true);
        assert_eq!(after_tags(bytes), (at, true), "cover of {art} bytes");
    }
}

#[test]
fn opus_packets_have_the_correct_length() {
    assert_eq!(opus_samples(&[0x83, 0xf0]), Some(5760));
    assert_eq!(opus_samples(&[0x19]), Some(5760));
    assert_eq!(opus_samples(&[0x83, 49]), None);
    assert_eq!(opus_samples(&[0x83]), None);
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
    let retry = ("2-3/4", "cd", closed);
    let mut replies = cases
        .into_iter()
        .flat_map(move |case| std::iter::once(case).chain((case.1 == "ab").then_some(retry)));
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
        if matches!(body, "ab" | "abcd") {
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
fn a_server_error_in_place_of_audio_gives_its_text() {
    let body = r#"{"subsonic-response":{"status":"failed","error":{"code":70}}}"#;
    let url = common::proxy(move |_| {
        let head = format!(
            "200 OK\r\nContent-Type: application/json\r\nContent-Length: {}",
            body.len()
        );
        (head, body.into())
    });
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let track = Track {
        url,
        ..Default::default()
    };
    let io = (rt.handle().clone(), common::client());
    let error = render(io, vec![track], 48_000, 0.0, 0.0).expect_err("no audio");
    assert_eq!(error.to_string(), body);
}

#[test]
fn a_server_that_is_away_gives_a_clear_error() {
    let gone = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}/", gone.local_addr().expect("address"));
    drop(gone);
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let track = Track {
        url,
        ..Default::default()
    };
    let io = (rt.handle().clone(), common::client());
    let error = render(io, vec![track], 48_000, 0.0, 0.0).expect_err("no server");
    let error = error.to_string();
    assert!(
        error.starts_with("Could not connect to the server. "),
        "{error}"
    );
}

#[test]
fn a_broken_download_gives_the_network_error() {
    let mut sent = 0;
    let url = common::proxy(move |req| {
        let (head, body) = common::part(&[b'x'; 9000], req);
        let end = 100usize.saturating_sub(sent).min(body.len());
        sent += end;
        (head, body[..end].to_vec())
    });
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let track = Track {
        url,
        ..Default::default()
    };
    let io = (rt.handle().clone(), common::client());
    let error = render(io, vec![track], 48_000, 0.0, 0.0).expect_err("broken download");
    let text = "The request failed. end of file before message length reached.";
    assert_eq!(error.to_string(), text);
}

#[test]
fn a_download_that_breaks_early_starts_again() {
    let mut wav = [&b"RIFF"[..], &(36 + 576_000u32).to_le_bytes(), b"WAVEfmt "].concat();
    wav.extend(
        [16, 0x0002_0001, 48_000, 192_000, 0x0010_0004]
            .map(u32::to_le_bytes)
            .concat(),
    );
    wav.extend([&b"data"[..], &576_000u32.to_le_bytes()].concat());
    wav.extend((0..576_000u32).map(|i| (i % 251) as u8));
    let mut first = true;
    let url = common::proxy(move |req| {
        let (head, mut body) = common::part(&wav, req);
        if std::mem::take(&mut first) {
            body.truncate(40_000);
        }
        (head, body)
    });
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let track = Track {
        url,
        gain: 1.0,
        ..Default::default()
    };
    let io = (rt.handle().clone(), common::client());
    let pcm = render(io, vec![track], 48_000, 0.0, 0.0).expect("the download starts again");
    assert_eq!(pcm.len(), 288_000);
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

#[test]
#[ignore = "needs FFmpeg"]
fn a_second_matroska_seek_before_a_read_finds_its_time() {
    let noise = "anoisesrc=d=20:r=48000:a=0.2:seed=1";
    let data = common::encode(noise, "-ac 2 -c:a flac -f matroska");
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
        let mut out = vec![0.0; 96_000];
        assert_eq!(s.fill(&mut out, 48_000).expect("read"), 48_000);
        out
    };
    let mut twice = open(13.0);
    twice.seek(10.0).expect("seek");
    assert!(read(&mut twice) == read(&mut open(10.0)));
}

#[tokio::test]
async fn old_audio_does_not_undo_a_new_seek() {
    let (_commands, receiver) = std::sync::mpsc::channel();
    let (events, _events) = tokio::sync::mpsc::unbounded_channel();
    let (turns, turn_receiver) = watch::channel(Turn::default());
    let shared = Arc::new(Shared::default());
    let mut engine = engine::Engine::new(
        receiver,
        events,
        shared.clone(),
        (Handle::current(), common::client()),
        turn_receiver,
    );
    let mark = engine::Mark {
        at: 4_000,
        pos: Some(2.997),
        event: None,
    };
    engine.marks.push_back(mark);
    shared.rate.store(48_000, Relaxed);
    shared.heard.store(4_000, Relaxed);
    shared.hold_pos(7.997);
    turns.send_modify(|turn| turn.seek += 1);
    engine.report();
    assert_eq!(shared.now(), 7.997);
}

#[test]
fn a_new_next_song_keeps_the_audio_that_the_device_did_not_read() {
    let mut wav = [&b"RIFF"[..], &(36 + 19_200u32).to_le_bytes(), b"WAVEfmt "].concat();
    wav.extend(
        [16, 0x0002_0001, 48_000, 192_000, 0x0010_0004]
            .map(u32::to_le_bytes)
            .concat(),
    );
    wav.extend([&b"data"[..], &19_200u32.to_le_bytes()].concat());
    wav.resize(wav.len() + 19_200, 0);
    let url = common::proxy(move |req| common::part(&wav, req));
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _runtime = rt.enter();
    let io = (rt.handle().clone(), common::client());
    let (commands, receiver) = std::sync::mpsc::channel();
    let (events, _events) = tokio::sync::mpsc::unbounded_channel();
    let (_turns, turn_receiver) = watch::channel(Turn::default());
    let shared = Arc::new(Shared::default());
    let mut engine =
        engine::Engine::new(receiver, events, shared.clone(), io.clone(), turn_receiver);
    let track = Track {
        url,
        ..Default::default()
    };
    let source = Source::open(track.clone(), &io, 0.0, Net::new(AHEAD)).expect("open");
    (engine.mixer.previous, engine.mixer.rate) = (Some(source), 48_000);
    engine.marks.push_back(engine::Mark {
        at: 120_000,
        pos: None,
        event: Some(Event::Ended),
    });
    shared.rate.store(48_000, Relaxed);
    shared.set_pos(59.4, 0);
    shared.lag.store(24_000, Relaxed);
    shared.read.store(4_800, Relaxed);
    shared.paused.store(true, Relaxed);
    commands
        .send(engine::Command::Next(Some(track)))
        .expect("send");
    engine.read_commands().expect("commands");
    assert_eq!(shared.pos.get(), 59.4 + 0.05);
}

#[test]
fn an_interrupted_open_keeps_the_next_track() {
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _runtime = rt.enter();
    let io = (rt.handle().clone(), common::client());
    let track = Track {
        url: "http://127.0.0.1:1/".into(),
        ..Default::default()
    };
    let (_seek, turns) = watch::channel(Turn { play: 0, seek: 1 });
    INTERRUPT.set(Some((turns, Turn::default())));
    let mut next = Some(Preload::new(track.clone(), 0.0));
    let source = Preload::take(&mut next, &io).expect("a preload");
    INTERRUPT.set(None);
    assert!(source.is_err());
    assert_eq!(next.map(|p| p.track), Some(track));
}

#[test]
fn a_play_opens_the_track_again_after_a_failed_warm_open() {
    let mut wav =
        b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0\x80\xbb\0\0\0\xee\x02\0\x04\0\x10\0".to_vec();
    wav.extend(b"data\0\xee\x02\0");
    wav.resize(wav.len() + 192_000, 0);
    let riff = (wav.len() as u32 - 8).to_le_bytes();
    wav[4..8].copy_from_slice(&riff);
    let mut failed = false;
    let url = common::proxy(move |req| match std::mem::replace(&mut failed, true) {
        false => (
            "503 Service Unavailable\r\nConnection: close".into(),
            Vec::new(),
        ),
        true => common::part(&wav, req),
    });
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _runtime = rt.enter();
    let io = (rt.handle().clone(), common::client());
    let track = Track {
        url,
        gain: 1.0,
        ..Default::default()
    };
    let mut warm = Preload::new(track, 0.0);
    warm.start(&io, Duration::ZERO);
    while !warm.is_open() {
        thread::sleep(Duration::from_millis(5));
    }
    let source = Preload::take(&mut Some(warm), &io).expect("a preload");
    assert!(source.is_ok(), "{:?}", source.err());
}

#[test]
fn a_jump_after_a_broken_download_loads_the_new_place() {
    let data: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
    let url = common::proxy(move |req| match req.contains("bytes=0-") {
        true => {
            let head = "206 Partial Content\r\nConnection: close\r\nContent-Length: 65536\r\n\
                        Content-Range: bytes 0-65535/200000";
            (head.into(), Vec::new())
        }
        false => common::part(&data, req),
    });
    let url: Url = url.parse().expect("url");
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _runtime = rt.enter();
    let (stop, turns) = watch::channel(Turn { play: 1, seek: 0 });
    for _ in 0..16 {
        let (net, http) = (Net::new(AHEAD), common::client());
        net.buffer().len = Some(200_000);
        let first = http
            .get(url.clone())
            .header("Range", "bytes=0-65535")
            .send();
        let first = rt.block_on(first).expect("a reply");
        INTERRUPT.set(Some((turns.clone(), Turn::default())));
        let mut reader = Http {
            net: net.clone(),
            pos: 150_000,
            _tasks: Default::default(),
        };
        assert!(
            reader.read(&mut [0; 4]).is_err(),
            "The read waits for the jump."
        );
        INTERRUPT.set(None);
        let remote = Remote {
            net: net.clone(),
            http,
            url: url.clone(),
        };
        let fetch = rt.spawn(remote.fetch(first));
        let waited = Instant::now();
        while net.buffer().data.is_empty() && waited.elapsed() < Duration::from_secs(1) {
            std::thread::sleep(Duration::from_millis(5));
        }
        fetch.abort();
        let buffer = net.buffer();
        assert_eq!(
            (buffer.start, buffer.data.first()),
            (150_000, Some(&(150_000u32 as u8)))
        );
    }
    drop(stop);
}

fn sine_wav(from: f64) -> Vec<u8> {
    let frames = ((6.0 - from) * 48_000.0) as u32;
    let mut out = [&b"RIFF"[..], &(36 + frames * 4).to_le_bytes(), b"WAVEfmt "].concat();
    out.extend(
        [16, 0x0002_0001, 48_000, 192_000, 0x0010_0004]
            .map(u32::to_le_bytes)
            .concat(),
    );
    out.extend([&b"data"[..], &(frames * 4).to_le_bytes()].concat());
    for n in 0..frames {
        let t = from + f64::from(n) / 48_000.0;
        let v = ((t * 440.0 * std::f64::consts::TAU).sin() * 8000.0) as i16;
        out.extend([v.to_le_bytes(), v.to_le_bytes()].concat());
    }
    out
}

#[test]
fn a_broken_transcoded_stream_opens_again_at_the_position() {
    let whole = sine_wav(0.0);
    let url = common::proxy(move |req| match req.split("timeOffset=").nth(1) {
        None => {
            let head = format!(
                "200 OK\r\nConnection: close\r\nContent-Length: {}",
                whole.len()
            );
            (head, whole[..whole.len() / 2].to_vec())
        }
        Some(rest) => {
            let at = rest.split([' ', '&']).next().expect("an offset");
            let rest = sine_wav(at.parse().expect("a time"));
            (
                format!(
                    "200 OK\r\nConnection: close\r\nContent-Length: {}",
                    rest.len()
                ),
                rest,
            )
        }
    });
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let track = Track {
        url: format!("{url}?a=1"),
        gain: 1.0,
        duration: 6.0,
        transcoded: true,
        ..Default::default()
    };
    let io = (rt.handle().clone(), common::client());
    let pcm = render(io, vec![track], 48_000, 0.0, 0.0).expect("the stream opens again");
    let secs = pcm.len() as f32 / 2.0 / 48_000.0;
    assert!((secs - 6.0).abs() < 0.1, "{secs} s");
}

#[test]
fn opus_in_mp4_has_the_pre_skip_and_gain_in_big_endian_order() {
    use symphonia::core::codecs::{CodecParameters, audio::AudioCodecParameters};
    use symphonia::core::formats::{well_known::FORMAT_ID_ISOMP4, *};
    use symphonia::core::{meta::Metadata, packet::Packet};
    struct Mp4(FormatInfo, MediaInfo, Vec<symphonia::core::formats::Track>);
    impl FormatReader for Mp4 {
        fn format_info(&self) -> &FormatInfo {
            &self.0
        }
        fn media_info(&self) -> &MediaInfo {
            &self.1
        }
        fn metadata(&mut self) -> Metadata<'_> {
            unreachable!()
        }
        fn seek(&mut self, _: SeekMode, _: SeekTo) -> symphonia::core::errors::Result<SeekedTo> {
            unreachable!()
        }
        fn tracks(&self) -> &[symphonia::core::formats::Track] {
            &self.2
        }
        fn next_packet(&mut self) -> symphonia::core::errors::Result<Option<Packet>> {
            Ok(None)
        }
        fn into_inner<'s>(self: Box<Self>) -> MediaSourceStream<'s>
        where
            Self: 's,
        {
            unreachable!()
        }
    }
    let params = AudioCodecParameters {
        codec: symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS,
        sample_rate: Some(48_000),
        extra_data: Some(Box::new(
            *b"OpusHead\x00\x02\x01\x38\x00\x00\xbb\x80\xfe\x80\x00",
        )),
        ..Default::default()
    };
    let mut track = symphonia::core::formats::Track::new(1);
    track.with_codec_params(CodecParameters::Audio(params));
    let info = FormatInfo {
        format: FORMAT_ID_ISOMP4,
        short_name: "isomp4",
        long_name: "MP4",
    };
    let codec = Codec::new(&Mp4(info, MediaInfo::default(), vec![track])).expect("an Opus codec");
    let Decoder::Opus(_, gain) = codec.decoder else {
        panic!("an Opus decoder")
    };
    let want = 10f32.powf(-384.0 / 5120.0);
    assert!(
        codec.delay == 312 && (gain - want).abs() < 1e-6,
        "{} {gain}",
        codec.delay
    );
}

#[test]
fn an_ogg_file_with_a_bad_last_granule_has_no_length() {
    let page = |flags: u8, granule: i64, sequence: u32, body: &[u8]| {
        let mut page = b"OggS\0".to_vec();
        page.push(flags);
        page.extend(granule.to_le_bytes());
        page.extend(1u32.to_le_bytes());
        page.extend(sequence.to_le_bytes());
        page.extend([0, 0, 0, 0, 1, body.len() as u8]);
        page.extend(body);
        let mut crc = symphonia::core::checksum::Crc32::new(0);
        crc.process_buf_bytes(&page);
        page[22..26].copy_from_slice(&crc.crc().to_le_bytes());
        page
    };
    let head = b"OpusHead\x01\x02\0\0\x80\xbb\0\0\0\0\0";
    let pages = [
        page(2, 0, 0, head),
        page(0, 0, 1, b"OpusTags\0\0\0\0\0\0\0\0"),
        page(0, 1920, 2, &[8, 0]),
        page(4, i64::MIN, 3, &[8, 0]),
    ];
    let source = Box::new(std::io::Cursor::new(pages.concat()));
    let ogg = Ogg::new(MediaSourceStream::new(source, Default::default())).expect("an Ogg file");
    assert_eq!(ogg.tracks()[0].num_frames, None);
}

#[test]
fn a_wide_flac_frame_with_samples_out_of_range_is_damaged() {
    let (high, weight) = (i32::MAX, i16::MAX);
    let lpc = format!("01000000{high:032b}111100000{weight:016b}000000111100000");
    let bits = format!("{lpc}00000000{:032b}", 0);
    let bytes = bits.as_bytes().chunks(8).map(|byte| {
        let byte = std::str::from_utf8(byte).expect("binary digits");
        u8::from_str_radix(byte, 2).expect("a byte")
    });
    let packet: Vec<u8> = [0xff, 0xf8, 0x10, 0x10, 0, 0]
        .into_iter()
        .chain(bytes)
        .collect();
    assert_eq!(decode_wide(&packet), None);
}

fn flat_wav(frames: u32, level: i16) -> Vec<u8> {
    let mut wav = [&b"RIFF"[..], &(36 + frames * 4).to_le_bytes(), b"WAVEfmt "].concat();
    wav.extend(
        [16, 0x0002_0001, 48_000, 192_000, 0x0010_0004]
            .map(u32::to_le_bytes)
            .concat(),
    );
    wav.extend([&b"data"[..], &(frames * 4).to_le_bytes()].concat());
    wav.extend(level.to_le_bytes().repeat(frames as usize * 2));
    wav
}

fn largest_step(pcm: &[f32]) -> f32 {
    let steps = pcm.as_chunks::<2>().0.windows(2);
    steps.map(|w| (w[1][0] - w[0][0]).abs()).fold(0.0, f32::max)
}

#[test]
fn a_gain_change_does_not_make_a_step_in_the_sound() {
    let wav = flat_wav(48_000, 0x4000);
    let url = common::proxy(move |req| common::part(&wav, req));
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _runtime = rt.enter();
    let io = (rt.handle().clone(), common::client());
    let track = Track {
        url,
        gain: 1.0,
        ..Default::default()
    };
    let mut source = Source::open(track, &io, 0.0, Net::new(AHEAD)).expect("open");
    let mut pcm = vec![0.0; CHUNK * 8];
    source.fill(&mut pcm[..CHUNK * 2], 48_000).expect("fill");
    source.track.gain = 0.5;
    source.fill(&mut pcm[CHUNK * 2..], 48_000).expect("fill");
    assert!(largest_step(&pcm) < 0.01, "step {}", largest_step(&pcm));
    assert!((pcm[pcm.len() - 1] - 0.25).abs() < 1e-3);
}

#[test]
fn a_late_crossfade_ends_with_the_old_song() {
    let songs = [0x4000, 0x2000].map(|level| flat_wav(48_000, level));
    let url =
        common::proxy(move |req| common::part(&songs[usize::from(req.contains("/new"))], req));
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let tracks = ["old", "new"].map(|name| Track {
        url: format!("{url}{name}"),
        gain: 1.0,
        duration: 1.0,
        ..Default::default()
    });
    let io = (rt.handle().clone(), common::client());
    let pcm = render(io, tracks.into(), 48_000, 0.98, 1.0).expect("render");
    assert!(largest_step(&pcm) < 0.01, "step {}", largest_step(&pcm));
}

#[test]
fn a_broken_transcoded_stream_opens_again_during_a_crossfade() {
    let (old, mut first) = (flat_wav(96_000, 0x2000), true);
    let url = common::proxy(move |req| {
        if req.contains("/old") {
            return common::part(&old, req);
        }
        let at = req.split("timeOffset=").nth(1);
        let at = at.map_or(0.0, |at| {
            at.split([' ', '&'])
                .next()
                .expect("an offset")
                .parse()
                .expect("a time")
        });
        let mut new = sine_wav(at);
        let head = format!(
            "200 OK\r\nConnection: close\r\nContent-Length: {}",
            new.len()
        );
        if std::mem::take(&mut first) {
            new.truncate(96_044);
        }
        (head, new)
    });
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let tracks =
        [("old", 2.0, false), ("new", 6.0, true)].map(|(name, duration, transcoded)| Track {
            url: format!("{url}{name}"),
            gain: 1.0,
            duration,
            transcoded,
            ..Default::default()
        });
    let io = (rt.handle().clone(), common::client());
    let pcm = render(io, tracks.into(), 48_000, 0.0, 1.0).expect("the new song opens again");
    let secs = pcm.len() as f32 / 2.0 / 48_000.0;
    assert!((secs - 7.0).abs() < 0.05, "{secs} s");
}

#[test]
fn a_transcoded_song_that_opens_past_its_end_ends() {
    let url = common::proxy(move |req| {
        let at = req.split("timeOffset=").nth(1);
        let at = at.map_or(0.0, |at| {
            let at = at.split([' ', '&']).next().expect("an offset");
            at.parse().expect("a time")
        });
        let song = if at < 6.0 { sine_wav(at) } else { Vec::new() };
        let head = format!(
            "200 OK\r\nConnection: close\r\nContent-Length: {}",
            song.len()
        );
        (head, song)
    });
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let track = Track {
        url: format!("{url}?a=1"),
        gain: 1.0,
        duration: 6.0,
        transcoded: true,
        ..Default::default()
    };
    let io = (rt.handle().clone(), common::client());
    let pcm = render(io, vec![track], 48_000, 6.5, 0.0).expect("an end and no error");
    assert!(pcm.is_empty());
}

#[test]
fn a_next_song_that_cannot_open_fails_with_its_id() {
    let old = flat_wav(4_800, 0x1000);
    let url = common::proxy(move |req| match req.contains("/bad") {
        true => common::part(&[b'x'; 9000], req),
        false => common::part(&old, req),
    });
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _runtime = rt.enter();
    let io = (rt.handle().clone(), common::client());
    let track = |id: &str| Track {
        id: id.into(),
        url: format!("{url}{id}"),
        gain: 1.0,
        duration: 1.0,
        ..Default::default()
    };
    for crossfade in [0.0, 1.0] {
        let old = Source::open(track("old"), &io, 0.0, Net::new(AHEAD)).expect("open");
        let mut mixer = Mixer::default();
        (mixer.rate, mixer.current) = (48_000, Some(old));
        mixer.next = Some(Preload::new(track("bad"), 0.0));
        let mut chunk = [0.0; CHUNK * 2];
        let event = loop {
            while mixer
                .next
                .as_ref()
                .is_some_and(|n| n.opening.is_some() && !n.is_open())
            {
                thread::sleep(Duration::from_millis(1));
            }
            if let (_, Some(event)) = mixer.step(&io, &mut chunk, crossfade).expect("a step") {
                break event;
            }
        };
        let error = "Navify cannot play this audio format.".into();
        assert_eq!(
            event,
            Event::Failed("bad".into(), error),
            "crossfade {crossfade}"
        );
    }
}

#[test]
fn a_next_song_that_breaks_at_its_first_read_fails_after_the_old_song() {
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _runtime = rt.enter();
    let io = (rt.handle().clone(), common::client());
    for crossfade in [0.0, 1.0] {
        let (song, mut sent) = (flat_wav(4_800, 0x1000), 0);
        let url = common::proxy(move |req| {
            let (head, body) = common::part(&song, req);
            if !req.contains("/bad") {
                return (head, body);
            }
            let end = 100usize.saturating_sub(sent).min(body.len());
            sent += end;
            (head, body[..end].to_vec())
        });
        let track = |id: &str| Track {
            id: id.into(),
            url: format!("{url}{id}"),
            gain: 1.0,
            ..Default::default()
        };
        let old = Source::open(track("old"), &io, 0.0, Net::new(AHEAD)).expect("open");
        let mut mixer = Mixer::default();
        (mixer.rate, mixer.current) = (48_000, Some(old));
        mixer.next = Some(Preload::new(track("bad"), 0.0));
        let (mut chunk, mut frames) = ([0.0; CHUNK * 2], 0);
        let event = loop {
            while mixer
                .next
                .as_ref()
                .is_some_and(|n| n.opening.is_some() && !n.is_open())
            {
                thread::sleep(Duration::from_millis(1));
            }
            let step = mixer.step(&io, &mut chunk, crossfade);
            let step = step.unwrap_or_else(|e| panic!("crossfade {crossfade}: {e}"));
            frames += step.0;
            if let Some(event) = step.1 {
                break event;
            }
        };
        let error = "The request failed. end of file before message length reached.".into();
        assert_eq!(
            event,
            Event::Failed("bad".into(), error),
            "crossfade {crossfade}"
        );
        assert_eq!(frames, 4_800, "crossfade {crossfade}");
    }
}

#[test]
fn a_seek_before_the_failed_next_song_keeps_the_old_song() {
    let wav = flat_wav(48_000, 0x1000);
    let url = common::proxy(move |req| common::part(&wav, req));
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _runtime = rt.enter();
    let io = (rt.handle().clone(), common::client());
    let (commands, receiver) = std::sync::mpsc::channel();
    let (events, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (_turns, turn_receiver) = watch::channel(Turn::default());
    let shared = Arc::new(Shared::default());
    let mut engine =
        engine::Engine::new(receiver, events, shared.clone(), io.clone(), turn_receiver);
    let track = Track {
        url,
        ..Default::default()
    };
    let source = Source::open(track, &io, 0.0, Net::new(AHEAD)).expect("open");
    (engine.mixer.previous, engine.mixer.rate) = (Some(source), 48_000);
    engine.marks.push_back(engine::Mark {
        at: 120_000,
        pos: None,
        event: Some(Event::Failed("bad".into(), "down".into())),
    });
    shared.rate.store(48_000, Relaxed);
    let seek = engine::Command::Seek(0.5, Turn { play: 0, seek: 1 });
    commands.send(seek).expect("send");
    engine.read_commands().expect("commands");
    assert_eq!(sent.try_recv().ok(), None);
    assert!(engine.mixer.current.is_some(), "The old song stays.");
}

#[test]
fn a_seek_at_the_start_of_a_crossfade_keeps_the_event_of_the_new_song() {
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _runtime = rt.enter();
    let io = (rt.handle().clone(), common::client());
    for stalled in ["old", "new"] {
        let serve = |id: &'static str| {
            let song = flat_wav(48_000, 0x1000);
            common::proxy(move |req| {
                let first = req.contains("bytes=0-");
                match (id == stalled, id) {
                    (true, "new") if first => {
                        let head = "206 Partial Content\r\nConnection: close\r\n\
                                    Content-Length: 1024\r\nContent-Range: bytes 0-1023/192044";
                        return (head.into(), song[..1024].to_vec());
                    }
                    (true, "new") => thread::sleep(Duration::from_secs(10)),
                    (true, _) if req.contains("bytes=98000-") => {
                        thread::sleep(Duration::from_secs(10));
                    }
                    _ => {}
                }
                common::part(&song, req)
            })
        };
        let track = |id: &'static str| Track {
            id: id.into(),
            url: format!("{}{id}", serve(id)),
            gain: 1.0,
            duration: 1.0,
            ..Default::default()
        };
        let ahead = if stalled == "old" { 98_000 } else { AHEAD };
        let old = Source::open(track("old"), &io, 0.0, Net::new(ahead)).expect("open");
        let mut mixer = Mixer::default();
        (mixer.rate, mixer.current) = (48_000, Some(old));
        mixer.next = Some(Preload::new(track("new"), 0.0));
        let mut chunk = [0.0; CHUNK * 2];
        while mixer.current.as_ref().expect("the old song").pos() < 0.5 {
            let (_, event) = mixer.step(&io, &mut chunk, 1.0).expect("a step");
            assert_eq!(event, None);
        }
        while mixer.next.as_ref().is_some_and(|n| !n.is_open()) {
            thread::sleep(Duration::from_millis(1));
        }
        let (stop, turns) = watch::channel(Turn::default());
        INTERRUPT.set(Some((turns, Turn::default())));
        let seek = thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            stop.send_replace(Turn { play: 0, seek: 1 });
            stop
        });
        let step = mixer.step(&io, &mut chunk, 1.0);
        INTERRUPT.set(None);
        drop(seek.join());
        let event = step.map_err(|e| e.to_string()).map(|(_, event)| event);
        let started = Ok(Some(Event::Started("new".into())));
        assert_eq!(event, started, "The {stalled} song stalls.");
    }
}

fn opus_with_large_tags() -> (Vec<u8>, usize) {
    let (mut file, mut sequence) = (Vec::new(), 0u32);
    let mut page = |flags: u8, granule: i64, body: &[u8], ends: bool| {
        let laces = body.len() / 255 + usize::from(ends);
        let mut page = b"OggS\0".to_vec();
        page.push(flags);
        page.extend(granule.to_le_bytes());
        page.extend(1u32.to_le_bytes());
        page.extend(sequence.to_le_bytes());
        page.extend([0, 0, 0, 0, laces as u8]);
        page.extend((0..laces).map(|i| (body.len() - i * 255).min(255) as u8));
        page.extend(body);
        let mut crc = symphonia::core::checksum::Crc32::new(0);
        crc.process_buf_bytes(&page);
        page[22..26].copy_from_slice(&crc.crc().to_le_bytes());
        file.extend(page);
        sequence += 1;
        file.len()
    };
    page(2, 0, b"OpusHead\x01\x02\x38\x01\x80\xbb\0\0\0\0\0", true);
    let mut tags = b"OpusTags\0\0\0\0\x01\0\0\0".to_vec();
    tags.extend(600_000u32.to_le_bytes());
    tags.resize(600_020, 0);
    let pages = tags.chunks(8160).enumerate();
    let audio = pages.fold(0, |_, (i, body)| {
        page(u8::from(i > 0), -1, body, body.len() < 8160)
    });
    for n in 1..=30 {
        let packet = [&[0xfc][..], &[0; 399]].concat();
        let body = packet.repeat(20);
        page(if n == 30 { 4 } else { 0 }, 312 + n * 20 * 960, &body, true);
    }
    (file, audio)
}

fn range_log(file: Vec<u8>) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
    let ranges = Arc::new(std::sync::Mutex::new(Vec::new()));
    let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}/", l.local_addr().expect("address"));
    let log = ranges.clone();
    thread::spawn(move || {
        for c in l.incoming().map(|c| c.expect("accept")) {
            let (file, log) = (file.clone(), log.clone());
            thread::spawn(move || {
                use std::io::{BufRead, Write};
                let mut reader = std::io::BufReader::new(&c);
                loop {
                    let mut req = String::new();
                    while reader.read_line(&mut req).is_ok_and(|n| n > 0)
                        && !req.ends_with("\r\n\r\n")
                    {}
                    if !req.ends_with("\r\n\r\n") {
                        return;
                    }
                    let (head, body) = common::part(&file, &req);
                    let req = req.to_ascii_lowercase();
                    let range = req.lines().find_map(|l| l.strip_prefix("range: bytes="));
                    log.lock()
                        .expect("log")
                        .push(range.expect("a range").to_string());
                    let head = head.replace("Connection: close\r\n", "");
                    let mut write = write!(&c, "HTTP/1.1 {head}\r\n\r\n");
                    for (i, part) in body.chunks(16 << 10).enumerate() {
                        thread::sleep(Duration::from_millis(if i > 0 { 50 } else { 0 }));
                        write = write.and_then(|()| (&c).write_all(part));
                    }
                    if write.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (url, ranges)
}

#[test]
fn a_warm_open_of_a_song_with_large_tags_sends_three_requests() {
    let (file, audio) = opus_with_large_tags();
    let len = file.len();
    let (url, ranges) = range_log(file);
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _runtime = rt.enter();
    let io = (rt.handle().clone(), common::client());
    let track = Track {
        url,
        kbps: 128,
        ..Default::default()
    };
    let mut warm = Preload::new(track, 0.0);
    warm.start(&io, Duration::ZERO);
    while !warm.is_open() {
        thread::sleep(Duration::from_millis(5));
    }
    thread::sleep(Duration::from_millis(300));
    let ranges = ranges.lock().expect("log").clone();
    let mut sorted = ranges.clone();
    sorted.sort();
    let [tail, head, jump] = sorted.try_into().expect("three requests");
    assert_eq!([&*head, &*tail], ["0-65535", "-65536"], "{ranges:?}");
    let (from, to) = jump.split_once('-').expect("a range");
    let [from, to] = [from, to].map(|n| n.parse::<usize>().expect("a number"));
    assert!(
        from <= audio && to - from + 1 == 64 << 10 && to + 1 < len,
        "{ranges:?}"
    );
}

#[test]
fn a_play_of_a_short_song_with_large_tags_loads_the_end_at_the_same_time() {
    let (file, audio) = opus_with_large_tags();
    let (url, ranges) = range_log(file);
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _runtime = rt.enter();
    let io = (rt.handle().clone(), common::client());
    let track = Track {
        url,
        ..Default::default()
    };
    Source::open(track, &io, 0.0, Net::new(AHEAD)).expect("an open");
    let mut ranges = ranges.lock().expect("log").clone();
    ranges.sort();
    let [tail, head, jump] = ranges.clone().try_into().expect("three requests");
    assert_eq!([&*head, &*tail], ["0-4194303", "-65536"], "{ranges:?}");
    let from = jump
        .split_once('-')
        .and_then(|(from, _)| from.parse::<usize>().ok());
    assert!(from.is_some_and(|from| from <= audio), "{ranges:?}");
}

#[test]
fn a_warm_open_of_an_mp3_song_loads_no_end_of_the_file() {
    let frame = [&[0xff, 0xfb, 0x90, 0x00][..], &[0; 413]].concat();
    let (url, ranges) = range_log(frame.repeat(400));
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _runtime = rt.enter();
    let io = (rt.handle().clone(), common::client());
    let track = Track {
        url,
        kbps: 128,
        ..Default::default()
    };
    let mut warm = Preload::new(track, 0.0);
    warm.start(&io, Duration::ZERO);
    while !warm.is_open() {
        thread::sleep(Duration::from_millis(5));
    }
    thread::sleep(Duration::from_millis(300));
    assert_eq!(*ranges.lock().expect("log"), ["0-65535"]);
}
