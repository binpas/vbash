// SPDX-License-Identifier: GPL-3.0-only

//! Media playback and recording with generated audio/video fixtures (`make test-media`).

use std::{path::PathBuf, process::Command, sync::Arc, time::{Duration, Instant}};

use vbash_core::patch::{Edit, Patch};
use vbash_core::timeline::{Clip, Lane, Timeline, TIMELINE_KEY};
use vbash_engine::{natives::audio::OUTPUT, registry::Registry, Engine, EngineEvent, EngineMsg, Format, FrameBundle, MediaAction, OscMessage};

fn build_dir() -> PathBuf {
    std::env::var_os("VBASH_MEDIA_TEST_DIR").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../build"), PathBuf::from,
    )
}

fn still(name: &str, color: [u8; 4]) -> String {
    let path = build_dir().join(name);
    image::RgbaImage::from_pixel(4, 4, image::Rgba(color)).save(&path).unwrap();
    path.to_str().unwrap().to_owned()
}

/// One Timeline clip playing `path` into the Output, picture and sound.
fn media_patch(path: &str) -> Patch {
    let registry = Registry::builtins();
    let mut patch = Patch::default();
    patch.apply(Edit::Add { kind: registry.get("timeline").unwrap(), position: None }).unwrap();
    patch.apply(Edit::Add { kind: registry.get("output").unwrap(), position: None }).unwrap();
    let (media, output) = (patch.modules[0].id, patch.modules[1].id);
    patch.apply(Edit::SetSetting { module: media, key: TIMELINE_KEY.into(), value: Timeline::single(path).to_setting() }).unwrap();
    patch.apply(Edit::Connect { from: (media, 0), to: (output, 0) }).unwrap();
    patch.apply(Edit::Connect { from: (media, 1), to: (output, 1) }).unwrap();
    patch
}

/// Waits up to 3 s for the control output `key` to pass `threshold`.
fn wait_for_control(engine: &Engine, key: (vbash_core::patch::ModuleId, u8), threshold: f32, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        assert!(Instant::now() < deadline, "{what} within 3 s");
        let bundle = engine.frames().recv_blocking().unwrap();
        if bundle.controls.iter().any(|(k, v)| *k == key && *v > threshold) { break; }
    }
}

#[test]
#[ignore = "needs build/test.mp4 and GStreamer plugins"]
fn media_plays() {
    let fixture = build_dir().join("test.mp4");
    assert!(fixture.exists(), "missing {}", fixture.display());
    let engine = Engine::spawn(Format { width: 64, height: 36, fps: 30 }).unwrap();
    engine.send(EngineMsg::FullReadback(true));
    engine.send(EngineMsg::Load(Arc::new(media_patch(fixture.to_str().unwrap()))));
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        assert!(Instant::now() < deadline, "no media frame within 2 s");
        let bundle = engine.frames().recv_blocking().unwrap();
        for event in &bundle.events {
            if let EngineEvent::ModuleError { message, .. } = event { panic!("{message}"); }
        }
        if bundle.outputs.first().is_some_and(|(_, main)| main.pixels().any(|p| p.0[..3] != [0, 0, 0])) { break; }
    }
}

#[test]
#[ignore = "needs build/test.mp4 with sound, GStreamer plugins, and PULSE_SINK on a null sink"]
fn media_sound_through_a_mixer_plays_through_the_output_audio_input() {
    let fixture = build_dir().join("test.mp4");
    assert!(fixture.exists(), "missing {}", fixture.display());
    let engine = Engine::spawn(Format { width: 64, height: 36, fps: 30 }).unwrap();
    engine.send(EngineMsg::SetAudioDevice(OUTPUT.into()));
    let registry = Registry::builtins();
    let mut patch = media_patch(fixture.to_str().unwrap());
    let (media, output) = (patch.modules[0].id, patch.modules[1].id);
    patch.apply(Edit::Add { kind: registry.get("audio_mixer").unwrap(), position: None }).unwrap();
    let mixer = patch.modules.last().unwrap().id;
    patch.apply(Edit::Connect { from: (media, 1), to: (mixer, 0) }).unwrap();
    patch.apply(Edit::Connect { from: (mixer, 0), to: (output, 1) }).unwrap();
    patch.apply(Edit::Add { kind: registry.get("audio").unwrap(), position: None }).unwrap();
    let audio = patch.modules.last().unwrap().id;
    engine.send(EngineMsg::Load(Arc::new(patch)));
    wait_for_control(&engine, (audio, 0), 0.2, "the Audio module heard nothing from the Output");
}

#[test]
#[ignore = "needs build/test.mp4 with sound and GStreamer plugins"]
fn an_audio_modules_jack_hears_media_sound_without_any_input() {
    let fixture = build_dir().join("test.mp4");
    assert!(fixture.exists(), "missing {}", fixture.display());
    let engine = Engine::spawn(Format { width: 64, height: 36, fps: 30 }).unwrap();
    engine.send(EngineMsg::SetAudioDevice("no such device".into()));
    let mut patch = media_patch(fixture.to_str().unwrap());
    patch.apply(Edit::Add { kind: Registry::builtins().get("audio").unwrap(), position: None }).unwrap();
    let (media, audio) = (patch.modules[0].id, patch.modules.last().unwrap().id);
    patch.apply(Edit::Connect { from: (media, 1), to: (audio, 0) }).unwrap();
    engine.send(EngineMsg::Load(Arc::new(patch)));
    wait_for_control(&engine, (audio, 0), 0.2, "the Audio module heard nothing on its jack");
}

/// Records `patch` for 2 s from the audio input `device`, `settle` after loading it, and returns the Recording note
/// and gst-discoverer's report.
fn record(patch: Patch, device: Option<String>, settle: Duration, name: &str) -> (Option<String>, String) {
    let path = build_dir().join(name);
    let _ = std::fs::remove_file(&path);
    let engine = Engine::spawn(Format { width: 320, height: 180, fps: 30 }).unwrap();
    if let Some(device) = device { engine.send(EngineMsg::SetAudioDevice(device)); }
    engine.send(EngineMsg::Load(Arc::new(patch)));
    std::thread::sleep(settle);
    engine.send(EngineMsg::StartRecording(path.clone()));
    let deadline = Instant::now() + Duration::from_secs(10);
    let (mut started, mut note, mut result) = (None::<Instant>, None, None);
    while result.is_none() {
        assert!(Instant::now() < deadline, "the recording did not stop");
        if started.is_some_and(|t| t.elapsed() > Duration::from_secs(2)) {
            engine.send(EngineMsg::StopRecording);
            started = None;
        }
        for event in engine.frames().recv_blocking().unwrap().events {
            match event {
                EngineEvent::Recording { note: n, .. } => (note, started) = (n, Some(Instant::now())),
                EngineEvent::RecordingStopped { error, .. } => result = Some(error),
                _ => (),
            }
        }
    }
    assert_eq!(result, Some(None));
    let output = Command::new("gst-discoverer-1.0").arg(&path).output().expect("gst-discoverer-1.0");
    (note, String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The frame of `path` at `seconds`, as 64×36 greyscale bytes.
fn frame_at(path: &std::path::Path, seconds: f32) -> Vec<u8> {
    let output = Command::new("ffmpeg").args(["-v", "error", "-ss", &seconds.to_string(), "-i"]).arg(path)
        .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "gray", "-s", "64x36", "-"]).output().expect("ffmpeg");
    assert_eq!(output.stdout.len(), 64 * 36, "{}", String::from_utf8_lossy(&output.stderr));
    output.stdout
}

fn difference(a: &[u8], b: &[u8]) -> u32 { a.iter().zip(b).map(|(x, y)| u32::from(x.abs_diff(*y))).sum() }

/// An audio file has no picture: after Record from start it must play on all the same.
#[test]
#[ignore = "needs GStreamer with avenc_aac"]
fn an_audio_file_plays_on_after_record_from_start() {
    let tone = build_dir().join("test-tone.m4a");
    if !tone.exists() {
        let status = Command::new("gst-launch-1.0").args(["-q", "audiotestsrc", "num-buffers=400", "freq=100", "!",
            "audioconvert", "!", "avenc_aac", "!", "mp4mux", "!", "filesink"])
            .arg(format!("location={}", tone.display())).status().expect("gst-launch-1.0");
        assert!(status.success());
    }
    let engine = Engine::spawn(Format { width: 64, height: 36, fps: 30 }).unwrap();
    engine.send(EngineMsg::SetAudioDevice("no such device".into()));
    let mut patch = media_patch(tone.to_str().unwrap());
    patch.apply(Edit::Add { kind: Registry::builtins().get("audio").unwrap(), position: None }).unwrap();
    let (media, audio) = (patch.modules[0].id, patch.modules.last().unwrap().id);
    patch.apply(Edit::Connect { from: (media, 1), to: (audio, 0) }).unwrap();
    engine.send(EngineMsg::Load(Arc::new(patch)));
    wait_for_control(&engine, (audio, 0), 0.2, "the Audio module heard nothing from the file");
    let path = std::env::temp_dir().join(format!("vbash-audio-restart-{}.mp4", std::process::id()));
    engine.send(EngineMsg::StartRecordingFromStart(path.clone()));
    // Past the level's release, so only sound after the rewind counts.
    let settle = Instant::now() + Duration::from_secs(2);
    while Instant::now() < settle { engine.frames().recv_blocking().unwrap(); }
    wait_for_control(&engine, (audio, 0), 0.2, "the file stayed silent after Record from start");
    engine.send(EngineMsg::StopRecording);
    let _ = std::fs::remove_file(path);
}

#[test]
#[ignore = "needs GStreamer with x264enc, and ffmpeg"]
fn recording_from_start_begins_on_the_medias_first_frame() {
    // A ball that moves every frame, so frames from different times differ.
    let clip = build_dir().join("test-ball.mp4");
    if !clip.exists() {
        let status = Command::new("gst-launch-1.0").args(["-q", "videotestsrc", "pattern=ball", "num-buffers=150", "!",
            "video/x-raw,width=320,height=180,framerate=30/1", "!", "x264enc", "!", "mp4mux", "!", "filesink"])
            .arg(format!("location={}", clip.display())).status().expect("gst-launch-1.0");
        assert!(status.success());
    }
    let path = build_dir().join("test-from-start.mp4");
    let _ = std::fs::remove_file(&path);
    let engine = Engine::spawn(Format { width: 320, height: 180, fps: 30 }).unwrap();
    let patch = media_patch(clip.to_str().unwrap());
    let module = patch.modules[0].id;
    engine.send(EngineMsg::Load(Arc::new(patch)));
    // Let the movie play on and pause somewhere other than the beginning.
    std::thread::sleep(Duration::from_millis(1500));
    engine.send(EngineMsg::Media { module, action: MediaAction::SetPlaying(false) });
    engine.send(EngineMsg::StartRecordingFromStart(path.clone()));
    let deadline = Instant::now() + Duration::from_secs(10);
    let (mut started, mut result) = (None::<Instant>, None);
    while result.is_none() {
        assert!(Instant::now() < deadline, "the recording did not stop");
        if started.is_some_and(|t| t.elapsed() > Duration::from_secs(1)) {
            engine.send(EngineMsg::StopRecording);
            started = None;
        }
        for event in engine.frames().recv_blocking().unwrap().events {
            match event {
                EngineEvent::Recording { .. } => started = Some(Instant::now()),
                EngineEvent::RecordingStopped { error, .. } => result = Some(error),
                _ => (),
            }
        }
    }
    assert_eq!(result, Some(None));
    // The recording opens on the movie's very first frame, not the one after it.
    let first = frame_at(&path, 0.0);
    let (start, next) = (difference(&first, &frame_at(&clip, 0.0)), difference(&first, &frame_at(&clip, 1.0 / 30.0)));
    assert!(start * 4 < next, "the recording opens {start} away from the movie's first frame and {next} from its second");
    assert!(difference(&first, &frame_at(&path, 0.4)) > next * 4, "the movie did not resume for recording");
}

/// Plays `clip` into the Output with the Output audio input, records it from its start for 5 s to `name` in
/// build/, and returns the recording's path.
fn record_from_start(clip: &std::path::Path, name: &str) -> PathBuf {
    let path = build_dir().join(name);
    let _ = std::fs::remove_file(&path);
    let engine = Engine::spawn(Format { width: 320, height: 180, fps: 30 }).unwrap();
    engine.send(EngineMsg::SetAudioDevice(OUTPUT.into()));
    engine.send(EngineMsg::Load(Arc::new(media_patch(clip.to_str().unwrap()))));
    std::thread::sleep(Duration::from_millis(2500));
    engine.send(EngineMsg::StartRecordingFromStart(path.clone()));
    let deadline = Instant::now() + Duration::from_secs(15);
    let (mut started, mut result) = (None::<Instant>, None);
    while result.is_none() {
        assert!(Instant::now() < deadline, "the recording did not stop");
        if started.is_some_and(|t| t.elapsed() > Duration::from_secs(5)) {
            engine.send(EngineMsg::StopRecording);
            started = None;
        }
        for event in engine.frames().recv_blocking().unwrap().events {
            match event {
                EngineEvent::Recording { .. } => started = Some(Instant::now()),
                EngineEvent::RecordingStopped { error, .. } => result = Some(error),
                _ => (),
            }
        }
    }
    assert_eq!(result, Some(None));
    path
}

/// A steady 440 Hz tone keeps unbroken through playback and recording: no sample jumps (a click) between the
/// recording's first and last fifth of a second. Following the picture's position too closely once clicked on
/// every frame.
#[test]
#[ignore = "needs ffmpeg, GStreamer with x264enc and an AAC encoder, and PULSE_SINK on a null sink"]
fn recorded_sound_plays_on_without_clicks() {
    let clip = build_dir().join("test-tone.mp4");
    if !clip.exists() {
        let status = Command::new("ffmpeg").args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=30:d=20",
            "-f", "lavfi", "-i", "sine=f=440:sample_rate=48000:d=20", "-c:v", "libx264", "-pix_fmt", "yuv420p",
            "-c:a", "aac", "-b:a", "192k", "-shortest"]).arg(&clip).status().expect("ffmpeg");
        assert!(status.success());
    }
    let path = record_from_start(&clip, "test-tone-recording.mp4");
    let raw = Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(&path)
        .args(["-ac", "1", "-ar", "48000", "-f", "s16le", "-"]).output().expect("ffmpeg").stdout;
    let samples: Vec<i32> = raw.chunks_exact(2).map(|b| i32::from(i16::from_le_bytes([b[0], b[1]]))).collect();
    // A pure sine bends by under 20 between samples; a gap or skip jumps by hundreds.
    let edge = 48_000 / 5;
    let clicks: Vec<f64> = (edge.max(1)..samples.len().saturating_sub(edge))
        .filter(|&n| (samples[n + 1] - 2 * samples[n] + samples[n - 1]).abs() > 500).map(|n| n as f64 / 48_000.0).collect();
    assert!(samples.len() > 48_000 * 4, "the recording holds {} samples", samples.len());
    assert!(clicks.is_empty(), "clicks at {clicks:?} s");
}

/// When each flash and each beep starts in `path`, in seconds: frames whose mean brightness rises past mid-grey,
/// and where silence ends.
fn flashes_and_beeps(path: &std::path::Path) -> (Vec<f64>, Vec<f64>) {
    let output = Command::new("ffmpeg").arg("-i").arg(path)
        .args(["-vf", "showinfo", "-af", "silencedetect=noise=-30dB:d=0.05", "-f", "null", "-"]).output().expect("ffmpeg");
    let log = String::from_utf8_lossy(&output.stderr);
    let field = |line: &str, key: &str| line.split(key).nth(1)
        .and_then(|rest| rest.split(|c: char| !(c.is_ascii_digit() || c == '.')).next()).and_then(|v| v.parse::<f64>().ok());
    let (mut flashes, mut beeps, mut bright) = (Vec::new(), Vec::new(), false);
    for line in log.lines() {
        if let (Some(time), Some(luma)) = (field(line, "pts_time:"), field(line, "mean:[")) {
            if luma > 120.0 && !bright { flashes.push(time); }
            bright = luma > 120.0;
        }
        if let Some(time) = field(line, "silence_end: ") { beeps.push(time); }
    }
    (flashes, beeps)
}

/// Record from start keeps the sound with the picture: a clip that flashes white and beeps together once a second,
/// recorded through the Output audio input, beeps within 15 ms of each flash.
#[test]
#[ignore = "needs ffmpeg, GStreamer with x264enc and an AAC encoder, and PULSE_SINK on a null sink"]
fn recorded_sound_keeps_time_with_the_picture() {
    let clip = build_dir().join("test-sync.mp4");
    if !clip.exists() {
        let status = Command::new("ffmpeg").args(["-v", "error", "-y",
            "-f", "lavfi", "-i", "color=c=black:s=320x180:r=30:d=8,format=yuv420p,geq=lum='if(lt(mod(T,1),0.1),235,16)':cb=128:cr=128",
            "-f", "lavfi", "-i", "aevalsrc='if(lt(mod(t,1),0.1),sin(2*PI*1000*t),0)':s=48000:d=8",
            "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"]).arg(&clip).status().expect("ffmpeg");
        assert!(status.success());
    }
    let path = record_from_start(&clip, "test-sync-recording.mp4");
    let (flashes, beeps) = flashes_and_beeps(&path);
    // The recording opens on a flash and its beep, which has no silence before it: compare the later ones.
    let offsets: Vec<f64> = flashes.iter().skip(1)
        .filter_map(|flash| beeps.iter().map(|beep| beep - flash).min_by(|a, b| a.abs().total_cmp(&b.abs()))).collect();
    assert!(offsets.len() >= 3, "flashes {flashes:?}, beeps {beeps:?}");
    assert!(offsets.iter().all(|offset| offset.abs() < 0.015), "beep minus flash, in s: {offsets:?}");
}

/// Waits up to `seconds` for a bundle that `ready` accepts, and returns when it came.
fn wait_until(engine: &Engine, seconds: u64, what: &str, mut ready: impl FnMut(&vbash_engine::FrameBundle) -> bool) -> Instant {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    loop {
        assert!(Instant::now() < deadline, "{what} within {seconds} s");
        let bundle = engine.frames().recv_blocking().unwrap();
        if ready(&bundle) { return Instant::now(); }
    }
}

/// The value of the control output `key` in a bundle.
fn control(bundle: &vbash_engine::FrameBundle, key: (vbash_core::patch::ModuleId, u8)) -> f32 {
    bundle.controls.iter().find(|(k, _)| *k == key).map_or(0.0, |(_, v)| *v)
}

/// The main output's pixels, half a second apart.
fn two_pictures(engine: &Engine) -> (Vec<u8>, Vec<u8>) {
    let picture = || {
        let deadline = Instant::now() + Duration::from_millis(500);
        let mut last = Vec::new();
        while Instant::now() < deadline {
            if let Some((_, image)) = engine.frames().recv_blocking().unwrap().outputs.first() { last = image.as_raw().clone(); }
        }
        last
    };
    (picture(), picture())
}

#[test]
#[ignore = "needs wgpu and the media test scratch directory"]
fn timeline_composites_lanes_and_reports_zero_rate_in_a_gap() {
    let (red, blue) = (still("timeline-red.png", [255, 0, 0, 255]), still("timeline-blue.png", [0, 0, 255, 255]));
    let mut patch = media_patch(&red);
    let module = patch.modules[0].id;
    let clip = |path, start, length| Clip { start, length: Some(length), ..Clip::new(path) };
    let lanes = Timeline { lanes: vec![
        Lane { opacity: 0.5, clips: vec![clip(red.clone(), 0.0, 0.3), clip(red, 0.6, 1.0)] },
        Lane { clips: vec![clip(blue, 0.0, 2.0)], ..Lane::default() },
    ] };
    patch.apply(Edit::SetSetting { module, key: TIMELINE_KEY.into(), value: lanes.to_setting() }).unwrap();
    let output = |name| (module, patch.modules[0].def.output_index(name).unwrap() as u8);
    let (top, bottom) = (output("status_1"), output("status_2"));
    let engine = Engine::spawn(Format { width: 64, height: 36, fps: 60 }).unwrap();
    engine.send(EngineMsg::FullReadback(true));
    engine.send(EngineMsg::Load(Arc::new(patch)));
    let pixel = |bundle: &FrameBundle| bundle.outputs.first().map(|(_, image)| image.get_pixel(32, 18).0);
    wait_until(&engine, 2, "both lanes blend", |bundle| {
        control(bundle, top) == 0.5 && control(bundle, bottom) == 0.5
            && pixel(bundle).is_some_and(|[b, g, r, _]| b > 80 && g < 10 && r > 80)
    });
    wait_until(&engine, 2, "the gap reveals the lower lane", |bundle| {
        control(bundle, top) == 0.0 && control(bundle, bottom) == 0.5
            && pixel(bundle).is_some_and(|[b, g, r, _]| b > 240 && g < 10 && r < 10)
    });
    wait_until(&engine, 2, "the next clip restores Lane 1 Status", |bundle| {
        control(bundle, top) == 0.5 && pixel(bundle).is_some_and(|[b, g, r, _]| b > 80 && g < 10 && r > 80)
    });
}

#[test]
#[ignore = "needs wgpu, gop.mp4 and the media test scratch directory"]
fn timeline_lane_voltage_controls_independent_picture_sound_and_status() {
    let movie = build_dir().join("gop.mp4");
    let blue = still("timeline-cv-blue.png", [0, 0, 255, 255]);
    let mut patch = media_patch(movie.to_str().unwrap());
    let media = patch.modules[0].id;
    let lanes = Timeline { lanes: vec![
        Lane { clips: vec![Clip { length: Some(3.0), ..Clip::new(movie.to_str().unwrap().into()) }], ..Lane::default() },
        Lane { clips: vec![Clip { length: Some(4.0), ..Clip::new(blue) }], ..Lane::default() },
    ] };
    patch.apply(Edit::SetSetting { module: media, key: TIMELINE_KEY.into(), value: lanes.to_setting() }).unwrap();
    let def = &patch.modules[0].def;
    let input = def.input_jack_index("control_1").unwrap() as u8;
    let top = (media, def.output_index("status_1").unwrap() as u8);
    let bottom = (media, def.output_index("status_2").unwrap() as u8);
    let osc = Registry::builtins().get("osc").unwrap();
    let value = osc.output_index("value").unwrap() as u8;
    patch.apply(Edit::Add { kind: osc, position: None }).unwrap();
    patch.apply(Edit::Connect { from: (patch.modules[2].id, value), to: (media, input) }).unwrap();
    let engine = Engine::spawn(Format { width: 64, height: 36, fps: 60 }).unwrap();
    engine.send(EngineMsg::FullReadback(true));
    engine.send(EngineMsg::Load(Arc::new(patch.clone())));

    let state = |bundle: &FrameBundle| bundle.media.iter().find(|(id, _)| *id == media).map(|(_, state)| *state);
    let send_cv = |value| engine.send(EngineMsg::Osc(OscMessage { address: "/vbash/1".into(), value: Some(value) }));
    let audio = |bundle: &FrameBundle| control(bundle, (media, 1));
    let mut held_picture = None;
    wait_until(&engine, 2, "a patched zero holds Lane 1 while Lane 2 runs", |bundle| {
        if !state(bundle).is_some_and(|s| s.position > 0.2 && s.lane_positions[0] == Some(0.0))
            || control(bundle, top) != 0.0 || control(bundle, bottom) != 0.5 || audio(bundle) != 0.0 { return false; }
        let Some((_, image)) = bundle.outputs.first() else { return false };
        assert!(image.pixels().any(|p| p[0] < 240), "paused lane should still cover the blue lane");
        held_picture = Some(image.clone());
        true
    });
    let held_picture = held_picture.unwrap();
    for (voltage, rate) in [(0.25, 0.5), (0.5, 1.0), (1.0, 2.0)] {
        send_cv(voltage);
        let mut start = None;
        wait_until(&engine, 2, "Lane 1 changes picture and audio at the patched rate", |bundle| {
            let Some(s) = state(bundle) else { return false };
            let lane = s.lane_positions[0].unwrap();
            if control(bundle, top) != voltage { return false; }
            let (main_start, lane_start) = *start.get_or_insert((s.position, lane));
            let elapsed = s.position - main_start;
            elapsed >= 0.1 && (lane - lane_start - rate * elapsed).abs() < 1e-6
                && audio(bundle) > 0.02 && bundle.outputs.first().is_some_and(|(_, picture)| *picture != held_picture)
        });
    }
    send_cv(0.0);
    let mut stopped = None;
    wait_until(&engine, 2, "zero freezes the current position instead of rewinding it", |bundle| {
        let Some(s) = state(bundle) else { return false };
        if control(bundle, top) != 0.0 || audio(bundle) != 0.0 { return false; }
        let (at, lane) = *stopped.get_or_insert((s.position, s.lane_positions[0]));
        s.position - at > 0.1 && lane == s.lane_positions[0] && lane.is_some_and(|t| t > 0.3)
    });
    engine.send(EngineMsg::Media { module: media, action: MediaAction::Scrub(0.75) });
    wait_until(&engine, 2, "scrub aligns and pauses both lane playheads", |bundle| {
        state(bundle).is_some_and(|s| !s.playing && s.position == 0.75 && s.lane_positions[0] == Some(0.75))
            && control(bundle, top) == 0.0 && control(bundle, bottom) == 0.0 && audio(bundle) == 0.0
    });
    engine.send(EngineMsg::Media { module: media, action: MediaAction::Restart });
    wait_until(&engine, 2, "restart rewinds the patched lane without opening its zero-rate gate", |bundle| {
        state(bundle).is_some_and(|s| s.playing && s.position > 0.03 && s.lane_positions[0] == Some(0.0))
            && control(bundle, top) == 0.0 && control(bundle, bottom) == 0.5
    });
    patch.apply(Edit::Disconnect((media, input))).unwrap();
    engine.send(EngineMsg::Load(Arc::new(patch)));
    wait_until(&engine, 2, "unpatching brings Lane 1 back onto the main clock", |bundle| {
        state(bundle).is_some_and(|s| s.lane_positions[0].is_none()) && control(bundle, top) == 0.5
    });
}

#[test]
#[ignore = "needs wgpu and the media test scratch directory"]
fn clip_bank_switches_replaces_and_stops_pads() {
    let red = still("bank-red.png", [255, 0, 0, 255]);
    let green = still("bank-green.png", [0, 255, 0, 255]);
    let registry = Registry::builtins();
    let mut patch = Patch::default();
    for kind in ["clip_bank", "output"] {
        patch.apply(Edit::Add { kind: registry.get(kind).unwrap(), position: None }).unwrap();
    }
    let (bank, output) = (patch.modules[0].id, patch.modules[1].id);
    let set = |k, value| Edit::SetSetting { module: bank, key: vbash_core::def::clip_key(k), value };
    patch.apply(set(0, red.clone())).unwrap();
    patch.apply(set(1, green)).unwrap();
    patch.apply(Edit::Connect { from: (bank, 0), to: (output, 0) }).unwrap();
    let clip = patch.modules[0].def.params.iter().position(|p| p.name == "clip").unwrap() as u16;
    let select = |value| Edit::SetParam { module: bank, slot: clip, value };
    patch.apply(select(1.0)).unwrap();
    let engine = Engine::spawn(Format { width: 64, height: 36, fps: 30 }).unwrap();
    engine.send(EngineMsg::FullReadback(true));
    let load = |patch: &Patch| engine.send(EngineMsg::Load(Arc::new(patch.clone())));
    let see = |rgb, what| wait_until(&engine, 2, what, |bundle| {
        bundle.outputs.first().is_some_and(|(_, image)| image.get_pixel(32, 18).0[..3] == rgb)
    });
    load(&patch);
    see([0, 0, 255], "pad 1 shows the red still");
    patch.apply(select(2.0)).unwrap();
    load(&patch);
    see([0, 255, 0], "pad 2 replaces pad 1 with the green still");
    patch.apply(set(1, red)).unwrap();
    load(&patch);
    see([0, 0, 255], "replacing the active pad shows the new file");
    patch.apply(select(0.0)).unwrap();
    load(&patch);
    see([0, 0, 0], "stop clears the output");
}

/// A square LFO into Play holds the movie while low and runs it while high; End fires as it loops.
#[test]
#[ignore = "needs build/test.mp4 and GStreamer plugins"]
fn the_play_gate_holds_media_and_end_fires_on_each_loop() {
    let fixture = build_dir().join("test.mp4");
    assert!(fixture.exists(), "missing {}", fixture.display());
    let registry = Registry::builtins();
    let mut patch = media_patch(fixture.to_str().unwrap());
    let media = patch.modules[0].id;
    patch.apply(Edit::Add { kind: registry.get("lfo").unwrap(), position: None }).unwrap();
    let lfo = patch.modules.last().unwrap().id;
    // Slowest rate, square shape (slot 1), phase (slot 2) 0.75: the square sits low.
    for (slot, value) in [(0, 0.01), (1, 3.0), (2, 0.75)] { patch.apply(Edit::SetParam { module: lfo, slot, value }).unwrap(); }
    patch.apply(Edit::Connect { from: (lfo, 0), to: (media, 0) }).unwrap();
    let engine = Engine::spawn(Format { width: 64, height: 36, fps: 30 }).unwrap();
    engine.send(EngineMsg::FullReadback(true));
    engine.send(EngineMsg::Load(Arc::new(patch)));
    std::thread::sleep(Duration::from_millis(500));
    let (a, b) = two_pictures(&engine);
    assert!(!a.is_empty() && a == b, "the movie moved while Play was low");
    engine.send(EngineMsg::SetParam { module: lfo, slot: 2, value: 0.25 });
    let (a, b) = two_pictures(&engine);
    assert_ne!(a, b, "the movie stood still while Play was high");
    // The clip is 4 s long.
    wait_until(&engine, 6, "End fired", |bundle| control(bundle, (media, 2)) == 1.0);
}

/// Manual pause and Speed=0 both hold the frame and mute sound. A paused seek can inspect
/// beyond Out; resuming there starts at In, and End fires only on subsequent actual wraps.
#[test]
#[ignore = "needs ffmpeg with libx264 and GStreamer H.264/AAC playback plugins"]
fn media_transport_pauses_seeks_and_wraps_the_marked_range() {
    let clip = std::env::temp_dir().join(format!("vbash-transport-{}.mp4", std::process::id()));
    let generated = Command::new("ffmpeg").args([
        "-y", "-v", "error",
        "-f", "lavfi", "-i", "color=black:s=64x36:r=30:d=2",
        "-f", "lavfi", "-i", "color=white:s=64x36:r=30:d=2",
        "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=4",
        "-filter_complex", "[0:v][1:v]concat=n=2:v=1:a=0",
        "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac",
    ]).arg(&clip).status().expect("ffmpeg");
    assert!(generated.success());

    let engine = Engine::spawn(Format { width: 64, height: 36, fps: 30 }).unwrap();
    engine.send(EngineMsg::FullReadback(true));
    let mut patch = media_patch(clip.to_str().unwrap());
    let media = patch.modules[0].id;
    engine.send(EngineMsg::Load(Arc::new(patch.clone())));
    let state = |bundle: &FrameBundle| bundle.media.iter().find(|(id, _)| *id == media).map(|(_, state)| *state);
    let pixel = |bundle: &FrameBundle| bundle.outputs.first().map(|(_, image)| image.get_pixel(32, 18)[0]);
    let action = |action| engine.send(EngineMsg::Media { module: media, action });
    let sound = |bundle: &FrameBundle| control(bundle, (media, 1));
    let end = |bundle: &FrameBundle| control(bundle, (media, 2));

    wait_until(&engine, 3, "the clip plays with sound", |bundle| {
        state(bundle).is_some_and(|s| s.playing && s.position > 0.3 && s.position < 2.0
            && s.duration.is_some_and(|d| (d - 4.0).abs() < 0.1))
            && pixel(bundle).is_some_and(|p| p < 16) && sound(bundle) > 0.02
    });
    action(MediaAction::SetPlaying(false));
    let mut paused = None;
    wait_until(&engine, 2, "manual pause holds both picture and position", |bundle| {
        let Some(state) = state(bundle).filter(|s| !s.playing) else { return false };
        let Some(pixel) = pixel(bundle) else { return false };
        let (frame, position, old_pixel) = *paused.get_or_insert((bundle.stats.frame, state.position, pixel));
        assert_eq!((state.position, pixel, sound(bundle), end(bundle)), (position, old_pixel, 0.0, 0.0));
        bundle.stats.frame >= frame + 6
    });

    patch.apply(Edit::SetSetting { module: media, key: "loop".into(), value: "0.8,1.4".into() }).unwrap();
    engine.send(EngineMsg::Load(Arc::new(patch)));
    action(MediaAction::Seek(2.2));
    wait_until(&engine, 3, "paused seek shows white from beyond Out", |bundle| {
        state(bundle).is_some_and(|s| !s.playing && (s.position - 2.2).abs() < 0.03
            && (s.loop_start - 0.8).abs() < 0.001 && s.loop_end.is_some_and(|t| (t - 1.4).abs() < 0.001))
            && pixel(bundle).is_some_and(|p| p > 240) && sound(bundle) == 0.0 && end(bundle) == 0.0
    });

    engine.send(EngineMsg::SetParam { module: media, slot: 0, value: 0.0 });
    action(MediaAction::SetPlaying(true));
    let mut held = None;
    wait_until(&engine, 2, "manual Play respects Speed=0", |bundle| {
        let Some(state) = state(bundle).filter(|s| s.playing) else { return false };
        assert!((state.position - 2.2).abs() < 0.03);
        assert_eq!(sound(bundle), 0.0);
        bundle.stats.frame >= *held.get_or_insert(bundle.stats.frame) + 4
    });

    engine.send(EngineMsg::SetParam { module: media, slot: 0, value: 1.0 });
    let (mut reached_out, mut heard) = (false, false);
    wait_until(&engine, 3, "playing within the range wraps and pulses End", |bundle| {
        let Some(state) = state(bundle) else { return false };
        if end(bundle) == 1.0 {
            assert!(reached_out && heard, "End fired before playing across the marked range");
            assert!((state.position - 0.8).abs() < 0.05);
            return true;
        }
        if (0.8..=1.45).contains(&state.position) {
            reached_out |= state.position >= 1.25;
            heard |= sound(bundle) > 0.02;
        }
        false
    });
    wait_until(&engine, 1, "End is a pulse, not a gate", |bundle| end(bundle) == 0.0);
    wait_until(&engine, 2, "End also fires on the next marked wrap", |bundle| end(bundle) == 1.0);
    // Scrubbing from a running loop must pause and show the point outside that loop, with no sound.
    action(MediaAction::Scrub(2.75));
    wait_until(&engine, 3, "scrub pauses and shows the requested frame", |bundle| {
        state(bundle).is_some_and(|s| !s.playing && (s.position - 2.75).abs() < 0.03)
            && pixel(bundle).is_some_and(|p| p > 240) && sound(bundle) == 0.0
    });
    drop(engine);
    std::fs::remove_file(clip).unwrap();
}

/// The Output's Rec into a Media's Restart starts the clip over when a recording starts, and is low again after.
#[test]
#[ignore = "needs build/test.mp4, GStreamer plugins and an H.264 encoder"]
fn rec_restarts_the_media_patched_to_it() {
    let fixture = build_dir().join("test.mp4");
    assert!(fixture.exists(), "missing {}", fixture.display());
    let mut patch = media_patch(fixture.to_str().unwrap());
    let (media, output) = (patch.modules[0].id, patch.modules[1].id);
    patch.apply(Edit::Connect { from: (output, 0), to: (media, 1) }).unwrap();
    let engine = Engine::spawn(Format { width: 64, height: 36, fps: 30 }).unwrap();
    engine.send(EngineMsg::Load(Arc::new(patch)));
    // Two seconds into the 4 s clip; left alone, it would loop within about two more.
    std::thread::sleep(Duration::from_secs(2));
    let path = std::env::temp_dir().join(format!("vbash-rec-restart-{}.mp4", std::process::id()));
    engine.send(EngineMsg::StartRecording(path.clone()));
    let rec = wait_until(&engine, 3, "Rec went high", |bundle| control(bundle, (output, 0)) == 1.0);
    let end = wait_until(&engine, 6, "End fired", |bundle| control(bundle, (media, 2)) == 1.0);
    assert!(end - rec > Duration::from_millis(3300), "the clip looped {:?} after Rec: it did not restart", end - rec);
    engine.send(EngineMsg::StopRecording);
    wait_until(&engine, 6, "Rec went low", |bundle| control(bundle, (output, 0)) == 0.0);
    let _ = std::fs::remove_file(path);
}

fn ramps_patch(registry: &Registry) -> Patch {
    let mut patch = Patch::default();
    patch.apply(Edit::Add { kind: registry.get("ramps").unwrap(), position: None }).unwrap();
    patch.apply(Edit::Add { kind: registry.get("output").unwrap(), position: None }).unwrap();
    patch.apply(Edit::Connect { from: (patch.modules[0].id, 0), to: (patch.modules[1].id, 0) }).unwrap();
    patch
}

#[test]
#[ignore = "needs an H.264 encoder and gst-discoverer-1.0"]
fn recording_writes_h264() {
    let (note, report) = record(ramps_patch(&Registry::builtins()), None, Duration::ZERO, "record-test.mp4");
    assert_eq!(note, None);
    assert!(report.contains("H.264"), "{report}");
    assert!(report.contains("Width: 320") && report.contains("Height: 180"), "{report}");
    assert!(!report.contains("audio #"), "{report}");
}

/// The file length gst-discoverer reports, in seconds.
fn seconds(report: &str) -> f64 {
    let text = report.lines().find_map(|l| l.trim().strip_prefix("Duration: ")).expect("a duration");
    text.split(':').fold(0.0, |total, part| total * 60.0 + part.parse::<f64>().unwrap_or(0.0))
}

/// Records the sound of the audio input (`VBASH_AUDIO_DEVICE`, or the system output) while an Audio module is in the patch.
#[test]
#[ignore = "needs an audio session, an AAC encoder and gst-discoverer-1.0"]
fn recording_includes_the_audio_module_sound() {
    let registry = Registry::builtins();
    let mut patch = ramps_patch(&registry);
    patch.apply(Edit::Add { kind: registry.get("audio").unwrap(), position: None }).unwrap();
    // The input takes about two seconds to start.
    let (note, report) = record(patch, std::env::var("VBASH_AUDIO_DEVICE").ok(), Duration::from_secs(3), "record-audio-test.mp4");
    assert_eq!(note, None);
    assert!(report.contains("H.264"), "{report}");
    assert!(report.contains("audio #") && report.contains("AAC"), "{report}");
    assert!(seconds(&report) > 1.5, "{report}");
}

/// With the Output audio input, a recording carries the patch's own sound, without any Audio module.
#[test]
#[ignore = "needs build/test.mp4 with sound, an AAC encoder, gst-discoverer-1.0, and PULSE_SINK on a null sink"]
fn recording_from_the_output_input_includes_the_media_sound() {
    let fixture = build_dir().join("test.mp4");
    assert!(fixture.exists(), "missing {}", fixture.display());
    let (note, report) = record(media_patch(fixture.to_str().unwrap()), Some(OUTPUT.into()), Duration::from_millis(500),
        "record-output-test.mp4");
    assert_eq!(note, None);
    assert!(report.contains("audio #") && report.contains("AAC"), "{report}");
}
