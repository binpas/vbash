// SPDX-License-Identifier: GPL-3.0-only

//! Listens to the system output on this machine, or to `VBASH_AUDIO_DEVICE`. Play something first.

use std::time::Duration;

use vbash_engine::natives::audio::{list_audio_inputs, AudioSource, OutputSound, SYSTEM_OUTPUT};

#[test]
#[ignore = "needs a PulseAudio or PipeWire session with audio playing"]
fn system_output_hears_playback() {
    println!("devices: {:?}", list_audio_inputs());
    let device = std::env::var("VBASH_AUDIO_DEVICE").unwrap_or_else(|_| SYSTEM_OUTPUT.to_owned());
    let mut input = AudioSource::open(&device, &OutputSound::default()).wait().unwrap_or_else(|e| panic!("{device}: {e}"));
    std::thread::sleep(Duration::from_millis(500));
    let levels = input.analyze(None);
    println!("{levels:?}");
    assert!(levels.level > 0.001, "silent: {levels:?}");
}
