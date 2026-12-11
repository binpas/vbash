// SPDX-License-Identifier: GPL-3.0-only

//! The vbash video engine: renders a patch on its own wgpu device and thread,
//! and sends back preview images, the output images, and events.

mod blur;
mod frame;
pub mod glsl;
pub mod gst_runtime;
mod model;
pub mod gpu;
pub mod natives;
mod readback;
pub mod reader;
mod record;
pub mod registry;
pub mod shader;
pub mod text;
mod warp;

use std::{
    future::Future,
    path::PathBuf,
    pin::pin,
    sync::{mpsc, Arc},
    task::{Context, Poll, Wake, Waker},
    thread::JoinHandle,
    time::{Duration, Instant},
};

use vbash_core::patch::{ModuleId, Patch};

pub use natives::{audio::list_audio_inputs, media::list_cameras, midi::MidiEvent, osc::OscMessage};
pub use readback::{MAIN_PREVIEW, TILE};
pub use record::{recording_path, NO_ENCODER};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

impl Default for Format {
    fn default() -> Self { Self { width: 1920, height: 1080, fps: 60 } }
}

/// The tempo clock: `bpm` counting on from beat `beats_at_anchor` at `anchor`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tempo {
    pub bpm: f32,
    pub anchor: Instant,
    pub beats_at_anchor: f64,
}

impl Tempo {
    pub fn new(bpm: f32, now: Instant) -> Self { Self { bpm, anchor: now, beats_at_anchor: 0.0 } }

    /// Beats since beat 1 of bar 1; never runs backwards before `anchor`.
    pub fn beats(&self, at: Instant) -> f64 {
        self.beats_at_anchor + at.saturating_duration_since(self.anchor).as_secs_f64() * f64::from(self.bpm) / 60.0
    }

    /// The same beat position at `now`, counting at `bpm` from there.
    pub fn with_bpm(self, bpm: f32, now: Instant) -> Self { Self { bpm, anchor: now, beats_at_anchor: self.beats(now) } }

    /// When beat `beat` falls; the anchor for beats before it.
    pub fn instant_of(&self, beat: f64) -> Instant {
        self.anchor + Duration::from_secs_f64(((beat - self.beats_at_anchor) * 60.0 / f64::from(self.bpm)).max(0.0))
    }
}

/// A live command for a timeline transport or active pad; it does not change the saved patch.
#[derive(Clone, Copy, Debug)]
pub enum MediaAction {
    /// Jump to the loop start and play.
    Restart,
    SetPlaying(bool),
    /// Transport position in seconds.
    Seek(f64),
    /// Pause and show the requested position while dragging a playhead or stepping a frame.
    Scrub(f64),
}

/// The current Timeline transport. Times are in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaState {
    pub position: f64,
    pub duration: Option<f64>,
    /// The manual play state; the Play gate and Speed can still hold playback.
    pub playing: bool,
    pub loop_start: f64,
    /// None means the end of the timeline.
    pub loop_end: Option<f64>,
    /// Patched lanes have their own position; unpatched lanes share `position`.
    pub lane_positions: [Option<f64>; vbash_core::timeline::LANES],
}

pub enum EngineMsg {
    Load(Arc<Patch>),
    SetParam { module: ModuleId, slot: u16, value: f32 },
    Media { module: ModuleId, action: MediaAction },
    /// The tempo clock; the app owns it and resends it on every change.
    SetTempo(Tempo),
    SetFormat(Format),
    /// Read every Output module's full-resolution image back every frame.
    FullReadback(bool),
    /// Enable module faceplate and main pane previews independently (defaults: off and on).
    SetPreviews { modules: bool, main: bool },
    /// The audio input: a device name, empty for the default input, or "System output".
    SetAudioDevice(String),
    StartRecording(PathBuf),
    /// Rewinds file transports and starts recording when the first picture and sound are ready.
    StartRecordingFromStart(PathBuf),
    StopRecording,
    /// Export the main Output over the selected Timeline's full or loop range at a fixed frame rate.
    Export { path: PathBuf, timeline: ModuleId, loop_only: bool, format: Format },
    CancelExport,
    /// A MIDI message for MIDI modules.
    Midi(MidiEvent),
    /// An OSC message for OSC modules.
    Osc(OscMessage),
    Shutdown,
}

/// A module output.
pub type PortKey = (ModuleId, u8);

pub struct FrameBundle {
    /// BGRA bytes at the engine resolution by Output module, main first, while full readback is on;
    /// only the main one while recording. The main output is [`vbash_core::patch::PATCH`] without an Output module.
    pub outputs: Vec<(ModuleId, image::RgbaImage)>,
    /// BGRA bytes, 480×270.
    pub main_preview: Option<image::RgbaImage>,
    /// BGRA bytes, 160×90 each.
    pub previews: Vec<(PortKey, image::RgbaImage)>,
    /// Every control output's value this frame, for the panels' meters and jack lights.
    pub controls: Vec<(PortKey, f32)>,
    /// Current playheads and loop bounds for Timeline modules.
    pub media: Vec<(ModuleId, MediaState)>,
    pub stats: Stats,
    pub events: Vec<EngineEvent>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub fps: f32,
    pub frame_ms: f32,
    /// The engine frame the bundle's images were rendered at.
    pub frame: u64,
    /// The audio input's loudness (RMS) this frame, while it is open: something in the patch listens.
    pub input: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EngineEvent {
    ModuleError { module: ModuleId, message: String },
    ModuleOk { module: ModuleId },
    /// `note` says why the recording has no sound, when an Audio module is open but cannot be recorded.
    Recording { path: PathBuf, note: Option<String> },
    RecordingStopped { path: PathBuf, error: Option<String> },
    /// A file of a recording finished while the recording goes on in another file: the format changed, or a start
    /// replaced a running recording. `RecordingStopped` does not follow for this file.
    RecordingSplit { path: PathBuf, error: Option<String> },
    /// A recording from the start was stopped before any file was written.
    RecordingCancelled,
    ExportProgress { completed: u64, total: u64 },
    ExportFinished { path: PathBuf, error: Option<String>, cancelled: bool },
    Fatal(String),
}

pub struct Engine {
    tx: mpsc::Sender<EngineMsg>,
    frames: async_channel::Receiver<FrameBundle>,
    thread: Option<JoinHandle<()>>,
}

/// Polls a future to completion on this thread.
pub(crate) fn block_on<F: Future>(future: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) { self.0.unpark(); }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) { return output; }
        std::thread::park();
    }
}

impl Engine {
    pub fn spawn(format: Format) -> Result<Engine, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::all(),
            flags: wgpu::InstanceFlags::default(),
            backend_options: wgpu::BackendOptions::default(),
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
            display: None,
        });
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        })).map_err(|_| "No GPU adapter found".to_owned())?;
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("vbash engine"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
        })).map_err(|e| format!("Cannot open the GPU: {e}"))?;
        device.on_uncaptured_error(Arc::new(|error| eprintln!("vbash: GPU error: {error}")));
        let (tx, rx) = mpsc::channel();
        let (frames_tx, frames) = async_channel::bounded(2);
        let thread = std::thread::Builder::new().name("vbash-engine".into()).spawn(move || {
            let fatal = frames_tx.clone();
            // A cold plugin registry takes seconds to scan (much longer on Windows), so it happens here,
            // not before the window opens. File readers, cameras and recording need it; the rest runs without.
            if let Err(error) = gstreamer::init() {
                let _ = fatal.send_blocking(FrameBundle { outputs: Vec::new(), main_preview: None, previews: Vec::new(),
                    controls: Vec::new(), media: Vec::new(),
                    stats: Stats::default(), events: vec![EngineEvent::Fatal(format!("GStreamer: {error}"))] });
            }
            let run = std::panic::AssertUnwindSafe(move || frame::Renderer::new(gpu::Gpu::new(device, queue), format).run(rx, frames_tx));
            if let Err(panic) = std::panic::catch_unwind(run) {
                let reason = panic.downcast_ref::<&str>().map(|s| s.to_string())
                    .or_else(|| panic.downcast_ref::<String>().cloned()).unwrap_or_default();
                let _ = fatal.send_blocking(FrameBundle { outputs: Vec::new(), main_preview: None, previews: Vec::new(),
                    controls: Vec::new(), media: Vec::new(),
                    stats: Stats::default(), events: vec![EngineEvent::Fatal(format!("The engine stopped: {reason}"))] });
            }
        }).map_err(|e| e.to_string())?;
        Ok(Engine { tx, frames, thread: Some(thread) })
    }

    pub fn send(&self, msg: EngineMsg) { let _ = self.tx.send(msg); }

    pub fn frames(&self) -> async_channel::Receiver<FrameBundle> { self.frames.clone() }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.send(EngineMsg::Shutdown);
        if let Some(thread) = self.thread.take() { let _ = thread.join(); }
    }
}
