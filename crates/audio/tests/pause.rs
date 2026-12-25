#![cfg(target_os = "linux")]

#[expect(dead_code, reason = "This test does not encode audio.")]
mod common;

use navify_audio::{Player, Track};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[test]
fn pausing_while_opening_a_track_does_not_report_started_or_play_audio() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    let dir = dir.join(format!("pause-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("test folder");
    let (conf, out) = (dir.join("alsa.conf"), dir.join("out.raw"));
    let file = format!(
        "type file slave.pcm \"null\" file \"{}\" format \"raw\"",
        out.display()
    );
    let pcm = format!("pcm.null {{ type null }}\npcm.!default {{ {file} }}");
    std::fs::write(&conf, pcm).expect("ALSA configuration");
    unsafe {
        std::env::set_var("ALSA_CONFIG_PATH", &conf);
        std::env::set_var("PULSE_SERVER", "unix:/nonexistent");
    }
    let mut wav =
        b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0\x80\xbb\0\0\0\xee\x02\0\x04\0\x10\0data"
            .to_vec();
    let samples = [0, 0x20].repeat(2 * 48_000);
    wav.extend((samples.len() as u32).to_le_bytes());
    wav.extend(samples);
    let riff = (wav.len() as u32 - 8).to_le_bytes();
    wav[4..8].copy_from_slice(&riff);
    let opened = Arc::new(AtomicBool::new(false));
    let opened_srv = opened.clone();
    let url = common::proxy(move |req| {
        std::thread::sleep(Duration::from_millis(120));
        opened_srv.store(true, Ordering::Release);
        common::part(&wav, req)
    });
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let (player, _events) = Player::new(rt.handle().clone(), common::client());
    let track = Track {
        url,
        gain: 1.0,
        duration: 1.0,
        rate: 48_000,
        ..Default::default()
    };
    player.play(track, 0.0);
    std::thread::sleep(Duration::from_millis(30));
    player.set_paused(true);
    let waited = Instant::now();
    while !opened.load(Ordering::Acquire) && waited.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(120));
    assert!(
        !player.started(),
        "paused track reported started after opening"
    );
    let started = player.wait_started();
    player.set_paused(false);
    let ok = rt.block_on(async { tokio::time::timeout(Duration::from_secs(5), started).await });
    assert!(ok.expect("starts after unpause"));
    drop(player);
    let _ = std::fs::remove_dir_all(&dir);
}
