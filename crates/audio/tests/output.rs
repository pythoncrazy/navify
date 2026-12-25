#![cfg(target_os = "linux")]

#[expect(dead_code, reason = "This test does not encode audio.")]
mod common;

use navify_audio::{Event, Player, Track};
use std::time::Duration;

#[test]
fn the_sound_has_no_gap_after_the_output_opens_again() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    let dir = dir.join(format!("output-{}", std::process::id()));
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
    let samples = [0, 0x20].repeat(2 * 48_000 * 3);
    wav.extend((samples.len() as u32).to_le_bytes());
    wav.extend(samples);
    let riff = (wav.len() as u32 - 8).to_le_bytes();
    wav[4..8].copy_from_slice(&riff);
    let url = common::proxy(move |req| common::part(&wav, req));
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let (player, mut events) = Player::new(rt.handle().clone(), common::client());
    let track = Track {
        url,
        gain: 1.0,
        duration: 3.0,
        rate: 44_100,
        ..Default::default()
    };
    player.play(track, 0.0);
    let started = player.wait_started();
    assert!(rt.block_on(started) && player.started());
    let end = async {
        loop {
            match events.recv().await {
                Some((_, Event::Started(_))) => {}
                end => return end.map(|(_, event)| event),
            }
        }
    };
    let end = rt.block_on(async { tokio::time::timeout(Duration::from_secs(20), end).await });
    assert_eq!(end.expect("the song ends in time"), Some(Event::Ended));
    drop(player);
    let body = std::fs::read(&out).expect("output");
    std::fs::remove_dir_all(&dir).expect("remove test folder");
    let frames = body.as_chunks::<8>().0.iter().map(|f| f != &[0; 8]);
    let sound = frames.skip_while(|s| !s).take_while(|s| *s).count();
    assert!(sound >= 12_000, "The sound stops after {sound} frames.");
}
