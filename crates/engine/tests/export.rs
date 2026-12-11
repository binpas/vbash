// SPDX-License-Identifier: GPL-3.0-only

//! Offline export checks with the same encoders and GPU as `make test-media`.

use std::{path::Path, process::{Command, Output}, sync::Arc};

use vbash_core::{patch::{ModuleId, Patch}, timeline::{Clip, Lane, Timeline, LOOP_KEY}, warp::WARP_KEY};
use vbash_engine::{EngineEvent, EngineMsg, Format};

mod common;
use common::{media_dir, setting, start, still, timeline_patch, wait_until, Running};

const FORMAT: Format = Format { width: 64, height: 36, fps: 59 };

fn run(command: &mut Command) -> Output {
    let output = command.output().expect("start media tool");
    assert!(output.status.success(), "{command:?}: {}", String::from_utf8_lossy(&output.stderr));
    output
}

/// A Timeline of `lanes` into an Output with a display warp, so exports are seen to ignore it. Returns the patch and
/// the Timeline's id.
fn patch(lanes: Vec<Lane>, loop_range: &str, audio: bool) -> (Patch, ModuleId) {
    let (mut patch, source, out) = timeline_patch(Timeline { lanes }, audio);
    setting(&mut patch, source, LOOP_KEY, loop_range);
    setting(&mut patch, out, WARP_KEY, "0.25 0.25 0.75 0.25 0.75 0.75 0.25 0.75");
    (patch, source)
}

fn lane(clips: Vec<Clip>) -> Lane { Lane { clips, ..Lane::default() } }
fn clip(path: String, start: f64, length: f64) -> Clip { Clip { start, length: Some(length), ..Clip::new(path) } }

/// Loads `patch` and asks for an export of its Timeline `source` to `path`.
fn export(engine: &Running, patch: Patch, source: ModuleId, path: &Path, loop_only: bool) {
    engine.send(EngineMsg::Load(Arc::new(patch)));
    engine.send(EngineMsg::Export { path: path.to_owned(), timeline: source, loop_only, format: FORMAT });
}

fn with_events(engine: &Running, mut pred: impl FnMut(EngineEvent) -> bool) {
    wait_until(engine, 10, "an export event", |bundle| bundle.events.iter().cloned().any(&mut pred));
}

fn finished(engine: &Running, path: &Path) -> (Option<String>, bool) {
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
    let dir = media_dir();
    let red = still(&dir, "export-red.png", [255, 0, 0, 255]);
    let blue = still(&dir, "export-blue.png", [0, 0, 255, 255]);
    let tone = dir.join("export-score.wav");
    run(Command::new("ffmpeg").args(["-v", "error", "-y", "-f", "lavfi", "-i",
        "aevalsrc=if(gte(t\\,0.4)\\,0.5*sin(2*PI*440*t)\\,0):s=48000:d=1", "-ac", "2"]).arg(&tone));
    let (patch, source) = patch(vec![lane(vec![clip(red, 0.0, 0.4), clip(blue, 0.4, 0.6)]),
        lane(vec![clip(tone.to_str().unwrap().into(), 0.0, 1.0)])], "0.25,0.86", true);
    let path = dir.join("offline-export.mp4");
    let engine = start(Format { fps: 30, ..FORMAT });
    export(&engine, patch, source, &path, true);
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
    let dir = media_dir();
    let path = dir.join("export-keep.mp4");
    let old = b"previous file";
    std::fs::write(&path, old).unwrap();
    let red = still(&dir, "export-long.png", [255, 0, 0, 255]);
    let engine = start(Format { fps: 30, ..FORMAT });
    let (long, source) = patch(vec![lane(vec![clip(red, 0.0, 30.0)])], "", false);
    export(&engine, long, source, &path, false);
    with_events(&engine, |event| match event {
        EngineEvent::ExportProgress { completed, total } => completed < total,
        EngineEvent::ExportFinished { error, .. } => panic!("export ended before cancellation: {error:?}"),
        _ => false,
    });
    engine.send(EngineMsg::CancelExport);
    assert_eq!(finished(&engine, &path), (None, true));
    assert_eq!(std::fs::read(&path).unwrap(), old);
    let missing = dir.join("no-such-export-input.png").to_string_lossy().into_owned();
    let (broken, source) = patch(vec![lane(vec![clip(missing, 0.0, 0.1)])], "", false);
    export(&engine, broken, source, &path, false);
    let (error, cancelled) = finished(&engine, &path);
    assert!(!cancelled && error.is_some_and(|error| error.contains("no-such-export-input.png")));
    assert_eq!(std::fs::read(&path).unwrap(), old);
    assert!(std::fs::read_dir(&dir).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().contains(".vbash-export")));
}
