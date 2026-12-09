// SPDX-License-Identifier: GPL-3.0-only

//! Offline export checks with the same encoders and GPU as `make test-media`.

use std::{path::{Path, PathBuf}, process::{Command, Output}, sync::Arc, time::{Duration, Instant}};

use vbash_core::{patch::{Edit, ModuleId, Patch}, timeline::{Clip, Lane, Timeline, LOOP_KEY, TIMELINE_KEY}};
use vbash_engine::{registry::Registry, Engine, EngineEvent, EngineMsg, Format};

const FORMAT: Format = Format { width: 64, height: 36, fps: 59 };

fn scratch() -> PathBuf {
    std::env::var_os("VBASH_MEDIA_TEST_DIR").expect("Run through make test-media").into()
}

fn run(command: &mut Command) -> Output {
    let output = command.output().expect("start media tool");
    assert!(output.status.success(), "{command:?}: {}", String::from_utf8_lossy(&output.stderr));
    output
}

fn still(name: &str, rgba: [u8; 4]) -> String {
    let path = scratch().join(name);
    image::RgbaImage::from_pixel(8, 8, image::Rgba(rgba)).save(&path).unwrap();
    path.to_str().unwrap().to_owned()
}

fn patch(lanes: Vec<Lane>, loop_range: &str, audio: bool) -> Patch {
    let registry = Registry::builtins();
    let mut patch = Patch::default();
    for kind in ["timeline", "output"] { patch.apply(Edit::Add { kind: registry.get(kind).unwrap(), position: None }).unwrap(); }
    let (source, out) = (ModuleId(1), ModuleId(2));
    for (key, value) in [(TIMELINE_KEY, Timeline { lanes }.to_setting()), (LOOP_KEY, loop_range.into())] {
        patch.apply(Edit::SetSetting { module: source, key: key.into(), value }).unwrap();
    }
    patch.apply(Edit::Connect { from: (source, 0), to: (out, 0) }).unwrap();
    if audio { patch.apply(Edit::Connect { from: (source, 1), to: (out, 1) }).unwrap(); }
    patch.apply(Edit::SetSetting { module: out, key: "warp".into(), value: "0.25 0.25 0.75 0.25 0.75 0.75 0.25 0.75".into() }).unwrap();
    patch
}

fn lane(clips: Vec<Clip>) -> Lane { Lane { clips, ..Lane::default() } }
fn clip(path: String, start: f64, length: f64) -> Clip { Clip { start, length: Some(length), ..Clip::new(path) } }

fn start(patch: Patch, path: &Path, loop_only: bool) -> Engine {
    let engine = Engine::spawn(Format { fps: 30, ..FORMAT }).unwrap();
    engine.send(EngineMsg::Load(Arc::new(patch)));
    engine.send(EngineMsg::Export { path: path.to_owned(), timeline: ModuleId(1), loop_only, format: FORMAT });
    engine
}

fn with_events(engine: &Engine, mut pred: impl FnMut(EngineEvent) -> bool) {
    let rx = engine.frames();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < deadline, "export event timed out");
        let bundle = rx.recv_blocking().expect("export engine is still open");
        if bundle.events.into_iter().any(&mut pred) { return; }
    }
}

fn finished(engine: &Engine, path: &Path) -> (Option<String>, bool) {
    let mut result = None;
    with_events(engine, |event| match event {
        EngineEvent::ExportFinished { path: to, error, cancelled } => {
            assert_eq!(to, path);
            result = Some((error, cancelled));
            true
        }
        _ => false,
    });
    result.unwrap()
}

#[test]
#[ignore = "needs GPU, ffmpeg/ffprobe and GStreamer encoders (make test-media)"]
fn offline_export_renders_the_loop_on_an_exact_clock_with_unwarped_picture_and_mix() {
    let red = still("export-red.png", [255, 0, 0, 255]);
    let blue = still("export-blue.png", [0, 0, 255, 255]);
    let tone = scratch().join("export-score.wav");
    run(Command::new("ffmpeg").args(["-v", "error", "-y", "-f", "lavfi", "-i",
        "aevalsrc=if(gte(t\\,0.4)\\,0.5*sin(2*PI*440*t)\\,0):s=48000:d=1", "-ac", "2"]).arg(&tone));
    let patch = patch(vec![lane(vec![clip(red, 0.0, 0.4), clip(blue, 0.4, 0.6)]),
        lane(vec![clip(tone.to_str().unwrap().into(), 0.0, 1.0)])], "0.25,0.86", true);
    let path = scratch().join("offline-export.mp4");
    let engine = start(patch, &path, true);
    assert_eq!(finished(&engine, &path), (None, false));

    let probe = run(Command::new("ffprobe").args(["-v", "error", "-show_streams", "-show_frames", "-of", "json"]).arg(&path));
    let probe: serde_json::Value = serde_json::from_slice(&probe.stdout).unwrap();
    let streams = probe["streams"].as_array().unwrap();
    assert_eq!(streams[0]["codec_name"], "h264");
    assert_eq!(streams[0]["avg_frame_rate"], "59/1");
    assert_eq!(streams[1]["codec_name"], "aac");
    assert_eq!(streams[1]["sample_rate"], "48000");
    let images: Vec<_> = probe["frames"].as_array().unwrap().iter().filter(|f| f["media_type"] == "video").collect();
    assert_eq!(images.len(), 36);
    for (i, frame) in images.iter().enumerate() {
        let timestamp: f64 = frame["pts_time"].as_str().unwrap().parse().unwrap();
        assert!((timestamp - i as f64 / 59.0).abs() <= 1e-6, "frame {i}: {timestamp}");
    }
    let picture = run(Command::new("ffmpeg").args(["-v", "error", "-threads", "1", "-i"]).arg(&path)
        .args(["-map", "0:v:0", "-pix_fmt", "rgb24", "-threads", "1", "-f", "rawvideo", "-"]));
    let stride = (FORMAT.width * FORMAT.height * 3) as usize;
    assert_eq!(picture.stdout.len(), 36 * stride);
    for (i, pixels) in picture.stdout.chunks_exact(stride).enumerate() {
        // Even a corner outside the display warp shows the correct clip. The cut is 0.15 s into the export.
        let [r, _, b] = pixels[..3] else { unreachable!() };
        assert!(if i < 9 { r > 230 && b < 25 } else { b > 230 && r < 25 }, "frame {i}: {r}, {b}");
    }
    let pcm = run(Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(&path)
        .args(["-map", "0:a:0", "-ac", "1", "-c:a", "pcm_f32le", "-f", "f32le", "-"]));
    let samples: Vec<f32> = pcm.stdout.as_chunks::<4>().0.iter().map(|&s| f32::from_le_bytes(s)).collect();
    assert!((29_000..=31_500).contains(&samples.len()), "{} samples", samples.len());
    assert!(samples[..5280].iter().all(|s| s.abs() < 0.03), "audio must begin before the tone");
    assert!(samples[9_600..14_400].iter().any(|s| s.abs() > 0.2), "trimmed audio is missing");
}

#[test]
#[ignore = "needs GPU and GStreamer encoders (make test-media)"]
fn offline_export_cancel_and_decode_failure_leave_existing_file_untouched() {
    let path = scratch().join("export-keep.mp4");
    let old = b"previous file";
    std::fs::write(&path, old).unwrap();
    let red = still("export-long.png", [255, 0, 0, 255]);
    let engine = start(patch(vec![lane(vec![clip(red, 0.0, 30.0)])], "", false), &path, false);
    with_events(&engine, |event| match event {
        EngineEvent::ExportProgress { completed, total } => completed < total,
        EngineEvent::ExportFinished { error, .. } => panic!("export ended before cancellation: {error:?}"),
        _ => false,
    });
    engine.send(EngineMsg::CancelExport);
    assert_eq!(finished(&engine, &path), (None, true));
    assert_eq!(std::fs::read(&path).unwrap(), old);
    let missing = scratch().join("no-such-export-input.png").to_string_lossy().into_owned();
    engine.send(EngineMsg::Load(Arc::new(patch(vec![lane(vec![clip(missing, 0.0, 0.1)])], "", false))));
    engine.send(EngineMsg::Export { path: path.clone(), timeline: ModuleId(1), loop_only: false, format: FORMAT });
    let (error, cancelled) = finished(&engine, &path);
    assert!(!cancelled && error.is_some_and(|error| error.contains("no-such-export-input.png")));
    assert_eq!(std::fs::read(&path).unwrap(), old);
    assert!(std::fs::read_dir(scratch()).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().contains(".vbash-export")));
}
