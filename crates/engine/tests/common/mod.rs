// SPDX-License-Identifier: GPL-3.0-only

//! Helpers shared by the engine integration tests: starting an engine, waiting on its bundles with a deadline,
//! building patches by port name, and the media test fixtures.
#![allow(dead_code)]

use std::{
    ops::Deref,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use async_channel::TryRecvError;
use vbash_core::{
    patch::{Edit, ModuleId, Patch},
    timeline::Timeline,
};
use vbash_engine::{registry::Registry, Engine, EngineEvent, Format, FrameBundle, PortKey};

/// Held by every running engine of a test binary: two engines at once deadlock inside some GPU drivers.
static ENGINES: Mutex<()> = Mutex::new(());

/// An engine and the right to run it: the lock is released after the engine, which joins its thread when dropped.
pub struct Running {
    engine: Engine,
    _alone: MutexGuard<'static, ()>,
}

impl Deref for Running {
    type Target = Engine;
    fn deref(&self) -> &Engine { &self.engine }
}

/// Waits for every other engine of this process to be dropped, then starts one.
pub fn start(format: Format) -> Running {
    let alone = ENGINES.lock().unwrap_or_else(PoisonError::into_inner);
    Running { engine: Engine::spawn(format).expect("a GPU"), _alone: alone }
}

/// How long a test waits for something the engine does within a few frames.
pub const STALL: Duration = Duration::from_secs(5);

/// The next bundle, polled until `deadline`; fails the test on `EngineEvent::Fatal`, when the engine stops, or when
/// none arrives in time. The deadline holds even when the engine thread has stalled. A deadline that a healthy engine
/// can reach between two frames is not a stall: callers add `STALL` to theirs.
pub fn recv(engine: &Engine, deadline: Instant, what: &str) -> FrameBundle {
    loop {
        match engine.frames().try_recv() {
            Ok(bundle) => {
                for event in &bundle.events {
                    if let EngineEvent::Fatal(message) = event { panic!("the engine failed while waiting for {what}: {message}"); }
                }
                return bundle;
            }
            Err(TryRecvError::Empty) => {
                assert!(Instant::now() < deadline, "no frame bundle arrived while waiting for {what}");
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(TryRecvError::Closed) => panic!("the engine stopped while waiting for {what}"),
        }
    }
}

/// Waits up to `seconds` for a bundle that `ready` accepts, and returns when it came.
pub fn wait_until(engine: &Engine, seconds: u64, what: &str, mut ready: impl FnMut(&FrameBundle) -> bool) -> Instant {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    loop {
        let bundle = recv(engine, deadline + STALL, what);
        if ready(&bundle) { return Instant::now(); }
        assert!(Instant::now() < deadline, "{what} within {seconds} s");
    }
}

/// Reads bundles into `events` until `done` accepts the events so far and the newest bundle, within `seconds`.
pub fn collect_until(engine: &Engine, seconds: u64, what: &str, events: &mut Vec<EngineEvent>,
    mut done: impl FnMut(&[EngineEvent], &FrameBundle) -> bool)
{
    wait_until(engine, seconds, what, |bundle| {
        events.extend(bundle.events.iter().cloned());
        done(events, bundle)
    });
}

/// Reads bundles into `events` until `frames` more frames have rendered.
pub fn collect_frames(engine: &Engine, frames: u64, events: &mut Vec<EngineEvent>) {
    let mut start = None;
    collect_until(engine, 10, "the frames rendered", events, |_, bundle| bundle.stats.frame >= *start.get_or_insert(bundle.stats.frame) + frames);
}

/// Waits for a recording to start, stops it `hold` later, and returns the note of its `Recording` event once
/// `RecordingStopped` arrives. A recording that is cancelled or ends with an error fails the test.
pub fn record_until_stopped(engine: &Engine, hold: Duration, limit: Duration) -> Option<String> {
    let deadline = Instant::now() + limit;
    let (mut started, mut stopping, mut note) = (None::<Instant>, false, None);
    loop {
        for event in recv(engine, deadline + STALL, "the recording to stop").events {
            match event {
                EngineEvent::Recording { note: n, .. } => {
                    if n.is_some() { note = n; }
                    if !stopping { started.get_or_insert_with(Instant::now); }
                }
                EngineEvent::RecordingStopped { error, .. } => {
                    assert_eq!(error, None, "the recording ended with an error");
                    return note;
                }
                EngineEvent::RecordingCancelled => panic!("the recording was cancelled"),
                _ => (),
            }
        }
        if !stopping && started.is_some_and(|t| t.elapsed() > hold) {
            engine.send(vbash_engine::EngineMsg::StopRecording);
            stopping = true;
        }
        assert!(Instant::now() < deadline, "the recording did not stop");
    }
}

/// The value of the control output `key` in a bundle, or None when the bundle has none.
pub fn control(bundle: &FrameBundle, key: PortKey) -> Option<f32> {
    bundle.controls.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

/// The transport position in seconds of the Timeline `module`, or None while the bundle has none.
pub fn position(bundle: &FrameBundle, module: ModuleId) -> Option<f64> {
    bundle.media.iter().find(|(id, _)| *id == module).map(|(_, state)| state.position)
}

/// Waits up to 3 s for the control output `key` to pass `threshold`.
pub fn wait_for_control(engine: &Engine, key: PortKey, threshold: f32, what: &str) {
    wait_until(engine, 3, what, |bundle| control(bundle, key).is_some_and(|v| v > threshold));
}

/// The directory of generated fixtures. `make test-media` makes it; no default stands in for it, since a fixture
/// left by an earlier run would be tested against silently.
pub fn media_dir() -> PathBuf {
    std::env::var_os("VBASH_MEDIA_TEST_DIR").expect("Run through make test-media").into()
}

/// A directory of the test's own in the system temporary directory, removed when dropped.
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new(tag: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("vbash-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    pub fn path(&self) -> &Path { &self.0 }
}

impl Drop for Scratch {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
}

/// A 8×8 PNG of one colour in `dir`; returns its path.
pub fn still(dir: &Path, name: &str, rgba: [u8; 4]) -> String {
    let path = dir.join(name);
    image::RgbaImage::from_pixel(8, 8, image::Rgba(rgba)).save(&path).unwrap();
    path.to_str().unwrap().to_owned()
}

pub fn add(patch: &mut Patch, registry: &Registry, kind: &str) -> ModuleId {
    patch.apply(Edit::Add { kind: registry.get(kind).expect(kind), position: None }).unwrap();
    patch.modules.last().unwrap().id
}

pub fn set(patch: &mut Patch, module: ModuleId, param: &str, value: f32) {
    let slot = slot(patch, module, param);
    patch.apply(Edit::SetParam { module, slot, value }).unwrap();
}

/// The slot of the param `name`, for `EngineMsg::SetParam`.
pub fn slot(patch: &Patch, module: ModuleId, name: &str) -> u16 {
    patch.module(module).unwrap().def.slot_index(name).expect(name) as u16
}

pub fn setting(patch: &mut Patch, module: ModuleId, key: &str, value: impl Into<String>) {
    patch.apply(Edit::SetSetting { module, key: key.into(), value: value.into() }).unwrap();
}

pub fn connect(patch: &mut Patch, from: (ModuleId, &str), to: (ModuleId, &str)) {
    let out = patch.module(from.0).unwrap().def.output_index(from.1).expect(from.1) as u8;
    let input = patch.module(to.0).unwrap().def.input_jack_index(to.1).expect(to.1) as u8;
    patch.apply(Edit::Connect { from: (from.0, out), to: (to.0, input) }).unwrap();
}

/// The jack index of the input `name`, for `Edit::Disconnect`.
pub fn jack(patch: &Patch, module: ModuleId, name: &str) -> u8 {
    patch.module(module).unwrap().def.input_jack_index(name).expect(name) as u8
}

/// The control or image output `name` of `module`, as the bundle keys it.
pub fn output_key(patch: &Patch, module: ModuleId, name: &str) -> PortKey {
    (module, patch.module(module).unwrap().def.output_index(name).expect(name) as u8)
}

/// A Timeline playing `timeline` into an Output, picture and, with `audio`, sound. Returns the patch, the
/// Timeline and the Output.
pub fn timeline_patch(timeline: Timeline, audio: bool) -> (Patch, ModuleId, ModuleId) {
    let registry = Registry::builtins();
    let mut patch = Patch::default();
    let media = add(&mut patch, &registry, "timeline");
    let out = add(&mut patch, &registry, "output");
    setting(&mut patch, media, vbash_core::timeline::TIMELINE_KEY, timeline.to_setting());
    connect(&mut patch, (media, "out"), (out, "in"));
    if audio { connect(&mut patch, (media, "sound"), (out, "audio")); }
    (patch, media, out)
}

/// One Timeline clip playing `path` into the Output, picture and sound. Returns the patch, the Timeline and the Output.
pub fn media_patch(path: &str) -> (Patch, ModuleId, ModuleId) { timeline_patch(Timeline::single(path), true) }
