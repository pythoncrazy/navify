#[path = "../tests/common/mod.rs"]
mod common;

use super::*;
use std::io::Read;
use symphonia::core::io::{MediaSource, MediaSourceStream, Monitor, ReadBytes};

fn network() -> (tokio::runtime::Runtime, Io) {
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let io = (rt.handle().clone(), common::client());
    (rt, io)
}

fn song(url: String) -> Track {
    Track {
        url,
        gain: 1.0,
        ..Default::default()
    }
}

fn play_error(url: String) -> String {
    let (_rt, io) = network();
    let played = render(io, vec![song(url)], 48_000, 0.0, 0.0);
    played.expect_err("no audio").to_string()
}

fn wav(samples: &[u8]) -> Vec<u8> {
    let len = samples.len() as u32;
    let format = [16, 0x0002_0001, 48_000, 192_000, 0x0010_0004].map(u32::to_le_bytes);
    let head = [&b"RIFF"[..], &(36 + len).to_le_bytes(), b"WAVEfmt "].concat();
    [
        &*head,
        &format.concat(),
        b"data",
        &len.to_le_bytes(),
        samples,
    ]
    .concat()
}

fn warm_open(track: Track, io: &Io) -> Preload {
    let mut warm = Preload::new(track, 0.0);
    warm.start(io, Duration::ZERO);
    while !warm.is_open() {
        thread::sleep(Duration::from_millis(5));
    }
    warm
}

fn first_event([old, next]: [Track; 2], io: &Io, crossfade: f32) -> (Event, usize) {
    let old = Source::open(old, io, 0.0, Net::new(AHEAD)).expect("open");
    let mut mixer = Mixer::default();
    (mixer.rate, mixer.current) = (48_000, Some(old));
    mixer.next = Some(Preload::new(next, 0.0));
    let (mut chunk, mut frames) = ([0.0; CHUNK * 2], 0);
    loop {
        let opens = |n: &Preload| n.opening.is_some() && !n.is_open();
        while mixer.next.as_ref().is_some_and(opens) {
            thread::sleep(Duration::from_millis(1));
        }
        let step = mixer.step(io, &mut chunk, crossfade);
        let (played, event) = step.unwrap_or_else(|e| panic!("crossfade {crossfade}: {e}"));
        frames += played;
        if let Some(event) = event {
            return (event, frames);
        }
    }
}

fn reader(net: Arc<Net>, pos: u64) -> Http {
    Http {
        net,
        pos,
        _tasks: Default::default(),
    }
}

fn assert_passes_through(data: &[u8]) {
    let net = Net::new(AHEAD);
    let mut buffer = net.buffer();
    buffer.len = Some(data.len() as u64);
    (buffer.data, buffer.eof) = (data.to_vec(), true);
    drop(buffer);
    let mut http = reader(net, 0);
    assert_eq!(http.byte_len(), Some(data.len() as u64));
    let mut got = Vec::new();
    http.read_to_end(&mut got).expect("read");
    assert_eq!(got, data);
}

#[test]
fn mp4_edit_scans_buffer_data_and_tail() {
    let mut elst = b"\0\0\0\x1celst\0\0\0\0\0\0\0\x01".to_vec();
    elst.extend(2000u32.to_be_bytes());
    elst.extend(1024u32.to_be_bytes());
    elst.extend([0; 4]);
    let mut mvhd = b"\0\0\0\x6cmvhd\0\0\0\0\0\0\0\0\0\0\0\0".to_vec();
    mvhd.extend(1000u32.to_be_bytes());
    let mut buffer = Buffer::default();
    (buffer.data, buffer.tail) = (mvhd, Some(elst));
    assert_eq!(mp4_edit(&buffer, 48_000.0, 120_000), Some((1024, 97_024)));
    let mut itunes = b"iTunSMPB\0\0\0\x58data\0\0\0\x01\0\0\0\0".to_vec();
    itunes.extend(b" 00000000 00000400 00000340 000000000001D4C0 00000000 00000000");
    buffer.tail = Some(itunes);
    assert_eq!(mp4_edit(&buffer, 48_000.0, 122_000), Some((1024, 121_024)));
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
        let mut page = |flags, body: &[u8], last| {
            bytes.extend(ogg_page(flags, 0, number, body, last));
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
    assert_eq!(play_error(url), "Navify cannot play this audio format.");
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
    assert_eq!(play_error(url), body);
}

#[test]
fn a_server_that_is_away_gives_a_clear_error() {
    let gone = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}/", gone.local_addr().expect("address"));
    drop(gone);
    let error = play_error(url);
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
    let error = play_error(url);
    let text = "The request failed. end of file before message length reached.";
    assert_eq!(error, text);
}

#[test]
fn a_download_that_breaks_early_starts_again() {
    let samples: Vec<u8> = (0..576_000u32).map(|i| (i % 251) as u8).collect();
    let wav = wav(&samples);
    let mut first = true;
    let url = common::proxy(move |req| {
        let (head, mut body) = common::part(&wav, req);
        if std::mem::take(&mut first) {
            body.truncate(40_000);
        }
        (head, body)
    });
    let track = song(url);
    let (_rt, io) = network();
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
    let (rt, io) = network();
    let _runtime = rt.enter();
    let t = song(url);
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
    let (rt, io) = network();
    let _runtime = rt.enter();
    let t = song(url);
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

type EngineRig = (
    Sender<engine::Command>,
    UnboundedReceiver<(u64, Event)>,
    watch::Sender<Turn>,
    Arc<Shared>,
    engine::Engine,
);

fn make_engine(io: Io) -> EngineRig {
    let ((commands, rx), (events, event_rx)) = (channel(), unbounded_channel());
    let (turns, turn_rx) = watch::channel(Turn::default());
    let (started, _) = watch::channel((0, false));
    let shared = Arc::new(Shared::default());
    let (turn, device, mixer, paused, marks) = Default::default();
    let (s, e) = (
        shared.clone(),
        engine::Engine {
            commands: rx,
            events,
            shared,
            io,
            turns: turn_rx,
            started,
            turn,
            device,
            mixer,
            paused,
            marks,
        },
    );
    (commands, event_rx, turns, s, e)
}

#[tokio::test]
async fn old_audio_does_not_undo_a_new_seek() {
    let (_commands, _events, turns, shared, mut engine) =
        make_engine((Handle::current(), common::client()));
    engine.marks.push_back(engine::Mark {
        at: 4_000,
        pos: Some(2.997),
        event: None,
    });
    shared.rate.store(48_000, Relaxed);
    shared.heard.store(4_000, Relaxed);
    shared.hold_pos(7.997);
    turns.send_modify(|turn| turn.seek += 1);
    engine.report();
    assert_eq!(shared.now(), 7.997);
}

#[test]
fn a_new_next_song_keeps_the_audio_that_the_device_did_not_read() {
    let wav = wav(&[0; 19_200]);
    let url = common::proxy(move |req| common::part(&wav, req));
    let (rt, io) = network();
    let _runtime = rt.enter();
    let (commands, _events, _turns, shared, mut engine) = make_engine(io.clone());
    let track = song(url);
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
    assert_eq!(shared.pos(), 59.4 + 0.05);
}

#[test]
fn an_interrupted_open_keeps_the_next_track() {
    let (rt, io) = network();
    let _runtime = rt.enter();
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
    let wav = wav(&[0; 192_000]);
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = hits.clone();
    let url = common::proxy(move |req| {
        if count.fetch_add(1, Relaxed) == 0 {
            (
                "503 Service Unavailable\r\nConnection: close".into(),
                Vec::new(),
            )
        } else {
            common::part(&wav, req)
        }
    });
    let (rt, io) = network();
    let _runtime = rt.enter();
    let track = song(url.clone());
    let fresh = warm_open(track.clone(), &io);
    let err = Preload::take(&mut Some(fresh), &io).expect("a preload");
    assert!(err.is_err(), "a fresh failure does not open twice");
    assert_eq!(hits.load(Relaxed), 1);

    hits.store(0, Relaxed);
    let stale = warm_open(track, &io);
    thread::sleep(STALE_ERROR + Duration::from_millis(50));
    let source = Preload::take(&mut Some(stale), &io).expect("a preload");
    assert!(source.is_ok(), "{:?}", source.err());
    assert_eq!(hits.load(Relaxed), 2);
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
        let mut reader = reader(net.clone(), 150_000);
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
    let frames = 0..((6.0 - from) * 48_000.0) as u32;
    let samples = frames.flat_map(|n| {
        let t = from + f64::from(n) / 48_000.0;
        let v = ((t * 440.0 * std::f64::consts::TAU).sin() * 8000.0) as i16;
        [v, v].map(i16::to_le_bytes).concat()
    });
    wav(&samples.collect::<Vec<_>>())
}

fn time_offset(request: &str) -> Option<f64> {
    let (_, at) = request.split_once("timeOffset=")?;
    let at = at.split([' ', '&']).next().expect("an offset");
    Some(at.parse().expect("a time"))
}

fn whole(length: usize) -> String {
    format!("200 OK\r\nConnection: close\r\nContent-Length: {length}")
}

#[test]
fn a_broken_transcoded_stream_opens_again_at_the_position() {
    let url = common::proxy(move |req| {
        let mut song = sine_wav(time_offset(req).unwrap_or(0.0));
        let head = whole(song.len());
        if time_offset(req).is_none() {
            song.truncate(song.len() / 2);
        }
        (head, song)
    });
    let track = Track {
        url: format!("{url}?a=1"),
        gain: 1.0,
        duration: 6.0,
        transcoded: true,
        ..Default::default()
    };
    let (_rt, io) = network();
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

fn ogg_page(flags: u8, granule: i64, sequence: u32, body: &[u8], ends: bool) -> Vec<u8> {
    let laces = body.len() / 255 + usize::from(ends);
    let mut page = b"OggS\0".to_vec();
    page.push(flags);
    page.extend(granule.to_le_bytes());
    page.extend(0u32.to_le_bytes());
    page.extend(sequence.to_le_bytes());
    page.extend([0, 0, 0, 0, laces as u8]);
    page.extend((0..laces).map(|i| (body.len() - i * 255).min(255) as u8));
    page.extend(body);
    let mut crc = symphonia::core::checksum::Crc32::new(0);
    crc.process_buf_bytes(&page);
    page[22..26].copy_from_slice(&crc.crc().to_le_bytes());
    page
}

#[test]
fn an_ogg_file_with_a_bad_last_granule_has_no_length() {
    let page =
        |flags, granule, sequence, body: &[u8]| ogg_page(flags, granule, sequence, body, true);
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

fn flac_packet(head: &[u8], bits: &str) -> Vec<u8> {
    let padded = format!("{bits}{}", "0".repeat((8 - bits.len() % 8) % 8));
    let bytes = padded.as_bytes().chunks(8).map(|byte| {
        let byte = std::str::from_utf8(byte).expect("binary digits");
        u8::from_str_radix(byte, 2).expect("a byte")
    });
    head.iter().copied().chain(bytes).collect()
}

#[test]
fn a_wide_flac_frame_with_samples_out_of_range_is_damaged() {
    let (high, weight) = (i32::MAX, i16::MAX);
    let lpc = format!("01000000{high:032b}111100000{weight:016b}000000111100000");
    let bits = format!("{lpc}00000000{:032b}", 0);
    assert_eq!(
        decode_wide(&flac_packet(&[0xff, 0xf8, 0x10, 0x10, 0, 0], &bits)),
        None
    );
}

#[test]
fn invalid_wide_flac_subframes_return_none_without_panicking() {
    let base = [0xff, 0xf8, 0x10, 0x10, 0, 0];
    let reserved_method = format!("00010010{:032b}110000100000001{:064b}", 0, 0);
    assert_eq!(decode_wide(&flac_packet(&base, &reserved_method)), None);

    let negative_shift = format!("01000000{:032b}111011111{:015b}000000111100000", 0, 1);
    assert_eq!(decode_wide(&flac_packet(&base, &negative_shift)), None);

    let high = i32::MAX;
    let overflow = format!(
        "01000000{high:032b}111000000{:015b}000000111100000",
        (1u16 << 14) - 1
    );
    assert_eq!(decode_wide(&flac_packet(&base, &overflow)), None);

    let one_frame = [0xff, 0xf8, 0x60, 0x10, 0, 0, 0];
    let order_too_large = format!("00010100{:064b}", 0);
    assert_eq!(
        decode_wide(&flac_packet(&one_frame, &order_too_large)),
        None
    );

    let three_frames = [0xff, 0xf8, 0x60, 0x10, 0, 2, 0];
    let bad_parts = format!("00010010{:032b}0000010000000000", 0);
    assert_eq!(decode_wide(&flac_packet(&three_frames, &bad_parts)), None);
}

fn flat_wav(frames: usize, level: i16) -> Vec<u8> {
    wav(&level.to_le_bytes().repeat(frames * 2))
}

fn largest_step(pcm: &[f32]) -> f32 {
    let steps = pcm.as_chunks::<2>().0.windows(2);
    steps.map(|w| (w[1][0] - w[0][0]).abs()).fold(0.0, f32::max)
}

#[test]
fn a_gain_change_does_not_make_a_step_in_the_sound() {
    let wav = flat_wav(48_000, 0x4000);
    let url = common::proxy(move |req| common::part(&wav, req));
    let (rt, io) = network();
    let _runtime = rt.enter();
    let track = song(url);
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
    let tracks = ["old", "new"].map(|name| Track {
        url: format!("{url}{name}"),
        gain: 1.0,
        duration: 1.0,
        ..Default::default()
    });
    let (_rt, io) = network();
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
        let at = time_offset(req).unwrap_or(0.0);
        let mut new = sine_wav(at);
        let head = whole(new.len());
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
        let at = time_offset(req).unwrap_or(0.0);
        let song = if at < 6.0 { sine_wav(at) } else { Vec::new() };
        let head = whole(song.len());
        (head, song)
    });
    let track = Track {
        url: format!("{url}?a=1"),
        gain: 1.0,
        duration: 6.0,
        transcoded: true,
        ..Default::default()
    };
    let (_rt, io) = network();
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
    let (rt, io) = network();
    let _runtime = rt.enter();
    let track = |id: &str| Track {
        id: id.into(),
        url: format!("{url}{id}"),
        gain: 1.0,
        duration: 1.0,
        ..Default::default()
    };
    for crossfade in [0.0, 1.0] {
        let (event, _) = first_event([track("old"), track("bad")], &io, crossfade);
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
    let (rt, io) = network();
    let _runtime = rt.enter();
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
        let (event, frames) = first_event([track("old"), track("bad")], &io, crossfade);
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
    let (rt, io) = network();
    let _runtime = rt.enter();
    let (commands, mut sent, _turns, shared, mut engine) = make_engine(io.clone());
    let track = song(url);
    let source = Source::open(track, &io, 0.0, Net::new(AHEAD)).expect("open");
    (engine.mixer.previous, engine.mixer.rate) = (Some(source), 48_000);
    let fail = Event::Failed("bad".into(), "down".into());
    engine.marks.push_back(engine::Mark {
        at: 120_000,
        pos: None,
        event: Some(fail),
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
    let (rt, io) = network();
    let _runtime = rt.enter();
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
        file.extend(ogg_page(flags, granule, sequence, body, ends));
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
    let (rt, io) = network();
    let _runtime = rt.enter();
    let track = Track {
        kbps: 128,
        ..song(url)
    };
    let _warm = warm_open(track, &io);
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
    let (rt, io) = network();
    let _runtime = rt.enter();
    let track = song(url);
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
    let (rt, io) = network();
    let _runtime = rt.enter();
    let track = Track {
        kbps: 128,
        ..song(url)
    };
    let _warm = warm_open(track, &io);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(*ranges.lock().expect("log"), ["0-65535"]);
}

#[test]
fn a_cancelled_preload_during_delay_sends_no_request() {
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = hits.clone();
    let url = common::proxy(move |req| {
        count.fetch_add(1, Relaxed);
        common::part(&flat_wav(480, 0x1000), req)
    });
    let (rt, io) = network();
    let _runtime = rt.enter();
    let mut warm = Preload::new(song(url), 0.0);
    warm.start(&io, Duration::from_secs(5));
    let started = Instant::now();
    drop(warm);
    assert!(started.elapsed() < Duration::from_millis(500));
    thread::sleep(Duration::from_millis(50));
    assert_eq!(hits.load(Relaxed), 0);
}

#[test]
fn a_short_incoming_song_finishes_a_crossfade() {
    let old = flat_wav(48_000, 0x2000);
    let new = flat_wav(400, 0x1000);
    let url = common::proxy(move |req| match req.contains("/new") {
        true => common::part(&new, req),
        false => common::part(&old, req),
    });
    let tracks = ["old", "new"].map(|name| Track {
        id: name.into(),
        url: format!("{url}{name}"),
        gain: 1.0,
        duration: 1.0,
        ..Default::default()
    });
    let (_rt, io) = network();
    let pcm = render(io, tracks.into(), 48_000, 1.0, 1.0).expect("render");
    assert_eq!(pcm.len(), 400 * 2);
}

#[test]
fn a_repeatedly_dropping_download_stops_with_an_error() {
    let data = [b'x'; 20_000];
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = hits.clone();
    let url = common::proxy(move |req| {
        count.fetch_add(1, Relaxed);
        let (head, mut body) = common::part(&data, req);
        body.truncate(4);
        (head, body)
    });
    let error = play_error(url);
    assert_eq!(
        error,
        "The request failed. end of file before message length reached."
    );
    assert_eq!(hits.load(Relaxed), 9);
}

#[test]
fn report_drops_previous_after_the_transition_mark() {
    let wav = flat_wav(4_800, 0x1000);
    let url = common::proxy(move |req| common::part(&wav, req));
    let (rt, io) = network();
    let _runtime = rt.enter();
    let (_commands, _events, _turns, shared, mut engine) = make_engine(io.clone());
    let source = Source::open(song(url), &io, 0.0, Net::new(AHEAD)).expect("open");
    engine.mixer.previous = Some(source);
    let next = Event::Started("next".into());
    engine.marks.push_back(engine::Mark {
        at: 10_000,
        pos: None,
        event: Some(next),
    });
    shared.heard.store(5_000, Relaxed);
    engine.report();
    assert!(engine.mixer.previous.is_some());
    shared.heard.store(10_000, Relaxed);
    engine.report();
    assert!(engine.mixer.previous.is_none());
}

#[test]
fn a_flac_seektable_ignores_placeholder_points() {
    let mut file = b"fLaC\0\0\0\x22".to_vec();
    let mut info = [0u8; 34];
    info[..4].copy_from_slice(&[0x10, 0, 0x10, 0]);
    info[10..18]
        .copy_from_slice(&((48_000u64 << 44) | (1 << 41) | (15 << 36) | 384_000).to_be_bytes());
    file.extend(info);
    file.extend([0x83, 0, 0, 36]);
    file.extend(u64::MAX.to_be_bytes());
    file.extend(1_000u64.to_be_bytes());
    file.extend(0u16.to_be_bytes());
    file.extend(192_000u64.to_be_bytes());
    file.extend(50_000u64.to_be_bytes());
    file.extend(4_096u16.to_be_bytes());
    let start = file.len() as u64;
    let total = start + 100_000;
    file.extend([255, 248, 26, 24, 0, 80, 0, 0, 0, 0, 0, 0, 141, 86]);
    file.resize(total as usize, 0);
    let net = Net::new(AHEAD);
    let mut buffer = net.buffer();
    (buffer.data, buffer.len, buffer.eof) = (file, Some(total), true);
    drop(buffer);
    let http = reader(net, 0);
    let stream = MediaSourceStream::new(Box::new(http.clone()), Default::default());
    let demux = Box::new(
        symphonia::default::formats::FlacReader::try_new(stream, Default::default())
            .expect("a FLAC reader"),
    );
    let flac = Flac::new(http, demux).expect("a FLAC seeker");
    assert_eq!(
        flac.2,
        vec![
            (start, 0.0),
            (start + 50_000, 192_000.0),
            (total, 384_000.0)
        ]
    );
}

#[test]
fn a_buffered_ogg_stream_skips_the_tail_request() {
    let (file, _) = opus_with_large_tags();
    let len = file.len() as u64;
    let (url, ranges) = range_log(file.clone());
    let (rt, io) = network();
    let _runtime = rt.enter();
    let net = Net::new(AHEAD);
    let mut buffer = net.buffer();
    (buffer.data, buffer.len) = (file, Some(len));
    drop(buffer);
    let remote = Remote {
        net,
        http: io.1,
        url: url.parse().expect("url"),
    };
    let mut tasks = JoinSet::new();
    remote.fetch_tail(b"OggS", &mut tasks);
    rt.block_on(async { while tasks.join_next().await.is_some() {} });
    assert!(ranges.lock().expect("log").is_empty());
}

#[tokio::test]
async fn a_failed_or_replaced_play_does_not_report_started() {
    let url = common::proxy(|_| {
        thread::sleep(Duration::from_millis(50));
        (
            "500 Internal Server Error\r\nConnection: close".into(),
            Vec::new(),
        )
    });
    let (player, mut events) = Player::new(Handle::current(), common::client());
    player.play(song(url.clone()), 0.0);
    let replaced = player.wait_started();
    player.play(song(url), 0.0);
    let failed = player.wait_started();
    assert!(!replaced.await);
    assert!(!failed.await);
    assert!(!player.started());
    let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
        .await
        .expect("an error event");
    assert!(matches!(event, Some((_, Event::Error(_)))));
    player.shutdown().await;
}

#[test]
fn crossfade_phasor_matches_exact_trig_over_long_fade() {
    let old = flat_wav(48_000 * 10, 0x4000);
    let new = flat_wav(48_000 * 10, 0x2000);
    let url = common::proxy(move |req| {
        if req.contains("/new") {
            common::part(&new, req)
        } else {
            common::part(&old, req)
        }
    });
    let tracks = ["old", "new"].map(|name| Track {
        url: format!("{url}{name}"),
        gain: 1.0,
        duration: 10.0,
        ..Default::default()
    });
    let (_rt, io) = network();
    let pcm = render(io, tracks.into(), 48_000, 0.0, 4.0).expect("render");
    let fade_start = (6 * 48_000usize).next_multiple_of(CHUNK);
    let fade_len = 10 * 48_000 - fade_start;
    let (a, b) = (0x4000 as f32 / 32768.0, 0x2000 as f32 / 32768.0);
    let mut max_err = 0.0f32;
    for i in 0..fade_len {
        let part = (i as f32 / fade_len as f32).min(1.0);
        let (rise, fall) = (part * std::f32::consts::FRAC_PI_2).sin_cos();
        let want = a * fall + b * rise;
        let got = pcm[(fade_start + i) * 2];
        max_err = max_err.max((got - want).abs());
    }
    assert!(max_err < 1e-5, "max crossfade error {max_err}");
}

#[test]
fn non_finite_gain_volume_and_positions_stay_safe() {
    let wav = flat_wav(4_096, 0x4000);
    let url = common::proxy(move |req| common::part(&wav, req));
    let (rt, io) = network();
    let _runtime = rt.enter();
    for (bad_gain, expected) in [
        (f32::NAN, 0.5),
        (f32::INFINITY, 0.5),
        (f32::NEG_INFINITY, 0.5),
        (-3.0, 0.0),
        (0.0, 0.0),
        (0.5, 0.25),
        (1.0, 0.5),
    ] {
        let mut track = song(url.clone());
        track.gain = bad_gain;
        let mut source = Source::open(track, &io, f32::NAN, Net::new(AHEAD)).expect("open");
        let mut out = vec![0.0; CHUNK * 2];
        assert!(source.fill(&mut out, 48_000).expect("fill") > 0);
        assert!(out.iter().all(|s| s.is_finite()), "gain {bad_gain}");
        assert!(
            (out[0] - expected).abs() < 1e-4,
            "gain {bad_gain}: {}",
            out[0]
        );
        source.track.gain = f32::NAN;
        assert!(source.fill(&mut out, 48_000).expect("fill") > 0);
        assert!(out.iter().all(|s| s.is_finite()));
    }
    let (player, _events) = Player::new(rt.handle().clone(), common::client());
    player.set_volume(f32::NAN);
    assert_eq!(player.shared.volume.get(), 0.0);
    player.set_volume(f32::INFINITY);
    assert_eq!(player.shared.volume.get(), 0.0);
    player.set_volume(0.5);
    assert_eq!(player.shared.volume.get(), 0.5);
    player.set_crossfade(f32::INFINITY);
    assert_eq!(player.shared.crossfade.get(), 0.0);
    player.play(song(url), f32::INFINITY);
    assert_eq!(player.position(), 0.0);
    player.seek(f32::INFINITY);
    assert_eq!(player.position(), 0.0);
    player.seek(f32::NAN);
    assert_eq!(player.position(), 0.0);
    player.set_gain(f32::NAN);
    drop(_runtime);
    rt.block_on(player.shutdown());
}

#[test]
fn wide_flac_reuses_scratch_buffers_without_allocating() {
    let (a, b) = (0x2000_0000i32, 0x1000_0000i32);
    let bits = format!("00000000{a:032b}00000000{b:032b}");
    let packet = flac_packet(&[0xff, 0xf8, 0x10, 0x10, 0, 0], &bits);
    let mut scratch = WideScratch::default();
    let mut pcm = Vec::with_capacity(512);
    scratch.decode_into(&packet, &mut pcm).expect("decode 1");
    assert_eq!(pcm.len(), 192 * 2);
    assert!((pcm[0] - 0.25).abs() < 1e-6 && (pcm[1] - 0.125).abs() < 1e-6);
    let snap = (
        scratch.first.as_ptr(),
        scratch.first.capacity(),
        scratch.second.as_ptr(),
        scratch.second.capacity(),
        pcm.as_ptr(),
        pcm.capacity(),
    );
    pcm.clear();
    scratch.decode_into(&packet, &mut pcm).expect("decode 2");
    assert_eq!(pcm.len(), 192 * 2);
    assert_eq!(
        (
            scratch.first.as_ptr(),
            scratch.first.capacity(),
            scratch.second.as_ptr(),
            scratch.second.capacity(),
            pcm.as_ptr(),
            pcm.capacity(),
        ),
        snap
    );
}

#[test]
fn ranged_stream_retries_after_stale_error_with_empty_buffer() {
    let wav = flat_wav(48_000 * 2, 0x2000);
    let len = wav.len();
    let fails = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = fails.clone();
    let url = common::proxy(move |req| {
        if !req.contains("bytes=0-") && count.fetch_add(1, Relaxed) < 2 {
            return ("502 Bad Gateway\r\nConnection: close".into(), Vec::new());
        }
        common::part(&wav, req)
    });
    let (rt, io) = network();
    let _runtime = rt.enter();
    let mut source = Source::open(song(url), &io, 0.0, Net::new(64 << 10)).expect("open");
    assert!(len > (128 << 10));
    source
        .seek(1.5)
        .expect("seek recovers after transient errors");
    let mut out = vec![0.0; CHUNK * 2];
    assert_eq!(source.fill(&mut out, 48_000).expect("fill"), CHUNK);
    assert_eq!(fails.load(Relaxed), 3);
}

#[test]
fn transcoded_stream_limits_read_ahead() {
    let total = (LIVE_AHEAD as usize) * 3;
    let body = vec![0x55u8; total];
    let url = common::proxy(move |_| (whole(body.len()), body.clone()));
    let (rt, io) = network();
    let _runtime = rt.enter();
    let net = Net::new(AHEAD);
    let remote = Remote {
        net: net.clone(),
        http: io.1,
        url: url.parse().expect("url"),
    };
    let first = rt.block_on(remote.connect(false)).expect("connect");
    let task = rt.spawn(remote.fetch(first));
    thread::sleep(Duration::from_millis(100));
    let buffered = net.buffer().end();
    assert!(
        (LIVE_AHEAD..AHEAD).contains(&buffered),
        "buffered {buffered} bytes"
    );
    let mut http = reader(net.clone(), 0);
    let mut got = vec![0u8; total];
    http.read_exact(&mut got).expect("read full live stream");
    task.abort();
}

#[test]
fn output_clamp_and_zero_rate_and_overflow_tail_stay_safe() {
    assert_eq!(clamp_range(48_000, 44_100, 96_000), 48_000);
    assert_eq!(clamp_range(48_000, 96_000, 44_100), 96_000);

    use symphonia::core::codecs::{CodecParameters, audio::AudioCodecParameters};
    use symphonia::core::formats::*;
    use symphonia::core::{meta::Metadata, packet::Packet};
    struct Dummy(FormatInfo, MediaInfo, Vec<symphonia::core::formats::Track>);
    impl FormatReader for Dummy {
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
        sample_rate: Some(0),
        ..Default::default()
    };
    let mut track = symphonia::core::formats::Track::new(1);
    track.with_codec_params(CodecParameters::Audio(params));
    let info = FormatInfo {
        format: symphonia::core::formats::well_known::FORMAT_ID_WAVE,
        short_name: "wav",
        long_name: "WAV",
    };
    assert!(Codec::new(&Dummy(info, MediaInfo::default(), vec![track])).is_err());

    let (rt, io) = network();
    let _runtime = rt.enter();
    let net = Net::new(AHEAD);
    net.buffer().len = Some(1 << 20);
    let remote = Remote {
        net,
        http: io.1,
        url: "http://127.0.0.1:1/".parse().expect("url"),
    };
    let mut tasks = JoinSet::new();
    let mut ftyp = u32::MAX.to_be_bytes().to_vec();
    ftyp.extend_from_slice(b"ftypisom");
    remote.fetch_tail(&ftyp, &mut tasks);
    tasks.abort_all();
}

#[test]
fn shared_now_never_tears_position_and_base() {
    let shared = Arc::new(Shared::default());
    shared.rate.store(48_000, Relaxed);
    shared.heard.store(9_600_000, Relaxed);
    shared.set_pos(0.0, 0);
    let done = Arc::new(AtomicBool::new(false));
    let (s, d) = (shared.clone(), done.clone());
    let writer = thread::spawn(move || {
        for i in 0..50_000u32 {
            match i % 3 {
                0 => s.set_pos(0.0, 0),
                1 => s.set_pos(100.0, 9_600_000),
                _ => s.hold_pos(100.0),
            }
        }
        d.store(true, Release);
    });
    while !done.load(Acquire) {
        let now = shared.now();
        assert!((now - 100.0).abs() < 1e-4, "torn position {now}");
    }
    writer.join().expect("writer");
}

#[test]
fn write_frames_fans_out_stereo_and_converts_sample_formats() {
    let stereo = [-1.0f32, -0.5, 0.0, 0.5, 1.0, 1.5, -1.5, 0.25];

    let mut f32_6 = vec![99.0f32; 4 * 6];
    write_frames(&stereo, &mut f32_6, 6);
    let want_f32 = [[-1.0, -0.5], [0.0, 0.5], [1.0, 1.5], [-1.5, 0.25]];
    for (frame, [l, r]) in f32_6.as_chunks::<6>().0.iter().zip(want_f32) {
        assert_eq!(*frame, [l, r, 0.0, 0.0, 0.0, 0.0]);
    }

    let mut i16_4 = vec![123i16; 4 * 4];
    write_frames(&stereo, &mut i16_4, 4);
    let want_i16 = [
        [i16::MIN, -16_384],
        [0, 16_384],
        [i16::MAX, i16::MAX],
        [i16::MIN, 8_192],
    ];
    for (frame, [l, r]) in i16_4.as_chunks::<4>().0.iter().zip(want_i16) {
        assert_eq!(*frame, [l, r, 0, 0]);
    }

    let mut i32_6 = vec![7i32; 4 * 6];
    write_frames(&stereo, &mut i32_6, 6);
    let want_i32 = [
        [i32::MIN, -1_073_741_824],
        [0, 1_073_741_824],
        [i32::MAX, i32::MAX],
        [i32::MIN, 536_870_912],
    ];
    for (frame, [l, r]) in i32_6.as_chunks::<6>().0.iter().zip(want_i32) {
        assert_eq!(*frame, [l, r, 0, 0, 0, 0]);
    }

    let mut u16_8 = vec![0u16; 4 * 8];
    write_frames(&stereo, &mut u16_8, 8);
    let eq = 32_768u16;
    let want_u16 = [[0, 16_384], [eq, 49_152], [u16::MAX, u16::MAX], [0, 40_960]];
    for (frame, [l, r]) in u16_8.as_chunks::<8>().0.iter().zip(want_u16) {
        assert_eq!(*frame, [l, r, eq, eq, eq, eq, eq, eq]);
    }
}

#[test]
fn select_config_prefers_stereo_f32_and_falls_back_cleanly() {
    use cpal::{SampleFormat, SupportedBufferSize, SupportedStreamConfigRange};
    let cfg = |ch, min, max, fmt| {
        SupportedStreamConfigRange::new(ch, min, max, SupportedBufferSize::Unknown, fmt)
    };
    let pick = |list: &[SupportedStreamConfigRange]| {
        let (best, rates) = select_config(list.iter().copied(), 48_000).expect("config");
        (
            best.channels(),
            best.sample_format(),
            best.min_sample_rate(),
            rates,
        )
    };

    let mixed = [
        cfg(1, 48_000, 48_000, SampleFormat::F32),
        cfg(4, 48_000, 48_000, SampleFormat::F32),
        cfg(2, 48_000, 48_000, SampleFormat::I16),
        cfg(2, 44_100, 44_100, SampleFormat::F32),
        cfg(2, 96_000, 96_000, SampleFormat::F32),
    ];
    assert_eq!(
        pick(&mixed),
        (
            2,
            SampleFormat::F32,
            44_100,
            vec![(44_100, 44_100), (96_000, 96_000)]
        )
    );

    let int_only = [
        cfg(2, 44_100, 48_000, SampleFormat::U16),
        cfg(2, 44_100, 48_000, SampleFormat::I16),
        cfg(2, 44_100, 48_000, SampleFormat::I32),
        cfg(4, 44_100, 48_000, SampleFormat::F32),
    ];
    assert_eq!(
        pick(&int_only),
        (2, SampleFormat::I32, 44_100, vec![(44_100, 48_000)])
    );

    let multi = [
        cfg(8, 48_000, 48_000, SampleFormat::F32),
        cfg(6, 44_100, 48_000, SampleFormat::I16),
        cfg(1, 48_000, 48_000, SampleFormat::F32),
    ];
    assert_eq!(
        pick(&multi),
        (6, SampleFormat::I16, 44_100, vec![(44_100, 48_000)])
    );

    let unsupported = [
        cfg(1, 48_000, 48_000, SampleFormat::F32),
        cfg(2, 48_000, 48_000, SampleFormat::F64),
    ];
    assert!(select_config(unsupported, 48_000).is_none());
}

#[test]
fn net_head_offset_compacts_during_long_reads_and_seeks() {
    let total = 10usize << 20;
    let body: Vec<u8> = (0..total)
        .map(|i| ((i.wrapping_mul(31)) ^ (i >> 8)) as u8)
        .collect();
    let served = body.clone();
    let url = common::proxy(move |req| common::part(&served, req));
    let (rt, io) = network();
    let _runtime = rt.enter();
    let net = Net::new(AHEAD);
    let remote = Remote {
        net: net.clone(),
        http: io.1,
        url: url.parse().expect("url"),
    };
    let first = rt.block_on(remote.connect(true)).expect("connect");
    let task = rt.spawn(remote.fetch(first));
    let mut http = reader(net.clone(), 0);
    let mut chunk = vec![0u8; 64 << 10];
    let (mut pos, mut saw_head, mut max_cap) = (0usize, false, 0usize);
    while pos < (9 << 20) {
        let n = http.read(&mut chunk).expect("sequential read");
        assert!(n > 0);
        assert_eq!(&chunk[..n], &body[pos..pos + n], "mismatch at {pos}");
        pos += n;
        let b = net.buffer();
        saw_head |= b.head > 0;
        max_cap = max_cap.max(b.data.capacity());
    }
    let (start, end) = {
        let b = net.buffer();
        (b.start, b.end())
    };
    assert!(start > AHEAD, "start did not advance: {start}");
    assert!(saw_head, "head offset never advanced");
    assert!(max_cap <= (12 << 20), "buffer capacity grew to {max_cap}");

    let in_window = start as usize + 4096;
    assert!(in_window + chunk.len() <= end as usize);
    http.seek(SeekFrom::Start(in_window as u64))
        .expect("seek in window");
    http.read_exact(&mut chunk).expect("read in window");
    assert_eq!(&chunk[..], &body[in_window..in_window + chunk.len()]);

    let early = 12_345usize;
    assert!((early as u64) < start);
    http.seek(SeekFrom::Start(early as u64))
        .expect("seek before start");
    http.read_exact(&mut chunk).expect("read after jump");
    assert_eq!(&chunk[..], &body[early..early + chunk.len()]);
    assert_eq!(net.buffer().head, 0);

    let tail = total - 1024;
    http.seek(SeekFrom::Start(tail as u64)).expect("seek tail");
    let mut rest = Vec::new();
    http.read_to_end(&mut rest).expect("read tail");
    assert_eq!(&rest[..], &body[tail..]);
    task.abort();
}
