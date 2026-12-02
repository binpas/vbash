// SPDX-License-Identifier: GPL-3.0-only

//! Movie playback and recording on this machine's GStreamer. Needs the fixture
//! `build/test.mp4`:
//! `gst-launch-1.0 videotestsrc num-buffers=120 ! x264enc ! mp4mux ! filesink location=build/test.mp4`

use std::{path::PathBuf, process::Command, sync::Arc, time::{Duration, Instant}};

use vbash_core::patch::{Edit, Patch};
use vbash_engine::{registry::Registry, Engine, EngineEvent, EngineMsg, Format};

fn build_dir() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../build") }

fn movie_patch(path: &str) -> Patch {
    let registry = Registry::builtins();
    let mut patch = Patch::default();
    patch.apply(Edit::Add { kind: registry.get("movie").unwrap(), position: None }).unwrap();
    patch.apply(Edit::Add { kind: registry.get("output").unwrap(), position: None }).unwrap();
    let (movie, output) = (patch.modules[0].id, patch.modules[1].id);
    patch.apply(Edit::SetSetting { module: movie, key: "path".into(), value: path.into() }).unwrap();
    patch.apply(Edit::Connect { from: (movie, 0), to: (output, 0) }).unwrap();
    patch
}

#[test]
#[ignore = "needs build/test.mp4 and GStreamer plugins"]
fn movie_plays() {
    let fixture = build_dir().join("test.mp4");
    assert!(fixture.exists(), "missing {}", fixture.display());
    let engine = Engine::spawn(Format { width: 64, height: 36, fps: 30 }).unwrap();
    engine.send(EngineMsg::FullReadback(true));
    engine.send(EngineMsg::Load(Arc::new(movie_patch(fixture.to_str().unwrap()))));
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        assert!(Instant::now() < deadline, "no movie frame within 2 s");
        let bundle = engine.frames().recv_blocking().unwrap();
        for event in &bundle.events {
            if let EngineEvent::ModuleError { message, .. } = event { panic!("{message}"); }
        }
        if bundle.main.is_some_and(|main| main.pixels().any(|p| p.0[..3] != [0, 0, 0])) { break; }
    }
}

#[test]
#[ignore = "needs an H.264 encoder and gst-discoverer-1.0"]
fn recording_writes_h264() {
    let format = Format { width: 320, height: 180, fps: 30 };
    let path = build_dir().join("record-test.mp4");
    let _ = std::fs::remove_file(&path);
    let engine = Engine::spawn(format).unwrap();
    let registry = Registry::builtins();
    let mut patch = Patch::default();
    patch.apply(Edit::Add { kind: registry.get("ramps").unwrap(), position: None }).unwrap();
    patch.apply(Edit::Add { kind: registry.get("output").unwrap(), position: None }).unwrap();
    patch.apply(Edit::Connect { from: (patch.modules[0].id, 0), to: (patch.modules[1].id, 0) }).unwrap();
    engine.send(EngineMsg::Load(Arc::new(patch)));
    engine.send(EngineMsg::StartRecording(path.clone()));
    let started = Instant::now();
    let mut stopped = false;
    let mut result = None;
    while result.is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "the recording did not stop");
        if !stopped && started.elapsed() > Duration::from_secs(2) {
            engine.send(EngineMsg::StopRecording);
            stopped = true;
        }
        let bundle = engine.frames().recv_blocking().unwrap();
        for event in bundle.events {
            if let EngineEvent::RecordingStopped { error, .. } = event { result = Some(error); }
        }
    }
    assert_eq!(result, Some(None));
    let output = Command::new("gst-discoverer-1.0").arg(&path).output().expect("gst-discoverer-1.0");
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(report.contains("H.264"), "{report}");
    assert!(report.contains("Width: 320") && report.contains("Height: 180"), "{report}");
}
