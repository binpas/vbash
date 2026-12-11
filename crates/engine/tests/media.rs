// SPDX-License-Identifier: GPL-3.0-only

//! Media playback and recording with generated audio/video fixtures (`make test-media`).

use std::{path::{Path, PathBuf}, process::Command, sync::Arc, time::{Duration, Instant}};

use vbash_core::{
    patch::{Edit, Patch},
    timeline::{Clip, Lane, Timeline, TIMELINE_KEY},
};
use vbash_engine::{natives::audio::OUTPUT, registry::Registry, Engine, EngineEvent, EngineMsg, Format, FrameBundle, MediaAction, OscMessage};

mod common;
use common::{
    add, collect_frames, collect_until, connect, control, jack, media_dir, media_patch, output_key, position, record_until_stopped, recv,
    set, setting, slot, start, still, wait_for_control, wait_until, STALL,
};

/// A fixture the script generated.
fn fixture(name: &str) -> PathBuf {
    let path = media_dir().join(name);
    assert!(path.exists(), "missing {}", path.display());
    path
}

/// The main output's picture, or None while it is entirely black.
fn lit_picture(bundle: &FrameBundle) -> Option<&image::RgbaImage> {
    bundle.outputs.first().map(|(_, image)| image).filter(|image| image.pixels().any(|p| p.0[..3] != [0, 0, 0]))
}

#[test]
#[ignore = "needs test.mp4 and GStreamer plugins"]
fn media_plays() {
    let fixture = fixture("test.mp4");
    let engine = start(Format { width: 64, height: 36, fps: 30 });
    engine.send(EngineMsg::FullReadback(true));
    engine.send(EngineMsg::Load(Arc::new(media_patch(fixture.to_str().unwrap()).0)));
    let mut picture = None;
    wait_until(&engine, 3, "a picture from the media", |bundle| {
        for event in &bundle.events {
            if let EngineEvent::ModuleError { message, .. } = event { panic!("{message}"); }
        }
        picture = lit_picture(bundle).cloned();
        picture.is_some()
    });
    // videotestsrc's colour bars in the picture's upper part, as BGRA: the second bar from the left is cyan and the
    // sixth red, so a flipped, swapped or washed-out picture fails.
    let picture = picture.unwrap();
    let [cyan, red] = [picture.get_pixel(23, 8).0, picture.get_pixel(50, 8).0];
    assert!(cyan[0] > 140 && cyan[1] > 140 && cyan[2] < 60, "the third bar is {cyan:?}, not cyan");
    assert!(red[0] < 60 && red[1] < 60 && red[2] > 140, "the sixth bar is {red:?}, not red");
}

#[test]
#[ignore = "needs test.mp4 with sound, GStreamer plugins, and PULSE_SINK on a null sink"]
fn media_sound_through_a_mixer_plays_through_the_output_audio_input() {
    let fixture = fixture("test.mp4");
    let engine = start(Format { width: 64, height: 36, fps: 30 });
    engine.send(EngineMsg::SetAudioDevice(OUTPUT.into()));
    let registry = Registry::builtins();
    let (mut patch, media, output) = media_patch(fixture.to_str().unwrap());
    let mixer = add(&mut patch, &registry, "audio_mixer");
    connect(&mut patch, (media, "sound"), (mixer, "a"));
    connect(&mut patch, (mixer, "out"), (output, "audio"));
    let audio = add(&mut patch, &registry, "audio");
    let level = output_key(&patch, audio, "level");
    engine.send(EngineMsg::Load(Arc::new(patch)));
    wait_for_control(&engine, level, 0.2, "the Audio module heard nothing from the Output");
}

#[test]
#[ignore = "needs test.mp4 with sound and GStreamer plugins"]
fn an_audio_modules_jack_hears_media_sound_without_any_input() {
    let fixture = fixture("test.mp4");
    let engine = start(Format { width: 64, height: 36, fps: 30 });
    engine.send(EngineMsg::SetAudioDevice("no such device".into()));
    let (mut patch, media, _) = media_patch(fixture.to_str().unwrap());
    let audio = add(&mut patch, &Registry::builtins(), "audio");
    connect(&mut patch, (media, "sound"), (audio, "in"));
    let level = output_key(&patch, audio, "level");
    engine.send(EngineMsg::Load(Arc::new(patch)));
    wait_for_control(&engine, level, 0.2, "the Audio module heard nothing on its jack");
}

/// Records `patch` for 2 s from the audio input `device`, once `ready` accepts a bundle after loading it, and
/// returns the Recording note and the file.
fn record(patch: Patch, device: Option<String>, ready: impl FnMut(&FrameBundle) -> bool, name: &str) -> (Option<String>, PathBuf) {
    let path = media_dir().join(name);
    let _ = std::fs::remove_file(&path);
    let engine = start(Format { width: 320, height: 180, fps: 30 });
    if let Some(device) = device { engine.send(EngineMsg::SetAudioDevice(device)); }
    engine.send(EngineMsg::Load(Arc::new(patch)));
    wait_until(&engine, 10, "the patch to be ready to record", ready);
    engine.send(EngineMsg::StartRecording(path.clone()));
    let note = record_until_stopped(&engine, Duration::from_secs(2), Duration::from_secs(15));
    (note, path)
}

/// gst-discoverer's report on `path`.
fn discover(path: &Path) -> String {
    let output = Command::new("gst-discoverer-1.0").arg(path).output().expect("gst-discoverer-1.0");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// The first sound of `path` as 48 kHz mono samples.
fn decode(path: &Path) -> Vec<i32> {
    let output = Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(path)
        .args(["-map", "0:a:0", "-ac", "1", "-ar", "48000", "-f", "s16le", "-"]).output().expect("ffmpeg");
    assert!(output.status.success(), "{} has no sound: {}", path.display(), String::from_utf8_lossy(&output.stderr));
    output.stdout.chunks_exact(2).map(|b| i32::from(i16::from_le_bytes([b[0], b[1]]))).collect()
}

/// The RMS of `samples` on a scale where full scale is 1.
fn rms(samples: &[i32]) -> f64 {
    (samples.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / samples.len().max(1) as f64).sqrt() / 32768.0
}

/// The frame of `path` at `seconds`, as 64×36 greyscale bytes.
fn frame_at(path: &Path, seconds: f32) -> Vec<u8> {
    let output = Command::new("ffmpeg").args(["-v", "error", "-ss", &seconds.to_string(), "-i"]).arg(path)
        .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "gray", "-s", "64x36", "-"]).output().expect("ffmpeg");
    assert_eq!(output.stdout.len(), 64 * 36, "{}", String::from_utf8_lossy(&output.stderr));
    output.stdout
}

fn difference(a: &[u8], b: &[u8]) -> u32 { a.iter().zip(b).map(|(x, y)| u32::from(x.abs_diff(*y))).sum() }

/// Fails on a recording that ended with an error or was cancelled.
fn assert_not_failed(events: &[EngineEvent]) {
    for event in events {
        match event {
            EngineEvent::RecordingStopped { error: Some(error), .. } => panic!("the recording failed: {error}"),
            EngineEvent::RecordingCancelled => panic!("the recording was cancelled: {events:?}"),
            _ => (),
        }
    }
}

/// An audio file has no picture: after Record from start it must play on all the same.
#[test]
#[ignore = "needs GStreamer with avenc_aac"]
fn an_audio_file_plays_on_after_record_from_start() {
    let tone = media_dir().join("test-tone.m4a");
    if !tone.exists() {
        let status = Command::new("gst-launch-1.0").args(["-q", "audiotestsrc", "num-buffers=400", "freq=100", "!",
            "audioconvert", "!", "avenc_aac", "!", "mp4mux", "!", "filesink"])
            .arg(format!("location={}", tone.display())).status().expect("gst-launch-1.0");
        assert!(status.success());
    }
    let engine = start(Format { width: 64, height: 36, fps: 30 });
    engine.send(EngineMsg::SetAudioDevice("no such device".into()));
    let (mut patch, media, _) = media_patch(tone.to_str().unwrap());
    let audio = add(&mut patch, &Registry::builtins(), "audio");
    connect(&mut patch, (media, "sound"), (audio, "in"));
    let level = output_key(&patch, audio, "level");
    engine.send(EngineMsg::Load(Arc::new(patch)));
    wait_for_control(&engine, level, 0.2, "the Audio module heard nothing from the file");
    let path = media_dir().join("test-audio-restart.mp4");
    let _ = std::fs::remove_file(&path);
    engine.send(EngineMsg::StartRecordingFromStart(path.clone()));
    // The recording starts once the file has rewound; from there the file must play on.
    let (mut events, mut origin) = (Vec::new(), None);
    collect_until(&engine, 10, "the recording started", &mut events, |events, bundle| {
        assert_not_failed(events);
        let started = events.iter().any(|e| matches!(e, EngineEvent::Recording { .. }));
        if started { origin = position(bundle, media); }
        started
    });
    let origin = origin.expect("the Timeline reports its position");
    wait_until(&engine, 5, "the file stayed silent after Record from start", |bundle| {
        position(bundle, media).is_some_and(|p| p > origin + 1.0) && control(bundle, level).is_some_and(|v| v > 0.2)
    });
    engine.send(EngineMsg::StopRecording);
    collect_until(&engine, 10, "the recording stopped", &mut events, |events, _| {
        assert_not_failed(events);
        events.iter().any(|e| matches!(e, EngineEvent::RecordingStopped { error: None, .. }))
    });
}

#[test]
#[ignore = "needs GStreamer with x264enc, and ffmpeg"]
fn recording_from_start_begins_on_the_medias_first_frame() {
    // A ball that moves every frame, so frames from different times differ.
    let clip = media_dir().join("test-ball.mp4");
    if !clip.exists() {
        let status = Command::new("gst-launch-1.0").args(["-q", "videotestsrc", "pattern=ball", "num-buffers=150", "!",
            "video/x-raw,width=320,height=180,framerate=30/1", "!", "x264enc", "!", "mp4mux", "!", "filesink"])
            .arg(format!("location={}", clip.display())).status().expect("gst-launch-1.0");
        assert!(status.success());
    }
    let path = media_dir().join("test-from-start.mp4");
    let _ = std::fs::remove_file(&path);
    let engine = start(Format { width: 320, height: 180, fps: 30 });
    let (patch, media, _) = media_patch(clip.to_str().unwrap());
    engine.send(EngineMsg::Load(Arc::new(patch)));
    // Let the movie play on and pause somewhere other than the beginning.
    wait_until(&engine, 5, "the movie to play on", |bundle| position(bundle, media).is_some_and(|p| p > 1.0));
    engine.send(EngineMsg::Media { module: media, action: MediaAction::SetPlaying(false) });
    engine.send(EngineMsg::StartRecordingFromStart(path.clone()));
    record_until_stopped(&engine, Duration::from_secs(1), Duration::from_secs(15));
    // The recording opens on the movie's very first frame, not the one after it.
    let first = frame_at(&path, 0.0);
    let (start, next) = (difference(&first, &frame_at(&clip, 0.0)), difference(&first, &frame_at(&clip, 1.0 / 30.0)));
    assert!(start * 4 < next, "the recording opens {start} away from the movie's first frame and {next} from its second");
    assert!(difference(&first, &frame_at(&path, 0.4)) > next * 4, "the movie did not resume for recording");
}

/// Plays `clip` into the Output with the Output audio input, records it from its start for 5 s to `name` in the
/// fixture directory, and returns the recording's path.
fn record_from_start(clip: &Path, name: &str) -> PathBuf {
    let path = media_dir().join(name);
    let _ = std::fs::remove_file(&path);
    let engine = start(Format { width: 320, height: 180, fps: 30 });
    engine.send(EngineMsg::SetAudioDevice(OUTPUT.into()));
    let (patch, media, _) = media_patch(clip.to_str().unwrap());
    engine.send(EngineMsg::Load(Arc::new(patch)));
    // Well into the clip and heard, so the restart is seen to rewind it.
    wait_until(&engine, 10, "the clip to play with sound on the Output input", |bundle| {
        position(bundle, media).is_some_and(|p| p > 1.5) && bundle.stats.input.is_some_and(|level| level > 0.01)
    });
    engine.send(EngineMsg::StartRecordingFromStart(path.clone()));
    record_until_stopped(&engine, Duration::from_secs(5), Duration::from_secs(20));
    path
}

/// A steady 440 Hz tone keeps unbroken through playback and recording: it is there, and no sample jumps (a click)
/// between the recording's first and last fifth of a second. Following the picture's position too closely once
/// clicked on every frame.
#[test]
#[ignore = "needs ffmpeg, GStreamer with x264enc and an AAC encoder, and PULSE_SINK on a null sink"]
fn recorded_sound_plays_on_without_clicks() {
    let clip = media_dir().join("test-tone.mp4");
    if !clip.exists() {
        let status = Command::new("ffmpeg").args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=30:d=20",
            "-f", "lavfi", "-i", "sine=f=440:sample_rate=48000:d=20", "-c:v", "libx264", "-pix_fmt", "yuv420p",
            "-c:a", "aac", "-b:a", "192k", "-shortest"]).arg(&clip).status().expect("ffmpeg");
        assert!(status.success());
    }
    let path = record_from_start(&clip, "test-tone-recording.mp4");
    let samples = decode(&path);
    // A pure sine bends by under 20 between samples; a gap or skip jumps by hundreds.
    let edge = 48_000 / 5;
    let clicks: Vec<f64> = (edge.max(1)..samples.len().saturating_sub(edge))
        .filter(|&n| (samples[n + 1] - 2 * samples[n] + samples[n - 1]).abs() > 500).map(|n| n as f64 / 48_000.0).collect();
    assert!(samples.len() > 48_000 * 4, "the recording holds {} samples", samples.len());
    // The clip's sine has an amplitude of 1/8, an RMS of 0.088: a silent track has no clicks either.
    assert!(rms(&samples) > 0.04, "the recorded sound is silent: RMS {}", rms(&samples));
    assert!(clicks.is_empty(), "clicks at {clicks:?} s");
}

/// When each flash and each beep starts in `path`, in seconds: frames whose mean brightness rises past mid-grey,
/// and where silence ends.
fn flashes_and_beeps(path: &Path) -> (Vec<f64>, Vec<f64>) {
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
    let clip = media_dir().join("test-sync.mp4");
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

/// The main output's pixels, half a second apart.
fn two_pictures(engine: &Engine) -> (Vec<u8>, Vec<u8>) {
    let picture = || {
        let deadline = Instant::now() + Duration::from_millis(500);
        let mut last = Vec::new();
        while Instant::now() < deadline {
            if let Some((_, image)) = recv(engine, deadline + STALL, "a picture").outputs.first() { last = image.as_raw().clone(); }
        }
        last
    };
    (picture(), picture())
}

#[test]
#[ignore = "needs gop.mp4 and the media test scratch directory"]
fn timeline_lane_voltage_controls_independent_picture_sound_and_status() {
    let movie = fixture("gop.mp4");
    let blue = still(&media_dir(), "timeline-cv-blue.png", [0, 0, 255, 255]);
    let (mut patch, media, _) = media_patch(movie.to_str().unwrap());
    let lanes = Timeline { lanes: vec![
        Lane { clips: vec![Clip { length: Some(3.0), ..Clip::new(movie.to_str().unwrap().into()) }], ..Lane::default() },
        Lane { clips: vec![Clip { length: Some(4.0), ..Clip::new(blue) }], ..Lane::default() },
    ] };
    setting(&mut patch, media, TIMELINE_KEY, lanes.to_setting());
    let osc = add(&mut patch, &Registry::builtins(), "osc");
    connect(&mut patch, (osc, "value"), (media, "control_1"));
    let input = jack(&patch, media, "control_1");
    let (top, bottom, sound) = (output_key(&patch, media, "status_1"), output_key(&patch, media, "status_2"), output_key(&patch, media, "sound"));
    let engine = start(Format { width: 64, height: 36, fps: 60 });
    engine.send(EngineMsg::FullReadback(true));
    engine.send(EngineMsg::Load(Arc::new(patch.clone())));

    let state = |bundle: &FrameBundle| bundle.media.iter().find(|(id, _)| *id == media).map(|(_, state)| *state);
    let send_cv = |value| engine.send(EngineMsg::Osc(OscMessage { address: "/vbash/1".into(), value: Some(value) }));
    let audio = |bundle: &FrameBundle| control(bundle, sound);
    let mut held_picture = None;
    wait_until(&engine, 2, "a patched zero holds Lane 1 while Lane 2 runs", |bundle| {
        if !state(bundle).is_some_and(|s| s.position > 0.2 && s.lane_positions[0] == Some(0.0))
            || control(bundle, top) != Some(0.0) || control(bundle, bottom) != Some(0.5) || audio(bundle) != Some(0.0) { return false; }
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
            if control(bundle, top) != Some(voltage) { return false; }
            let (main_start, lane_start) = *start.get_or_insert((s.position, lane));
            let elapsed = s.position - main_start;
            elapsed >= 0.1 && (lane - lane_start - rate * elapsed).abs() < 1e-6
                && audio(bundle).is_some_and(|a| a > 0.02) && bundle.outputs.first().is_some_and(|(_, picture)| *picture != held_picture)
        });
    }
    send_cv(0.0);
    let mut stopped = None;
    wait_until(&engine, 2, "zero freezes the current position instead of rewinding it", |bundle| {
        let Some(s) = state(bundle) else { return false };
        if control(bundle, top) != Some(0.0) || audio(bundle) != Some(0.0) { return false; }
        let (at, lane) = *stopped.get_or_insert((s.position, s.lane_positions[0]));
        s.position - at > 0.1 && lane == s.lane_positions[0] && lane.is_some_and(|t| t > 0.3)
    });
    engine.send(EngineMsg::Media { module: media, action: MediaAction::Scrub(0.75) });
    wait_until(&engine, 2, "scrub aligns and pauses both lane playheads", |bundle| {
        state(bundle).is_some_and(|s| !s.playing && s.position == 0.75 && s.lane_positions[0] == Some(0.75))
            && control(bundle, top) == Some(0.0) && control(bundle, bottom) == Some(0.0) && audio(bundle) == Some(0.0)
    });
    engine.send(EngineMsg::Media { module: media, action: MediaAction::Restart });
    wait_until(&engine, 2, "restart rewinds the patched lane without opening its zero-rate gate", |bundle| {
        state(bundle).is_some_and(|s| s.playing && s.position > 0.03 && s.lane_positions[0] == Some(0.0))
            && control(bundle, top) == Some(0.0) && control(bundle, bottom) == Some(0.5)
    });
    patch.apply(Edit::Disconnect((media, input))).unwrap();
    engine.send(EngineMsg::Load(Arc::new(patch)));
    wait_until(&engine, 2, "unpatching brings Lane 1 back onto the main clock", |bundle| {
        state(bundle).is_some_and(|s| s.lane_positions[0].is_none()) && control(bundle, top) == Some(0.5)
    });
}

/// A square LFO into Play holds the movie while low and runs it while high; End fires as it loops, once a loop.
#[test]
#[ignore = "needs test.mp4 and GStreamer plugins"]
fn the_play_gate_holds_media_and_end_fires_on_each_loop() {
    let fixture = fixture("test.mp4");
    let registry = Registry::builtins();
    let (mut patch, media, _) = media_patch(fixture.to_str().unwrap());
    let lfo = add(&mut patch, &registry, "lfo");
    // Slowest rate, square shape, phase 0.75: the square sits low.
    set(&mut patch, lfo, "rate", 0.01);
    set(&mut patch, lfo, "shape", 3.0);
    set(&mut patch, lfo, "phase", 0.75);
    connect(&mut patch, (lfo, "out"), (media, "play"));
    let (phase, end) = (slot(&patch, lfo, "phase"), output_key(&patch, media, "end"));
    let engine = start(Format { width: 64, height: 36, fps: 30 });
    engine.send(EngineMsg::FullReadback(true));
    engine.send(EngineMsg::Load(Arc::new(patch)));
    // The first frame is open before "held" can mean anything: a movie that never opened is black and equal to itself.
    wait_until(&engine, 5, "the first picture", |bundle| lit_picture(bundle).is_some());
    let (a, b) = two_pictures(&engine);
    assert!(!a.is_empty() && a == b, "the movie moved while Play was low");
    engine.send(EngineMsg::SetParam { module: lfo, slot: phase, value: 0.25 });
    let (a, b) = two_pictures(&engine);
    assert_ne!(a, b, "the movie stood still while Play was high");
    // The clip is 4 s long: End pulses at each loop, 4 s apart.
    let first = wait_until(&engine, 8, "End fired", |bundle| control(bundle, end) == Some(1.0));
    wait_until(&engine, 2, "End fell", |bundle| control(bundle, end) == Some(0.0));
    let second = wait_until(&engine, 8, "End fired on the second loop", |bundle| control(bundle, end) == Some(1.0));
    assert!(second - first > Duration::from_millis(3500), "End fired again {:?} after the first loop", second - first);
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

    let engine = start(Format { width: 64, height: 36, fps: 30 });
    engine.send(EngineMsg::FullReadback(true));
    let (mut patch, media, _) = media_patch(clip.to_str().unwrap());
    let (speed, sound_key, end_key) = (slot(&patch, media, "speed"), output_key(&patch, media, "sound"), output_key(&patch, media, "end"));
    engine.send(EngineMsg::Load(Arc::new(patch.clone())));
    let state = |bundle: &FrameBundle| bundle.media.iter().find(|(id, _)| *id == media).map(|(_, state)| *state);
    let pixel = |bundle: &FrameBundle| bundle.outputs.first().map(|(_, image)| image.get_pixel(32, 18)[0]);
    let action = |action| engine.send(EngineMsg::Media { module: media, action });
    let sound = |bundle: &FrameBundle| control(bundle, sound_key);
    let end = |bundle: &FrameBundle| control(bundle, end_key);
    let heard = |bundle: &FrameBundle| sound(bundle).is_some_and(|v| v > 0.02);

    wait_until(&engine, 3, "the clip plays with sound", |bundle| {
        state(bundle).is_some_and(|s| s.playing && s.position > 0.3 && s.position < 2.0
            && s.duration.is_some_and(|d| (d - 4.0).abs() < 0.1))
            && pixel(bundle).is_some_and(|p| p < 16) && heard(bundle)
    });
    action(MediaAction::SetPlaying(false));
    let mut paused = None;
    wait_until(&engine, 2, "manual pause holds both picture and position", |bundle| {
        let Some(state) = state(bundle).filter(|s| !s.playing) else { return false };
        let Some(pixel) = pixel(bundle) else { return false };
        let (frame, position, old_pixel) = *paused.get_or_insert((bundle.stats.frame, state.position, pixel));
        assert_eq!((state.position, pixel, sound(bundle), end(bundle)), (position, old_pixel, Some(0.0), Some(0.0)));
        bundle.stats.frame >= frame + 6
    });

    setting(&mut patch, media, "loop", "0.8,1.4");
    engine.send(EngineMsg::Load(Arc::new(patch)));
    action(MediaAction::Seek(2.2));
    wait_until(&engine, 3, "paused seek shows white from beyond Out", |bundle| {
        state(bundle).is_some_and(|s| !s.playing && (s.position - 2.2).abs() < 0.03
            && (s.loop_start - 0.8).abs() < 0.001 && s.loop_end.is_some_and(|t| (t - 1.4).abs() < 0.001))
            && pixel(bundle).is_some_and(|p| p > 240) && sound(bundle) == Some(0.0) && end(bundle) == Some(0.0)
    });

    engine.send(EngineMsg::SetParam { module: media, slot: speed, value: 0.0 });
    action(MediaAction::SetPlaying(true));
    let mut held = None;
    wait_until(&engine, 2, "manual Play respects Speed=0", |bundle| {
        let Some(state) = state(bundle).filter(|s| s.playing) else { return false };
        assert!((state.position - 2.2).abs() < 0.03);
        assert_eq!(sound(bundle), Some(0.0));
        bundle.stats.frame >= *held.get_or_insert(bundle.stats.frame) + 4
    });

    engine.send(EngineMsg::SetParam { module: media, slot: speed, value: 1.0 });
    let (mut reached_out, mut was_heard) = (false, false);
    wait_until(&engine, 3, "playing within the range wraps and pulses End", |bundle| {
        let Some(state) = state(bundle) else { return false };
        if end(bundle) == Some(1.0) {
            assert!(reached_out && was_heard, "End fired before playing across the marked range");
            assert!((state.position - 0.8).abs() < 0.05);
            return true;
        }
        if (0.8..=1.45).contains(&state.position) {
            reached_out |= state.position >= 1.25;
            was_heard |= heard(bundle);
        }
        false
    });
    wait_until(&engine, 1, "End is a pulse, not a gate", |bundle| end(bundle) == Some(0.0));
    wait_until(&engine, 2, "End also fires on the next marked wrap", |bundle| end(bundle) == Some(1.0));
    // Scrubbing from a running loop must pause and show the point outside that loop, with no sound.
    action(MediaAction::Scrub(2.75));
    wait_until(&engine, 3, "scrub pauses and shows the requested frame", |bundle| {
        state(bundle).is_some_and(|s| !s.playing && (s.position - 2.75).abs() < 0.03)
            && pixel(bundle).is_some_and(|p| p > 240) && sound(bundle) == Some(0.0)
    });
    drop(engine);
    std::fs::remove_file(clip).unwrap();
}

/// The Output's Rec into a Media's Restart starts the clip over when a recording starts, and is low again after.
#[test]
#[ignore = "needs test.mp4, GStreamer plugins and an H.264 encoder"]
fn rec_restarts_the_media_patched_to_it() {
    let fixture = fixture("test.mp4");
    let (mut patch, media, output) = media_patch(fixture.to_str().unwrap());
    connect(&mut patch, (output, "rec"), (media, "restart"));
    let (rec_key, end_key) = (output_key(&patch, output, "rec"), output_key(&patch, media, "end"));
    let engine = start(Format { width: 64, height: 36, fps: 30 });
    engine.send(EngineMsg::Load(Arc::new(patch)));
    // Two seconds into the 4 s clip; left alone, it would loop within about two more.
    wait_until(&engine, 6, "the clip to play two seconds in", |bundle| position(bundle, media).is_some_and(|p| p >= 2.0));
    let path = std::env::temp_dir().join(format!("vbash-rec-restart-{}.mp4", std::process::id()));
    engine.send(EngineMsg::StartRecording(path.clone()));
    let rec = wait_until(&engine, 3, "Rec went high", |bundle| control(bundle, rec_key) == Some(1.0));
    let end = wait_until(&engine, 6, "End fired", |bundle| control(bundle, end_key) == Some(1.0));
    assert!(end - rec > Duration::from_millis(3300), "the clip looped {:?} after Rec: it did not restart", end - rec);
    engine.send(EngineMsg::StopRecording);
    wait_until(&engine, 6, "Rec went low", |bundle| control(bundle, rec_key) == Some(0.0));
    let _ = std::fs::remove_file(path);
}

fn ramps_patch(registry: &Registry) -> Patch {
    let mut patch = Patch::default();
    let ramps = add(&mut patch, registry, "ramps");
    let output = add(&mut patch, registry, "output");
    connect(&mut patch, (ramps, "h"), (output, "in"));
    patch
}

#[test]
#[ignore = "needs an H.264 encoder and gst-discoverer-1.0"]
fn recording_writes_h264() {
    let (note, path) = record(ramps_patch(&Registry::builtins()), None, |_| true, "record-test.mp4");
    let report = discover(&path);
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
#[ignore = "needs an audio session with sound playing, an AAC encoder and gst-discoverer-1.0"]
fn recording_includes_the_audio_module_sound() {
    let registry = Registry::builtins();
    let mut patch = ramps_patch(&registry);
    add(&mut patch, &registry, "audio");
    // The input takes about two seconds to start, and is recorded only once it is open and hears something.
    let (note, path) = record(patch, std::env::var("VBASH_AUDIO_DEVICE").ok(),
        |bundle| bundle.stats.input.is_some_and(|level| level > 0.01), "record-audio-test.mp4");
    let report = discover(&path);
    assert_eq!(note, None);
    assert!(report.contains("H.264"), "{report}");
    assert!(report.contains("audio #") && report.contains("AAC"), "{report}");
    assert!(seconds(&report) > 1.5, "{report}");
    let samples = decode(&path);
    // The null sink's tone is a sine at half scale: an RMS near 0.35, where a silent track has none.
    assert!(rms(&samples) > 0.05, "the recorded sound is silent: RMS {}", rms(&samples));
}

/// With the Output audio input, a recording carries the patch's own sound, without any Audio module.
#[test]
#[ignore = "needs test.mp4 with sound, an AAC encoder, gst-discoverer-1.0, and PULSE_SINK on a null sink"]
fn recording_from_the_output_input_includes_the_media_sound() {
    let fixture = fixture("test.mp4");
    let (note, path) = record(media_patch(fixture.to_str().unwrap()).0, Some(OUTPUT.into()),
        |bundle| bundle.stats.input.is_some_and(|level| level > 0.01), "record-output-test.mp4");
    let report = discover(&path);
    assert_eq!(note, None);
    assert!(report.contains("audio #") && report.contains("AAC"), "{report}");
    let samples = decode(&path);
    assert!(rms(&samples) > 0.05, "the recorded sound is silent: RMS {}", rms(&samples));
}

#[test]
#[ignore = "needs an H.264 encoder and the media test scratch directory"]
fn a_format_change_while_recording_splits_the_file_and_the_recording_goes_on() {
    let first = media_dir().join("record-split-test.mp4");
    let second = media_dir().join("record-split-test-160x90.mp4");
    for path in [&first, &second] { let _ = std::fs::remove_file(path); }
    let engine = start(Format { width: 320, height: 180, fps: 30 });
    engine.send(EngineMsg::Load(Arc::new(ramps_patch(&Registry::builtins()))));
    engine.send(EngineMsg::StartRecording(first.clone()));
    let mut events = Vec::new();
    collect_until(&engine, 10, "the recording started", &mut events,
        |events, _| events.iter().any(|e| matches!(e, EngineEvent::Recording { path, .. } if *path == first)));
    collect_frames(&engine, 15, &mut events);
    engine.send(EngineMsg::SetFormat(Format { width: 160, height: 90, fps: 30 }));
    collect_until(&engine, 10, "the first file was split and the second started", &mut events, |events, _| {
        events.iter().any(|e| matches!(e, EngineEvent::RecordingSplit { path, .. } if *path == first))
            && events.iter().any(|e| matches!(e, EngineEvent::Recording { path, .. } if *path == second))
    });
    collect_frames(&engine, 15, &mut events);
    assert!(!events.iter().any(|e| matches!(e, EngineEvent::RecordingStopped { .. })), "stopped early: {events:?}");
    assert!(events.iter().any(|e| matches!(e, EngineEvent::RecordingSplit { path, error: None } if *path == first)), "{events:?}");
    engine.send(EngineMsg::StopRecording);
    collect_until(&engine, 10, "the recording stopped", &mut events,
        |events, _| events.iter().any(|e| matches!(e, EngineEvent::RecordingStopped { .. })));
    let stopped: Vec<_> = events.iter().filter(|e| matches!(e, EngineEvent::RecordingStopped { .. })).collect();
    assert_eq!(stopped.len(), 1, "{events:?}");
    assert!(matches!(stopped[0], EngineEvent::RecordingStopped { path, error: None } if *path == second), "{stopped:?}");
    for path in [&first, &second] { assert!(std::fs::metadata(path).is_ok_and(|m| m.len() > 0), "{} is missing", path.display()); }
}

#[test]
#[ignore = "needs test.mp4 and GStreamer plugins"]
fn stopping_before_the_media_rewinds_cancels_a_record_from_start_without_a_file() {
    let fixture = fixture("test.mp4");
    let path = media_dir().join("record-cancel-test.mp4");
    let _ = std::fs::remove_file(&path);
    let engine = start(Format { width: 320, height: 180, fps: 30 });
    engine.send(EngineMsg::Load(Arc::new(media_patch(fixture.to_str().unwrap()).0)));
    engine.send(EngineMsg::StartRecordingFromStart(path.clone()));
    engine.send(EngineMsg::StopRecording);
    let mut events = Vec::new();
    collect_until(&engine, 10, "the request was cancelled", &mut events,
        |events, _| events.iter().any(|e| matches!(e, EngineEvent::RecordingCancelled)));
    collect_frames(&engine, 15, &mut events);
    assert!(!events.iter().any(|e| matches!(e, EngineEvent::Recording { .. } | EngineEvent::RecordingStopped { .. })), "{events:?}");
    assert!(!path.exists(), "{} was written", path.display());
}
