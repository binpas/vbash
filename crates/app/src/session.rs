// SPDX-License-Identifier: GPL-3.0-only

//! The app state without GPUI: the patch, the module registry, the engine,
//! the open file, MIDI learn, and the settings file.

use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use vbash_core::{
    def::{clip_key, Family, Native, PortKind, SettingKind, CLIPS},
    patch::{Change, Edit, MidiBinding, ModuleId, OscBinding, Patch, COLUMN_SLOT, MAX_MORPH, MORPH_SLOT, PATCH, PATCH_SLOTS, SCENES,
        TAP_SLOT, UNKNOWN},
    timeline::{Clip, Timeline, TimelineEdit, LOOP_KEY, TIMELINE_KEY},
    warp::WARP_KEY,
};
use vbash_engine::{registry::Registry, Engine, EngineEvent, EngineMsg, Format, MediaAction, MidiEvent, OscMessage, Tempo};

#[derive(Clone, Debug)]
pub enum Command {
    Edit(Edit),
    Media { module: ModuleId, action: MediaAction },
    MediaLoop { module: ModuleId, start: f64, end: Option<f64> },
    TimelineEdit { module: ModuleId, edit: TimelineEdit, lengths: Vec<(String, f64)> },
    InsertTimelineClips { module: ModuleId, lane: usize, start: f64, files: Vec<(String, f64)>, lengths: Vec<(String, f64)> },
    New,
    Open(PathBuf),
    Save,
    SaveAs(PathBuf),
    Export { path: PathBuf, timeline: ModuleId, loop_only: bool, format: Format },
    CancelExport,
    SetFormat(Format),
    /// The audio input every audio-reactive module hears.
    SetAudioDevice(String),
    ToggleOutput,
    /// Turns warp editing of an Output's window on or off; on opens the output windows.
    EditWarp(ModuleId),
    /// A tap of the tempo: two or more steady taps set the tempo, and each tap puts a beat on it.
    Tap,
    /// Starts bar 1 now.
    TempoSync,
    /// Launches clip 1 to 8 of a Clip Bank, restarting it if it plays already; 0 stops the bank.
    LaunchClip { module: ModuleId, clip: usize },
    /// Launches clip `k + 1` in every Clip Bank that has one.
    LaunchColumn(usize),
    /// Starts recording, optionally rewinding every Timeline to its loop-in point first, or stops recording.
    ToggleRecording { from_start: bool },
    LearnMode(bool),
    /// Switches the learn target's binding between absolute and relative.
    ToggleRelative,
    LearnTarget(ModuleId, u16),
    ClearBinding,
    /// A MIDI message: MIDI modules get every one; control changes also drive learn and bindings.
    Midi(MidiEvent),
    /// The next control change sets this MIDI module's CC and channel; again to cancel.
    LearnCc(ModuleId),
    /// An OSC message: OSC modules get every one; it also drives learn and OSC bindings.
    Osc(OscMessage),
    /// The UDP port OSC arrives on; 0 turns OSC input off.
    SetOscPort(u16),
    ModulesChanged(Vec<PathBuf>),
    /// Adds a random program of a family.
    AddProgram { family: Family, position: Option<[u16; 2]> },
    /// Swaps a program for the previous, next or a random one of its family: an index into `PROGRAM_ACTIONS`.
    Program { module: ModuleId, action: usize },
    /// A scene button: stores the scene while Store is on, else recalls it (0-based).
    Scene(usize),
    /// Turns Store on or off: the next scene button stores instead of recalling.
    ToggleSceneStore,
    /// Goes back one undo step: the patch before the last recorded edit.
    Undo,
    /// Applies again the step Undo went back from.
    Redo,
    /// Adds a copy of a module: its values and settings, without cables or bindings.
    Duplicate(ModuleId),
    /// Sets every knob and CV amount of a module back to its default.
    ResetModule(ModuleId),
    /// Empties the recent files.
    ClearRecent,
    /// Turns the daily check for a new release on or off.
    SetUpdateChecks(bool),
    /// A check for a new release ran at this time, in seconds since 1970.
    UpdateChecked(u64),
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Settings {
    width: Option<u32>,
    height: Option<u32>,
    fps: Option<u32>,
    last_patch: Option<PathBuf>,
    audio_device: Option<String>,
    osc_port: Option<u16>,
    /// The folder the last patch was opened from or saved to.
    patch_dir: Option<PathBuf>,
    /// The folder of the last file a module setting picked (movies, models).
    file_dir: Option<PathBuf>,
    /// Recent patch files, most recent first.
    recent: Vec<PathBuf>,
    /// Look for a new release once a day; on unless turned off.
    check_updates: Option<bool>,
    /// When the last check ran, in seconds since 1970.
    update_checked: Option<u64>,
}

pub const NO_GPU: &str = "No GPU adapter found";

/// The OSC port until the settings choose another: TouchOSC and most controllers send there.
pub const DEFAULT_OSC_PORT: u16 = 9000;

/// The amount a control output (audio, LFO) starts with on a CV jack: a quarter of the param's range.
const CONTROL_AMOUNT: f32 = 0.25;

/// How far one encoder tick turns a knob: 200 ticks sweep the whole range.
const RELATIVE_STEP: f32 = 1.0 / 200.0;

/// How far one encoder tick moves the morph time, in seconds.
const MORPH_STEP: f32 = 0.05;

/// The ticks of a relative encoder value: 1..63 turn up, 65..127 turn down by 128 − value.
fn relative_steps(value: u8) -> i32 { i32::from(value) - if value >= 64 { 128 } else { 0 } }

/// Where the packages put the examples, relative to the executable's folder: beside it (the Windows install and
/// zip, the Linux tarball), in the macOS app's Resources, in the AppImage's usr/share, or the repository's
/// examples beside `build/vbash`.
const EXAMPLES: [&str; 4] = ["examples", "../Resources/examples", "../share/vbash/examples", "../examples"];

/// The examples folder: the first of [`EXAMPLES`] that holds a patch.
fn find_examples() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    EXAMPLES.iter().map(|rel| dir.join(rel)).find(|candidate| {
        std::fs::read_dir(candidate).is_ok_and(|entries| {
            entries.flatten().any(|e| e.path().extension().is_some_and(|x| x == "vbash"))
        })
    }).and_then(|found| std::fs::canonicalize(found).ok())
}

pub struct Session {
    pub patch: Patch,
    pub registry: Registry,
    pub engine: Option<Engine>,
    pub path: Option<PathBuf>,
    /// The base of relative asset paths in the working patch and its undo history.
    asset_dir: Option<PathBuf>,
    pub modified: bool,
    /// The patch as it was last opened or saved: `modified` is whether the patch differs from it.
    saved: Patch,
    pub format: Format,
    /// The audio input: a device name, empty for the default input, or "System output".
    pub audio_device: String,
    /// The UDP port OSC arrives on; 0 is off.
    pub osc_port: u16,
    pub learning: bool,
    pub learn: Option<(ModuleId, u16)>,
    /// The last control change seen while learning: a repeat marks a relative encoder.
    learn_last: Option<(u8, u8, u8)>,
    /// Where relative encoders left each slot, in 0..1, so steps smaller than an integer slot add up.
    encoder_positions: HashMap<(ModuleId, u16), f32>,
    pub record: RecordState,
    pub export: Option<ExportState>,
    pub output_open: bool,
    pub status: String,
    /// The engine's latest error per module.
    pub module_errors: HashMap<ModuleId, String>,
    /// The user modules folder the watcher follows.
    pub modules_dir: PathBuf,
    settings_path: Option<PathBuf>,
    /// For random programs.
    rng: u64,
    /// The MIDI module whose CC the next control change sets.
    pub cc_learn: Option<ModuleId>,
    /// The scene recalled last, 0-based.
    pub scene: Option<usize>,
    /// The next scene button stores the current values.
    pub scene_store: bool,
    morph: Option<Morph>,
    /// The tempo clock the engine and the beat lamps follow.
    pub clock: Tempo,
    /// The recent tempo taps, oldest first.
    taps: Vec<Instant>,
    /// A quantized scene recall waiting for its beat or bar: the scene and when it lands.
    pub pending_scene: Option<(usize, Instant)>,
    /// The Output whose window shows the warp handles.
    pub warp_edit: Option<ModuleId>,
    /// Where the Open and Save As dialogs start: the last patch's folder.
    pub patch_dir: Option<PathBuf>,
    /// Where module file dialogs start: the last picked file's folder.
    pub file_dir: Option<PathBuf>,
    /// The bundled examples, for "Open examples…".
    pub examples_dir: Option<PathBuf>,
    /// The file name of the example the patch was opened from. Examples open as unsaved copies, so Save asks
    /// where to save instead of writing into the app (signed on macOS, read-only in the AppImage).
    pub example: Option<String>,
    /// Recent patch files, most recent first: at most [`MAX_RECENT`], each once.
    pub recent: Vec<PathBuf>,
    /// Look for a new release once a day, at startup.
    pub check_updates: bool,
    update_checked: u64,
    history: History,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportState {
    Starting,
    Rendering { completed: u64, total: u64 },
    Cancelling,
}

/// Where a recording is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordState {
    Idle,
    /// Asked for; the engine has not answered yet.
    Starting,
    Recording,
    /// Stop asked for; the engine is closing the file.
    Finishing,
}

impl RecordState {
    /// Starting or Recording: the Record control shows "Stop".
    pub fn active(self) -> bool { matches!(self, RecordState::Starting | RecordState::Recording) }

    /// Anything but Idle.
    pub fn busy(self) -> bool { self != RecordState::Idle }
}

/// The save picker filters for MP4; it can still return a name with a different suffix.
pub(crate) fn ensure_mp4(path: &mut PathBuf) -> bool {
    !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4")) && path.set_extension("mp4")
}

/// The save picker filters for patches; Save As appends the suffix to a name without it, keeping any other suffix.
pub(crate) fn ensure_vbash(path: &mut PathBuf) -> bool {
    let named = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("vbash"));
    if !named { *path = sibling(path, ".vbash"); }
    !named
}

/// A scene recall in progress: each knob goes from `from` to `to` over `seconds`.
struct Morph {
    targets: Vec<(ModuleId, u16, f32, f32)>,
    started: Instant,
    seconds: f32,
}

/// Undo steps kept.
const MAX_UNDO: usize = 100;

/// Recent files kept.
const MAX_RECENT: usize = 10;

/// How far a duplicate lands from its original, right and down.
const DUPLICATE_OFFSET: u16 = 24;

/// An undo or redo step: the patch it goes back to, and what the step did, for the Edit menu.
struct Step {
    label: String,
    patch: Patch,
}

/// Edits that make one undo step while they follow each other closely.
#[derive(Clone, Copy, PartialEq)]
enum Gesture {
    /// A knob drag or wheel spin: changes of one slot.
    Knob(ModuleId, u16),
    /// One panel drop, which pins every panel's position.
    Move,
    /// A drag of one Output's warp corners.
    Warp(ModuleId),
    /// The taps of the tempo: they join one step for as long as they average together.
    Tap,
}

impl Gesture {
    /// How soon the next edit must follow to join the step.
    fn window(self) -> Duration {
        match self {
            Gesture::Knob(..) | Gesture::Warp(_) => Duration::from_secs(1),
            Gesture::Tap => TAP_RESET,
            Gesture::Move => Duration::from_millis(100),
        }
    }
}

#[derive(Default)]
struct History {
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    /// The gesture that made the last undo step, and when it last changed the patch.
    gesture: Option<(Gesture, Instant)>,
}

/// What a clip launch does.
enum Launch {
    /// The bank switches clip: an undo step.
    Set(Edit),
    /// The clip plays already and starts over.
    Restart,
    /// The pad has no file; the message says so.
    Empty(String),
}

/// The clip a Clip Bank action launches: actions 0 to 7 are clips 1 to 8, the last stops.
fn launched_clip(action: usize) -> usize { if action < CLIPS { action + 1 } else { 0 } }

/// Taps further apart than this start a new count.
const TAP_RESET: Duration = Duration::from_secs(2);
/// The taps the tempo averages over.
const MAX_TAPS: usize = 5;
/// How late after a beat, in beats, a quantized recall still lands at once.
const QUANTIZE_SLACK: f64 = 0.0625;

/// Whether two patches are the same; module definitions compare by identity.
fn same(a: &Patch, b: &Patch) -> bool {
    let Patch { next_id, morph_seconds, bpm, quantize, cables, midi, osc, scenes, modules } = a;
    *next_id == b.next_id && *morph_seconds == b.morph_seconds && *bpm == b.bpm && *quantize == b.quantize && *cables == b.cables
        && *midi == b.midi && *osc == b.osc && *scenes == b.scenes && modules.len() == b.modules.len()
        && modules.iter().zip(&b.modules).all(|(m, n)| {
            let vbash_core::patch::Module { id, kind, def, values, settings, position, collapsed } = m;
            *id == n.id && *kind == n.kind && Arc::ptr_eq(def, &n.def) && *values == n.values
                && *settings == n.settings && *position == n.position && *collapsed == n.collapsed
        })
}

/// The label of a move step: the panel that moved, or "Move modules" when a drop pinned several.
fn move_label(before: &Patch, after: &Patch) -> String {
    let mut moved = after.modules.iter().filter(|m| before.module(m.id).is_none_or(|b| b.position != m.position));
    match (moved.next(), moved.next()) {
        (Some(m), None) => format!("Move {}", m.def.name),
        _ => "Move modules".into(),
    }
}

/// Resolves file settings (including paths inside Timeline settings) without changing the live patch.
fn resolve_files(patch: &mut Patch, base: &Path) {
    let resolve = |file: &str| {
        let path = Path::new(file);
        (!file.is_empty() && path.is_relative()).then(|| base.join(path).to_string_lossy().into_owned())
    };
    for module in &mut patch.modules {
        for spec in &module.def.settings {
            let Some(value) = module.settings.get_mut(&spec.key).filter(|s| !s.is_empty()) else { continue };
            match &spec.kind {
                SettingKind::File { .. } => {
                    if let Some(path) = resolve(value) { *value = path; }
                }
                SettingKind::Timeline => {
                    let mut timeline = Timeline::parse(value);
                    let mut changed = false;
                    for clip in timeline.lanes.iter_mut().flat_map(|lane| &mut lane.clips) {
                        if let Some(path) = resolve(&clip.path) {
                            clip.path = path;
                            changed = true;
                        }
                    }
                    if changed { *value = timeline.to_setting(); }
                }
                _ => (),
            }
        }
    }
}

/// The gesture an edit continues, if any.
fn gesture(edit: &Edit) -> Option<Gesture> {
    match *edit {
        Edit::SetParam { module, slot, .. } => Some(Gesture::Knob(module, slot)),
        Edit::SetMorph(_) => Some(Gesture::Knob(PATCH, MORPH_SLOT)),
        // Wheel spins and taps of the tempo join one step.
        Edit::SetTempo(_) => Some(Gesture::Knob(PATCH, TAP_SLOT)),
        Edit::SetSetting { module, ref key, .. } if key == WARP_KEY => Some(Gesture::Warp(module)),
        Edit::Arrange(..) => Some(Gesture::Move),
        _ => None,
    }
}

impl Session {
    pub fn new(settings_path: Option<PathBuf>, modules_dir: PathBuf, engine: Option<Engine>) -> Session {
        let text = settings_path.as_ref().and_then(|p| std::fs::read_to_string(p).ok());
        let (settings, unreadable) = match text.as_deref().map(serde_json::from_str::<Settings>) {
            Some(Ok(settings)) => (settings, None),
            Some(Err(error)) => (Settings::default(), Some(error)),
            None => (Settings::default(), None),
        };
        let defaults = Format::default();
        let format = Format {
            width: settings.width.unwrap_or(defaults.width),
            height: settings.height.unwrap_or(defaults.height),
            fps: settings.fps.unwrap_or(defaults.fps),
        };
        let audio_device = settings.audio_device.unwrap_or_else(|| vbash_engine::natives::audio::SYSTEM_OUTPUT.to_owned());
        let osc_port = settings.osc_port.unwrap_or(DEFAULT_OSC_PORT);
        let status = if engine.is_none() { NO_GPU.to_owned() } else { String::new() };
        let patch_dir = settings.patch_dir.or_else(|| settings.last_patch.as_deref().and_then(Path::parent).map(Path::to_path_buf));
        let mut session = Session { patch: Patch::default(), registry: Registry::load(&modules_dir), engine, path: None, asset_dir: None,
            modified: false, format, audio_device, osc_port, learning: false, learn: None, learn_last: None,
            encoder_positions: HashMap::new(),
            record: RecordState::Idle, export: None, output_open: false, status, module_errors: HashMap::new(),
            modules_dir, settings_path,
            rng: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) | 1,
            cc_learn: None, scene: None, scene_store: false, morph: None, patch_dir, file_dir: settings.file_dir,
            clock: Tempo::new(vbash_core::patch::DEFAULT_BPM, Instant::now()), taps: Vec::new(), pending_scene: None,
            warp_edit: None,
            examples_dir: find_examples(), example: None,
            recent: settings.recent.into_iter().filter(|p| p.exists()).take(MAX_RECENT).collect(),
            check_updates: settings.check_updates.unwrap_or(true), update_checked: settings.update_checked.unwrap_or(0),
            history: History::default(), saved: Patch::default() };
        if let (Some(error), Some(path)) = (unreadable, session.settings_path.as_deref()) { session.status = keep_unreadable_settings(path, &error); }
        session.send(EngineMsg::SetFormat(format));
        session.send(EngineMsg::SetAudioDevice(session.audio_device.clone()));
        if let Some(path) = settings.last_patch.filter(|p| p.exists()) {
            if let Err(error) = session.open(&path) { session.status = error; }
        }
        session.load();
        session.clock = Tempo::new(session.patch.bpm, Instant::now());
        session.send(EngineMsg::SetTempo(session.clock));
        session
    }

    fn send(&self, msg: EngineMsg) {
        if let Some(engine) = &self.engine { engine.send(msg); }
    }

    fn load(&self) {
        if self.engine.is_none() { return; }
        let mut patch = self.patch.clone();
        if let Some(base) = self.asset_dir.as_deref() { resolve_files(&mut patch, base); }
        self.send(EngineMsg::Load(Arc::new(patch)));
    }

    pub(crate) fn asset_dir(&self) -> Option<&Path> { self.asset_dir.as_deref() }

    fn timeline(&self, module: ModuleId) -> Result<&str, String> {
        self.patch.module(module).filter(|m| m.def.native() == Some(Native::Timeline))
            .map(|m| m.setting(TIMELINE_KEY)).ok_or_else(|| UNKNOWN.into())
    }

    pub(crate) fn export_blocker(&self) -> Option<&'static str> {
        if self.engine.is_none() { return Some(NO_GPU); }
        if self.record.busy() { return Some("Stop recording and wait for it to finish before exporting"); }
        if self.export.is_some() { return Some("An export is already running"); }
        if !self.patch.modules.iter().any(|m| m.def.native() == Some(Native::Output)) {
            return Some("Add an Output module before exporting");
        }
        None
    }

    pub(crate) fn check_export(&self, timeline: ModuleId) -> Result<(), &'static str> {
        if let Some(message) = self.export_blocker() { return Err(message); }
        let setting = self.timeline(timeline).map_err(|_| "Choose a Timeline module to export")?;
        let parsed = Timeline::try_parse(setting).map_err(|_| "The timeline cannot be read")?;
        if parsed.clips().next().is_none() { return Err("Choose a Timeline with at least one clip"); }
        Ok(())
    }

    /// The unresolved source lengths needed to append to one lane, with paths suitable for probing.
    pub(crate) fn timeline_sources(&self, module: ModuleId, lane: usize) -> Result<Vec<(String, PathBuf)>, String> {
        let timeline = Timeline::try_parse(self.timeline(module)?)?;
        let mut sources = Vec::new();
        for clip in timeline.lanes.get(lane).into_iter().flat_map(|lane| &lane.clips) {
            if clip.end_at(self.patch.bpm).is_some() || sources.iter().any(|(key, _)| *key == clip.path) { continue; }
            let path = Path::new(&clip.path);
            let resolved = self.asset_dir.as_deref().filter(|_| path.is_relative())
                .map_or_else(|| path.to_owned(), |base| base.join(path));
            sources.push((clip.path.clone(), resolved));
        }
        Ok(sources)
    }

    fn change_timeline(&mut self, module: ModuleId, timeline: Timeline, label: &str, now: Instant) -> Result<(), String> {
        let value = timeline.to_setting();
        self.record(label.into(), None, now, |s| s.edit(Edit::SetSetting { module, key: TIMELINE_KEY.into(), value }, now))
    }

    pub fn apply(&mut self, cmd: Command) -> Result<(), String> { self.apply_at(cmd, Instant::now()) }

    /// [`Session::apply`] at `now`, which decides whether knob changes join the last undo step.
    fn apply_at(&mut self, cmd: Command, now: Instant) -> Result<(), String> {
        match cmd {
            Command::Edit(edit) => {
                let file_dir = self.file_setting_dir(&edit);
                let gesture = gesture(&edit);
                // A knob drag's later changes join its step and need no label.
                let label = if self.continues(gesture, now) { String::new() } else { self.edit_label(&edit) };
                self.record(label, gesture, now, |s| s.edit(edit, now))?;
                if let Some(dir) = file_dir {
                    self.file_dir = Some(dir);
                    self.save_settings();
                }
            }
            Command::Media { module, action } => self.send(EngineMsg::Media { module, action }),
            Command::MediaLoop { module, start, end } => {
                let timeline = self.patch.module(module).filter(|m| m.def.native() == Some(Native::Timeline)).ok_or(UNKNOWN)?;
                if !start.is_finite() || start < 0.0 || end.is_some_and(|end| !end.is_finite() || end <= start) {
                    return Err("Loop Out must be after Loop In".into());
                }
                let value = match end {
                    Some(end) => format!("{start},{end}"),
                    None if start > 0.0 => format!("{start},"),
                    None => String::new(),
                };
                if value != timeline.setting(LOOP_KEY) {
                    return self.apply_at(Command::Edit(Edit::SetSetting { module, key: LOOP_KEY.into(), value }), now);
                }
            }
            Command::TimelineEdit { module, edit, lengths } => {
                let setting = self.timeline(module)?;
                let mut timeline = Timeline::try_parse(setting)?;
                let label = edit.label();
                edit.apply_with_lengths(&mut timeline, self.patch.bpm, &lengths)?;
                self.change_timeline(module, timeline, label, now)?;
            }
            Command::InsertTimelineClips { module, lane, start, files, lengths } => {
                let mut timeline = Timeline::try_parse(self.timeline(module)?)?;
                timeline.resolve_lengths(lane, &lengths, self.patch.bpm)?;
                let mut position = start;
                for (path, length) in &files {
                    let clip = Clip { start: position, length: Some(*length), ..Clip::new(path.clone()) };
                    TimelineEdit::Insert { lane, clip }.apply(&mut timeline, self.patch.bpm)?;
                    position += length;
                }
                self.change_timeline(module, timeline, if files.len() == 1 { "Insert clip" } else { "Insert clips" }, now)?;
                if let Some(dir) = files.last().and_then(|(path, _)| file_parent(path)) {
                    self.file_dir = Some(dir);
                    self.save_settings();
                }
            }
            Command::New => {
                self.patch = Patch::default();
                self.path = None;
                self.asset_dir = None;
                self.example = None;
                self.reset_document();
                self.load();
                self.retempo(now);
            }
            Command::Open(path) => {
                let absolute = self.open(&path)?;
                if self.example.is_none() { self.remember(absolute); }
                self.load();
                self.retempo(now);
                self.save_settings();
            }
            Command::Save => {
                let path = self.path.clone().ok_or("Choose a file with Save As")?;
                self.write(&path)?;
            }
            Command::SaveAs(mut path) => {
                ensure_vbash(&mut path);
                self.write(&path)?;
                self.remember(path.clone());
                self.path = Some(path);
                self.example = None;
                self.patch_dir = self.path.as_deref().and_then(Path::parent).map(Path::to_path_buf);
                self.save_settings();
            }
            Command::Export { mut path, timeline, loop_only, format } => {
                self.check_export(timeline)?;
                ensure_mp4(&mut path);
                self.status.clear();
                self.export = Some(ExportState::Starting);
                self.send(EngineMsg::Export { path, timeline, loop_only, format });
            }
            Command::CancelExport => {
                if matches!(self.export, Some(ExportState::Starting | ExportState::Rendering { .. })) {
                    self.export = Some(ExportState::Cancelling);
                    self.send(EngineMsg::CancelExport);
                }
            }
            Command::SetFormat(format) => {
                self.format = format;
                self.send(EngineMsg::SetFormat(format));
                self.save_settings();
            }
            Command::SetAudioDevice(device) => {
                self.send(EngineMsg::SetAudioDevice(device.clone()));
                self.audio_device = device;
                self.save_settings();
            }
            Command::SetOscPort(port) => {
                self.osc_port = port;
                self.save_settings();
            }
            Command::ToggleOutput => {
                self.output_open = !self.output_open;
                self.send(EngineMsg::FullReadback(self.output_open));
                if !self.output_open { self.warp_edit = None; }
            }
            Command::EditWarp(module) => {
                self.warp_edit = if self.warp_edit == Some(module) { None } else { Some(module) };
                if self.warp_edit.is_some() && !self.output_open { self.apply_at(Command::ToggleOutput, now)?; }
            }
            Command::Tap => self.tap(now)?,
            Command::TempoSync => {
                self.clock = Tempo::new(self.patch.bpm, now);
                self.send(EngineMsg::SetTempo(self.clock));
            }
            Command::LaunchClip { module, clip } => match self.launch(module, clip).ok_or(UNKNOWN)? {
                Launch::Empty(message) => self.status = message,
                Launch::Restart => self.send(EngineMsg::Media { module, action: MediaAction::Restart }),
                Launch::Set(edit) => {
                    let label = if clip == 0 { "Stop clips".to_owned() } else { format!("Launch clip {clip}") };
                    self.record(label, None, now, |s| s.edit(edit, now))?;
                }
            },
            Command::LaunchColumn(k) => {
                let banks: Vec<ModuleId> = self.patch.modules.iter().filter(|m| m.def.native() == Some(Native::ClipBank))
                    .map(|m| m.id).collect();
                let (mut edits, mut restarts) = (Vec::new(), Vec::new());
                // Banks without a clip in the column keep playing.
                for module in banks {
                    match self.launch(module, k + 1) {
                        Some(Launch::Set(edit)) => edits.push(edit),
                        Some(Launch::Restart) => restarts.push(module),
                        Some(Launch::Empty(_)) | None => (),
                    }
                }
                if !edits.is_empty() {
                    self.record(format!("Launch column {}", k + 1), None, now, |s| edits.into_iter().try_for_each(|e| s.edit(e, now)))?;
                }
                for module in restarts { self.send(EngineMsg::Media { module, action: MediaAction::Restart }); }
            }
            Command::ToggleRecording { from_start } => {
                if self.engine.is_none() { return Err(NO_GPU.into()); }
                self.toggle_recording(from_start)?;
            }
            Command::LearnMode(on) => {
                self.learning = on;
                self.learn_last = None;
                if !on { self.learn = None; }
            }
            Command::ToggleRelative => {
                let binding = self.learn.and_then(|(module, slot)| self.patch.binding(module, slot).copied());
                if let Some(binding) = binding {
                    let binding = MidiBinding { relative: !binding.relative, ..binding };
                    self.record("Change binding".into(), None, now, |s| s.edit(Edit::Bind(binding), now))?;
                }
            }
            Command::LearnTarget(module, slot) => {
                if self.learning {
                    self.learn = Some((module, slot));
                    self.learn_last = None;
                }
            }
            Command::ClearBinding => {
                if let Some((module, slot)) = self.learn {
                    self.record("Unbind".into(), None, now, |s| s.edit(Edit::Unbind { module, slot }, now))?;
                }
            }
            Command::Midi(event) => {
                self.send(EngineMsg::Midi(event));
                if !event.is_cc() { return Ok(()); }
                match self.cc_learn.take() {
                    Some(module) => {
                        let slots = self.patch.module(module).map(|m| (m.def.slot_index("cc"), m.def.slot_index("channel")));
                        if let Some((Some(cc), Some(channel))) = slots {
                            self.record("Learn CC".into(), None, now, |s| {
                                s.edit(Edit::SetParam { module, slot: cc as u16, value: f32::from(event.data1) }, now)?;
                                s.edit(Edit::SetParam { module, slot: channel as u16, value: f32::from(event.channel + 1) }, now)
                            })?;
                            self.status = format!("MIDI: CC{} on channel {}", event.data1, event.channel + 1);
                        }
                    }
                    None => self.midi(event.channel, event.data1, event.data2, now)?,
                }
            }
            Command::LearnCc(module) => self.cc_learn = if self.cc_learn == Some(module) { None } else { Some(module) },
            Command::Osc(message) => self.osc(message, now)?,
            Command::ModulesChanged(paths) => {
                for path in paths {
                    match self.registry.reload_file(&path) {
                        Some(def) => {
                            self.status = format!("Reloaded {}", def.name);
                            self.patch.redefine(def.clone());
                            for step in self.history.undo.iter_mut().chain(self.history.redo.iter_mut()) { step.patch.redefine(def.clone()); }
                            self.saved.redefine(def.clone());
                            // The slot indices of a morph in progress belong to the old definition.
                            if let Some(morph) = &mut self.morph {
                                morph.targets.retain(|t| self.patch.module(t.0).is_none_or(|m| m.kind != def.id));
                            }
                        }
                        None => {
                            let error = self.registry.entries.values().find(|e| e.file.as_deref() == Some(path.as_path()))
                                .and_then(|e| e.error.clone());
                            if let Some(error) = error { self.status = error; }
                        }
                    }
                }
                self.load();
            }
            Command::AddProgram { family, position } => {
                let programs = self.registry.family(family);
                if programs.is_empty() { return Err(format!("No {} programs", family.label())); }
                let kind = programs[self.random(programs.len())].clone();
                let label = format!("Add {}", kind.name);
                self.record(label, None, now, |s| s.edit(Edit::Add { kind, position }, now))?;
            }
            Command::Program { module, action } => self.record("Change program".into(), None, now, |s| s.program(module, action, now))?,
            Command::Scene(k) if self.scene_store => {
                self.scene_store = false;
                self.record(format!("Store scene {}", k + 1), None, now, |s| s.edit(Edit::StoreScene(k), now))?;
                self.scene = Some(k);
                self.status = format!("Stored scene {}", k + 1);
            }
            Command::Scene(k) => self.request_scene(k, now)?,
            Command::ToggleSceneStore => self.scene_store = !self.scene_store,
            Command::Undo => {
                if let Some(step) = self.history.undo.pop_back() {
                    let patch = std::mem::replace(&mut self.patch, step.patch);
                    self.history.redo.push(Step { label: step.label, patch });
                    self.restored(now);
                }
            }
            Command::Redo => {
                if let Some(step) = self.history.redo.pop() {
                    let patch = std::mem::replace(&mut self.patch, step.patch);
                    self.history.undo.push_back(Step { label: step.label, patch });
                    self.restored(now);
                }
            }
            Command::Duplicate(id) => {
                let m = self.patch.module(id).ok_or(UNKNOWN)?;
                let label = format!("Duplicate {}", m.def.name);
                let (def, values, settings) = (m.def.clone(), m.values.clone(), m.settings.clone());
                let position = m.position.map(|[x, y]| [x.saturating_add(DUPLICATE_OFFSET), y.saturating_add(DUPLICATE_OFFSET)]);
                self.record(label, None, now, |s| {
                    let copy = s.patch.add_module(def, position)?;
                    let m = s.patch.modules.iter_mut().find(|m| m.id == copy).expect("the copy was just added");
                    m.values = values;
                    m.settings = settings;
                    s.modified = true;
                    s.load();
                    Ok(())
                })?;
            }
            Command::ResetModule(id) => {
                let label = format!("Reset {}", self.patch.module(id).ok_or(UNKNOWN)?.def.name);
                self.record(label, None, now, |s| {
                    let m = s.patch.modules.iter_mut().find(|m| m.id == id).ok_or(UNKNOWN)?;
                    m.values = m.def.default_values();
                    s.modified = true;
                    s.load();
                    Ok(())
                })?;
            }
            Command::ClearRecent => {
                self.recent.clear();
                self.save_settings();
            }
            Command::SetUpdateChecks(on) => {
                self.check_updates = on;
                self.save_settings();
            }
            Command::UpdateChecked(at) => {
                self.update_checked = at;
                self.save_settings();
            }
        }
        self.drop_stale_references();
        Ok(())
    }

    /// What Undo would undo, as menu text: "Add Ramps" for "Undo Add Ramps"; `None` when there is nothing to undo.
    pub fn undo_label(&self) -> Option<String> { self.history.undo.back().map(|step| step.label.clone()) }

    /// What Redo would redo, as menu text; `None` when there is nothing to redo.
    pub fn redo_label(&self) -> Option<String> { self.history.redo.last().map(|step| step.label.clone()) }

    /// Runs a user edit as an undo step labelled `label`. An edit that leaves the patch as it was records nothing;
    /// one that continues the last step's `gesture` within its window joins that step. A new step clears redo.
    fn record(&mut self, label: String, gesture: Option<Gesture>, now: Instant,
        change: impl FnOnce(&mut Session) -> Result<(), String>) -> Result<(), String> {
        if self.continues(gesture, now) {
            change(self)?;
            self.history.gesture = gesture.map(|g| (g, now));
            if gesture == Some(Gesture::Move) && let Some(step) = self.history.undo.back_mut() {
                step.label = move_label(&step.patch, &self.patch);
            }
            return Ok(());
        }
        let (before, was_modified) = (self.patch.clone(), self.modified);
        if let Err(error) = change(self) {
            // A change that stopped halfway leaves nothing behind.
            if !same(&before, &self.patch) {
                self.patch = before;
                self.load();
            }
            self.modified = was_modified;
            return Err(error);
        }
        if same(&before, &self.patch) {
            self.modified = was_modified;
            return Ok(());
        }
        self.history.undo.push_back(Step { label, patch: before });
        if self.history.undo.len() > MAX_UNDO { self.history.undo.pop_front(); }
        self.history.redo.clear();
        self.history.gesture = gesture.map(|g| (g, now));
        Ok(())
    }

    /// Whether an edit of `gesture` at `now` joins the last undo step.
    fn continues(&self, gesture: Option<Gesture>, now: Instant) -> bool {
        let Some(gesture) = gesture else { return false };
        !self.history.undo.is_empty() && self.history.gesture
            .is_some_and(|(last, at)| last == gesture && now.saturating_duration_since(at) <= last.window())
    }

    /// After Undo or Redo swapped the patch in.
    fn restored(&mut self, now: Instant) {
        self.history.gesture = None;
        self.morph = None;
        self.pending_scene = None;
        self.modified = !same(&self.patch, &self.saved);
        self.load();
        self.retempo(now);
    }

    /// What an edit does, for its undo step.
    fn edit_label(&self, edit: &Edit) -> String {
        let name = |id: ModuleId| self.patch.module(id).map_or_else(|| "module".to_owned(), |m| m.def.name.clone());
        match edit {
            Edit::Add { kind, .. } => format!("Add {}", kind.name),
            Edit::Remove(id) => format!("Delete {}", name(*id)),
            Edit::Arrange(id, _) => format!("Move {}", name(*id)),
            Edit::Collapse(id, true) => format!("Collapse {}", name(*id)),
            Edit::Collapse(id, false) => format!("Expand {}", name(*id)),
            Edit::Connect { .. } => "Connect cable".into(),
            Edit::Disconnect(_) => "Disconnect cable".into(),
            Edit::SetParam { module, slot, .. } => {
                match self.patch.module(*module).and_then(|m| m.def.slot_param(usize::from(*slot))) {
                    Some((param, false)) => format!("Change {}", param.label),
                    Some((param, true)) => format!("Change {} amount", param.label),
                    None => "Change value".into(),
                }
            }
            Edit::SetSetting { module, key, .. } => {
                match self.patch.module(*module).and_then(|m| m.def.settings.iter().find(|s| s.key == *key)) {
                    Some(setting) => format!("Change {}", setting.label),
                    None => "Change setting".into(),
                }
            }
            Edit::Bind(_) | Edit::BindOsc(_) => "Bind".into(),
            Edit::Unbind { .. } => "Unbind".into(),
            Edit::Swap { .. } => "Change program".into(),
            Edit::StoreScene(k) => format!("Store scene {}", k + 1),
            Edit::SetMorph(_) => "Change morph time".into(),
            Edit::SetTempo(_) => "Change tempo".into(),
            Edit::SetQuantize(_) => "Change scene quantize".into(),
        }
    }

    /// Puts `path` first in the recent files.
    fn remember(&mut self, path: PathBuf) {
        self.recent.retain(|p| *p != path);
        self.recent.insert(0, path);
        self.recent.truncate(MAX_RECENT);
    }

    fn edit(&mut self, edit: Edit, now: Instant) -> Result<(), String> {
        let gentle = match &edit { Edit::Connect { from, to } => self.untouched_control_amount(*from, *to), _ => None };
        let swapped = match &edit { Edit::Swap { module, .. } => Some(*module), _ => None };
        match self.patch.apply(edit)? {
            Change::Structure => self.load(),
            Change::Param { module, slot, value } => self.send(EngineMsg::SetParam { module, slot, value }),
            Change::Meta => (),
            Change::Tempo => self.retempo(now),
        }
        self.modified = true;
        // The slot indices of a morph in progress belong to the program that was swapped out.
        if let (Some(module), Some(morph)) = (swapped, &mut self.morph) { morph.targets.retain(|t| t.0 != module); }
        if let Some((module, slot)) = gentle { self.edit(Edit::SetParam { module, slot, value: CONTROL_AMOUNT }, now)?; }
        Ok(())
    }

    /// The amount slot of the CV jack `to`, when a control output patches into
    /// it and the amount is still at its default.
    fn untouched_control_amount(&self, from: (ModuleId, u8), to: (ModuleId, u8)) -> Option<(ModuleId, u16)> {
        if self.patch.output_kind(from) != Some(PortKind::Control) { return None; }
        let module = self.patch.module(to.0)?;
        let def = &module.def;
        let (param, _) = def.cv_params().nth(usize::from(to.1).checked_sub(def.inputs.len())?)?;
        let slot = def.amount_slot(param)?;
        (module.values[slot] == def.slot_spec(slot).default).then_some((to.0, slot as u16))
    }

    /// A random index below `n`.
    fn random(&mut self, n: usize) -> usize {
        // xorshift64
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng % n as u64) as usize
    }

    /// Swaps a program: action 0 the previous of its family, 1 the next, 2 a random other one.
    fn program(&mut self, module: ModuleId, action: usize, now: Instant) -> Result<(), String> {
        let Some(family) = self.patch.module(module).and_then(|m| m.def.family) else { return Ok(()) };
        let programs = self.registry.family(family);
        let kind = &self.patch.module(module).expect("module exists").kind;
        let current = programs.iter().position(|d| d.id == *kind);
        let n = programs.len();
        let index = match (action, current) {
            (_, _) if n == 0 => return Ok(()),
            (0, Some(i)) => (i + n - 1) % n,
            (1, Some(i)) => (i + 1) % n,
            (2, Some(i)) if n > 1 => (i + 1 + self.random(n - 1)) % n,
            (_, Some(i)) => i,
            (_, None) => 0,
        };
        let kind = programs[index].clone();
        self.status = format!("{}: {}", family.label(), kind.name);
        self.edit(Edit::Swap { module, kind }, now)
    }

    /// Recalls scene `k`: knobs jump there, or morph there over the patch's morph time from `now`.
    pub fn recall_scene(&mut self, k: usize, now: Instant) -> Result<(), String> {
        if self.patch.scenes.get(k).is_none_or(Option::is_none) { return Err(format!("Scene {} is empty", k + 1)); }
        self.scene = Some(k);
        let targets: Vec<_> = self.patch.scene_targets(k).into_iter().filter_map(|(module, slot, to)| {
            let from = *self.patch.module(module)?.values.get(usize::from(slot))?;
            (from != to).then_some((module, slot, from, to))
        }).collect();
        let seconds = self.patch.morph_seconds;
        self.morph = Some(Morph { targets, started: now, seconds });
        if seconds <= 0.0 { self.tick(now); }
        Ok(())
    }

    /// Keeps the beat where it is and counts on at the patch's tempo; the engine follows.
    fn retempo(&mut self, now: Instant) {
        self.clock = self.clock.with_bpm(self.patch.bpm, now);
        self.send(EngineMsg::SetTempo(self.clock));
    }

    /// A tempo tap at `now`: steady taps set the tempo from their average spacing, and every tap moves the
    /// nearest beat onto itself.
    fn tap(&mut self, now: Instant) -> Result<(), String> {
        if self.taps.last().is_some_and(|&last| now.saturating_duration_since(last) > TAP_RESET) { self.taps.clear(); }
        self.taps.push(now);
        if self.taps.len() > MAX_TAPS { self.taps.remove(0); }
        let snapped = self.clock.beats(now).round();
        if let [first, .., last] = self.taps[..] {
            let beat = last.saturating_duration_since(first).as_secs_f64() / (self.taps.len() - 1) as f64;
            let bpm = (60.0 / beat) as f32;
            self.record("Change tempo".into(), Some(Gesture::Tap), now, |s| s.edit(Edit::SetTempo(bpm), now))?;
        }
        self.clock = Tempo { bpm: self.patch.bpm, anchor: now, beats_at_anchor: snapped };
        self.send(EngineMsg::SetTempo(self.clock));
        Ok(())
    }

    /// A scene button: recalls scene `k` at once, or on the next beat or bar while the patch quantizes recalls.
    pub fn request_scene(&mut self, k: usize, now: Instant) -> Result<(), String> {
        if self.patch.scenes.get(k).is_none_or(Option::is_none) { return Err(format!("Scene {} is empty", k + 1)); }
        self.pending_scene = None;
        let Some(unit) = self.patch.quantize.beats() else { return self.recall_scene(k, now) };
        let beats = self.clock.beats(now);
        // A press just after the beat counts as on it.
        if (beats / unit).fract() * unit < QUANTIZE_SLACK { return self.recall_scene(k, now); }
        self.pending_scene = Some((k, self.clock.instant_of(((beats / unit).floor() + 1.0) * unit)));
        self.status = format!("Scene {} on the next {}", k + 1, self.patch.quantize.id());
        Ok(())
    }

    /// What launching `clip` (0 stops) does to a Clip Bank; `None` for anything else.
    fn launch(&self, module: ModuleId, clip: usize) -> Option<Launch> {
        let m = self.patch.module(module).filter(|m| m.def.native() == Some(Native::ClipBank))?;
        let slot = m.def.slot_index("clip")?;
        if clip > 0 && m.setting(&clip_key(clip - 1)).is_empty() {
            return Some(Launch::Empty(format!("Clip {clip} of {} is empty", m.def.name)));
        }
        if clip > 0 && m.values[slot] == clip as f32 { return Some(Launch::Restart); }
        Some(Launch::Set(Edit::SetParam { module, slot: slot as u16, value: clip as f32 }))
    }

    /// Lands a due quantized recall and moves a running morph to `now`; the frame loop calls it.
    pub fn tick(&mut self, now: Instant) {
        if let Some((k, at)) = self.pending_scene && now >= at {
            self.pending_scene = None;
            // The morph starts on the beat, not on the late frame.
            let _ = self.recall_scene(k, at);
        }
        let Some(morph) = &self.morph else { return };
        let t = if morph.seconds <= 0.0 { 1.0 } else { (now.saturating_duration_since(morph.started).as_secs_f32() / morph.seconds).min(1.0) };
        let values: Vec<_> = morph.targets.iter().filter_map(|&(module, slot, from, to)| {
            let spec = self.patch.module(module)?.def.slot_spec(usize::from(slot));
            // Choices and integers switch halfway; the rest moves evenly in knob space, so log knobs morph smoothly.
            let value = if spec.integer { if t < 0.5 { from } else { to } }
                else { spec.from_unit(spec.to_unit(from) + (spec.to_unit(to) - spec.to_unit(from)) * t) };
            Some((module, slot, value))
        }).collect();
        for (module, slot, value) in values { let _ = self.edit(Edit::SetParam { module, slot, value }, now); }
        if t >= 1.0 { self.morph = None; }
    }

    /// A MIDI or OSC message for the patch itself: `value` 0..1 for absolute controls, or relative encoder `steps`.
    fn patch_action(&mut self, slot: u16, value: f32, steps: Option<i32>, now: Instant) -> Result<(), String> {
        if slot == MORPH_SLOT {
            let seconds = match steps { Some(steps) => self.patch.morph_seconds + steps as f32 * MORPH_STEP, None => value * MAX_MORPH };
            return self.edit(Edit::SetMorph(seconds), now);
        }
        let pressed = match steps { Some(steps) => steps != 0, None => value >= 0.5 };
        if !pressed { return Ok(()); }
        match slot {
            s if usize::from(s) < SCENES => self.apply_at(Command::Scene(usize::from(s)), now)?,
            TAP_SLOT => self.tap(now)?,
            s if (COLUMN_SLOT..PATCH_SLOTS).contains(&s) => self.apply_at(Command::LaunchColumn(usize::from(s - COLUMN_SLOT)), now)?,
            _ => (),
        }
        Ok(())
    }

    /// Sends an OSC message to OSC modules; it binds the learn target while learning, else moves bound knobs.
    fn osc(&mut self, message: OscMessage, now: Instant) -> Result<(), String> {
        self.send(EngineMsg::Osc(message.clone()));
        let Some(value) = message.value else { return Ok(()) };
        if self.learning {
            let Some((module, slot)) = self.learn else { return Ok(()) };
            self.status = format!("OSC {} learned", message.address);
            let binding = OscBinding { address: message.address, module, slot };
            return self.record("Bind".into(), None, now, |s| s.edit(Edit::BindOsc(binding), now));
        }
        let actions: Vec<u16> = self.patch.osc.iter().filter(|b| b.address == message.address && b.module == PATCH).map(|b| b.slot).collect();
        for slot in actions { self.patch_action(slot, value, None, now)?; }
        let targets: Vec<(ModuleId, u16)> = self.patch.osc.iter().filter(|b| b.address == message.address)
            .map(|b| (b.module, b.slot)).collect();
        for (module, slot) in targets {
            let Some(def) = self.patch.module(module).map(|m| m.def.clone()) else { continue };
            match def.action(usize::from(slot)) {
                Some(action) if def.family.is_some() => if value >= 0.5 { self.program(module, action, now)? },
                Some(action) => if value >= 0.5 { self.apply_at(Command::LaunchClip { module, clip: launched_clip(action) }, now)? },
                None => self.edit(Edit::SetParam { module, slot, value: def.slot_spec(usize::from(slot)).from_unit(value) }, now)?,
            }
        }
        Ok(())
    }

    fn midi(&mut self, channel: u8, cc: u8, value: u8, now: Instant) -> Result<(), String> {
        if self.learning {
            let Some((module, slot)) = self.learn else { return Ok(()) };
            // Absolute controls send only when their value changes, so a repeat is an endless encoder.
            let repeat = self.learn_last == Some((channel, cc, value));
            let known = self.patch.binding(module, slot).is_some_and(|b| (b.channel, b.cc) == (channel, cc) && b.relative);
            self.learn_last = Some((channel, cc, value));
            return self.record("Bind".into(), None, now, |s| {
                s.edit(Edit::Bind(MidiBinding { channel, cc, module, slot, relative: repeat || known }), now)
            });
        }
        let actions: Vec<(u16, bool)> = self.patch.midi.iter().filter(|b| (b.channel, b.cc) == (channel, cc) && b.module == PATCH)
            .map(|b| (b.slot, b.relative)).collect();
        for (slot, relative) in actions {
            self.patch_action(slot, f32::from(value) / 127.0, relative.then(|| relative_steps(value)), now)?;
        }
        let (mut actions, mut launches) = (Vec::new(), Vec::new());
        let targets: Vec<(ModuleId, u16, f32, Option<f32>)> = self.patch.midi.iter().filter(|b| (b.channel, b.cc) == (channel, cc))
            .filter_map(|b| {
                let module = self.patch.module(b.module)?;
                let slot = usize::from(b.slot);
                if let Some(action) = module.def.action(slot) {
                    // Buttons act on press; encoders turned down run next and previous the other way.
                    let steps = if b.relative { relative_steps(value) } else { i32::from(value > 0) };
                    if steps != 0 && module.def.family.is_some() {
                        actions.push((b.module, if steps < 0 && action < 2 { 1 - action } else { action }));
                    } else if steps != 0 {
                        launches.push((b.module, launched_clip(action)));
                    }
                    return None;
                }
                let spec = module.def.slot_spec(slot);
                if !b.relative { return Some((b.module, b.slot, spec.from_unit(f32::from(value) / 127.0), None)); }
                let current = *module.values.get(slot)?;
                // Keep the stored position unless the knob moved some other way since.
                let position = self.encoder_positions.get(&(b.module, b.slot)).copied()
                    .filter(|&p| spec.from_unit(p) == current).unwrap_or_else(|| spec.to_unit(current));
                let position = (position + relative_steps(value) as f32 * RELATIVE_STEP).clamp(0.0, 1.0);
                Some((b.module, b.slot, spec.from_unit(position), Some(position)))
            }).collect();
        for (module, slot, value, position) in targets {
            if let Some(position) = position { self.encoder_positions.insert((module, slot), position); }
            self.edit(Edit::SetParam { module, slot, value }, now)?;
        }
        for (module, action) in actions { self.program(module, action, now)?; }
        for (module, clip) in launches { self.apply_at(Command::LaunchClip { module, clip }, now)?; }
        Ok(())
    }

    /// Reads the patch at `path` and makes it the document; returns the absolute path.
    fn open(&mut self, path: &Path) -> Result<PathBuf, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let patch = Patch::from_json(&text, |kind| self.registry.get(kind))?;
        let absolute = std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))?;
        self.patch = patch;
        self.asset_dir = absolute.parent().map(Path::to_path_buf);
        let example = self.examples_dir.as_deref().is_some_and(|dir| {
            absolute.parent().and_then(|parent| std::fs::canonicalize(parent).ok()).as_deref() == Some(dir)
        });
        if example {
            self.path = None;
            self.example = absolute.file_name().map(|n| n.to_string_lossy().into_owned());
        } else {
            self.path = Some(absolute.clone());
            self.patch_dir = absolute.parent().map(Path::to_path_buf);
            self.example = None;
        }
        self.reset_document();
        Ok(absolute)
    }

    fn write(&mut self, path: &Path) -> Result<(), String> {
        let absolute = std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let text = if let Some(base) = self.asset_dir.as_deref().filter(|base| Some(*base) != absolute.parent()) {
            // Save As must not move the meaning of a relative path, even in an unsaved copy of an example.
            let mut patch = self.patch.clone();
            resolve_files(&mut patch, base);
            patch.to_json()
        } else {
            self.patch.to_json()
        };
        write_atomic(path, text.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
        self.modified = false;
        self.saved = self.patch.clone();
        self.status = format!("Saved {}", path.display());
        Ok(())
    }

    /// The folder of a file a module setting is about to take, to open the next file dialog there.
    fn file_setting_dir(&self, edit: &Edit) -> Option<PathBuf> {
        let Edit::SetSetting { module, key, value } = edit else { return None };
        let setting = self.patch.module(*module)?.def.settings.iter().find(|s| s.key == *key)?;
        if !matches!(setting.kind, SettingKind::File { .. }) { return None; }
        file_parent(value)
    }

    /// Whether the daily update check should run at `now` (seconds since 1970): on, and a day since the last.
    pub fn update_check_due(&self, now: u64) -> bool {
        self.check_updates && now.saturating_sub(self.update_checked) >= 24 * 60 * 60
    }

    fn save_settings(&self) {
        let Some(path) = &self.settings_path else { return };
        let settings = Settings { width: Some(self.format.width), height: Some(self.format.height), fps: Some(self.format.fps),
            last_patch: self.path.clone(), audio_device: Some(self.audio_device.clone()), osc_port: Some(self.osc_port),
            patch_dir: self.patch_dir.clone(), file_dir: self.file_dir.clone(), recent: self.recent.clone(),
            check_updates: Some(self.check_updates), update_checked: Some(self.update_checked) };
        if let Some(dir) = path.parent() { let _ = std::fs::create_dir_all(dir); }
        if let Ok(text) = serde_json::to_string_pretty(&settings) { let _ = write_atomic(path, text.as_bytes()); }
    }

    /// Applies what the engine reported with a frame.
    pub fn engine_event(&mut self, event: EngineEvent) {
        match event {
            EngineEvent::ModuleError { module, message } => {
                self.status = self.patch.module(module).map_or(message.clone(), |m| format!("{}: {message}", m.def.name));
                self.module_errors.insert(module, message);
            }
            EngineEvent::ModuleOk { module } => { self.module_errors.remove(&module); }
            EngineEvent::Recording { path, note } => {
                if self.record == RecordState::Finishing { return; }
                self.record = RecordState::Recording;
                self.status = match note {
                    Some(note) => format!("Recording to {} ({note})", path.display()),
                    None => format!("Recording to {}", path.display()),
                };
            }
            EngineEvent::RecordingStopped { path, error } => {
                self.record = RecordState::Idle;
                self.status = match error {
                    Some(error) => format!("Recording failed: {error}"),
                    None => format!("Recorded {}", path.display()),
                };
            }
            EngineEvent::RecordingSplit { path, error } => {
                self.status = match error {
                    Some(error) => format!("Recording failed: {error}"),
                    None => format!("Recorded {}", path.display()),
                };
            }
            EngineEvent::RecordingCancelled => {
                self.record = RecordState::Idle;
                self.status = "Recording cancelled".into();
            }
            EngineEvent::ExportProgress { completed, total } => {
                if matches!(self.export, Some(ExportState::Starting | ExportState::Rendering { .. })) {
                    self.export = Some(ExportState::Rendering { completed, total });
                }
            }
            EngineEvent::ExportFinished { path, error, cancelled } => {
                self.export = None;
                self.status = match error {
                    Some(error) => format!("Export failed: {error}"),
                    None if cancelled => "Export cancelled".into(),
                    None => format!("Exported {}", path.display()),
                };
            }
            EngineEvent::Fatal(message) => self.status = message,
        }
    }

    /// The engine thread ended: drops the engine and returns export and recording to idle.
    pub fn engine_lost(&mut self) {
        self.engine = None;
        self.export = None;
        self.record = RecordState::Idle;
    }

    /// Starts or stops recording: Idle starts, Starting and Recording stop, Finishing waits for the engine.
    fn toggle_recording(&mut self, from_start: bool) -> Result<(), String> {
        if self.export.is_some() { return Err("Cancel the export or wait for it to finish before recording".into()); }
        match self.record {
            RecordState::Finishing => (),
            RecordState::Starting | RecordState::Recording => {
                self.record = RecordState::Finishing;
                self.send(EngineMsg::StopRecording);
                self.status = "Finishing the recording…".into();
            }
            RecordState::Idle => {
                self.record = RecordState::Starting;
                let path = vbash_engine::recording_path();
                self.send(if from_start { EngineMsg::StartRecordingFromStart(path) } else { EngineMsg::StartRecording(path) });
            }
        }
        Ok(())
    }

    /// After the patch was replaced by another document: forgets everything that belonged to the old one.
    fn reset_document(&mut self) {
        self.learn = None;
        self.cc_learn = None;
        self.scene = None;
        self.scene_store = false;
        self.morph = None;
        self.taps.clear();
        self.pending_scene = None;
        self.warp_edit = None;
        self.encoder_positions.clear();
        self.module_errors.clear();
        self.history = History::default();
        self.saved = self.patch.clone();
        self.modified = false;
    }

    /// Forgets what still points at a module that is gone: the warp, learn and CC-learn targets, encoder positions
    /// and engine errors.
    fn drop_stale_references(&mut self) {
        let patch = &self.patch;
        // Learning a patch control (scene, tap, morph) targets the patch itself.
        let alive = |module: ModuleId| module == PATCH || patch.module(module).is_some();
        if self.warp_edit.is_some_and(|m| !alive(m)) { self.warp_edit = None; }
        if self.learn.is_some_and(|(m, _)| !alive(m)) { self.learn = None; }
        if self.cc_learn.is_some_and(|m| !alive(m)) { self.cc_learn = None; }
        self.encoder_positions.retain(|&(m, _), _| alive(m));
        self.module_errors.retain(|&m, _| alive(m));
    }

    /// `vbash — name`, with `*` when modified; an example reads `name (example)` until it is saved.
    pub fn title(&self) -> String {
        let name = match (&self.path, &self.example) {
            (Some(path), _) => path.file_name().map_or("Untitled".into(), |n| n.to_string_lossy().into_owned()),
            (None, Some(example)) => format!("{example} (example)"),
            (None, None) => "Untitled".into(),
        };
        format!("vbash — {name}{}", if self.modified { " *" } else { "" })
    }
}

fn file_parent(file: &str) -> Option<PathBuf> {
    Path::new(file).parent().filter(|dir| !dir.as_os_str().is_empty()).map(Path::to_path_buf)
}

/// `path` with `suffix` appended to its file name: `settings.json` and `.bak` make `settings.json.bak`.
fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Writes `bytes` to a temp file beside `path`, syncs it and renames it over `path`: a crash or a full disk
/// leaves the old file whole.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let temp = sibling(path, ".tmp");
    let result = std::fs::File::create(&temp).and_then(|mut file| { file.write_all(bytes)?; file.sync_all() })
        .and_then(|()| std::fs::rename(&temp, path));
    if result.is_err() { let _ = std::fs::remove_file(&temp); }
    result
}

/// Keeps a settings file that does not parse as `<name>.bak` before the next save replaces it, once: an earlier
/// copy stays. Returns the status line that says so.
fn keep_unreadable_settings(path: &Path, error: &serde_json::Error) -> String {
    let backup = sibling(path, ".bak");
    if backup.exists() { return format!("The settings cannot be read and will be replaced ({error}); {} keeps an earlier copy", backup.display()); }
    match std::fs::copy(path, &backup) {
        Ok(_) => format!("The settings cannot be read and will be replaced ({error}); the old file is kept as {}", backup.display()),
        Err(e) => format!("The settings cannot be read and will be replaced ({error}); the old file cannot be kept: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session_with(kind: &str) -> Session {
        let mut session = Session::new(None, std::env::temp_dir().join("vbash-no-user-modules"), None);
        let def = session.registry.get(kind).unwrap();
        session.apply(Command::Edit(Edit::Add { kind: def, position: None })).unwrap();
        session
    }

    /// A temporary folder no other test or run uses, removed on drop, also when the test fails.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            for n in 0.. {
                let dir = std::env::temp_dir().join(format!("vbash-{label}-{}-{n}", std::process::id()));
                match std::fs::create_dir(&dir) {
                    Ok(()) => return Self(dir),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("{}: {e}", dir.display()),
                }
            }
            unreachable!()
        }

        fn path(&self) -> &Path { &self.0 }
    }

    impl Drop for TempDir {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
    }

    fn midi(session: &mut Session, values: &[u8]) {
        for &value in values { session.apply(Command::Midi(MidiEvent::cc(0, 71, value))).unwrap(); }
    }

    #[test]
    fn learn_cc_sets_a_midi_modules_cc_and_channel() {
        let mut s = session_with("midi");
        s.apply(Command::LearnCc(ModuleId(1))).unwrap();
        s.apply(Command::Midi(MidiEvent::parse(&[0x92, 60, 100]).unwrap())).unwrap();
        assert_eq!(s.cc_learn, Some(ModuleId(1)));
        s.apply(Command::Midi(MidiEvent::cc(2, 74, 10))).unwrap();
        let m = &s.patch.modules[0];
        assert_eq!((m.values[m.def.slot_index("cc").unwrap()], m.values[m.def.slot_index("channel").unwrap()]), (74.0, 3.0));
        assert_eq!(s.cc_learn, None);
    }

    #[test]
    fn a_repeating_encoder_learns_relative_and_steps_finely() {
        let mut s = session_with("ramps");
        s.apply(Command::LearnMode(true)).unwrap();
        s.apply(Command::LearnTarget(ModuleId(1), 0)).unwrap();
        midi(&mut s, &[1]);
        assert!(!s.patch.midi[0].relative);
        midi(&mut s, &[1]);
        assert!(s.patch.midi[0].relative);
        s.apply(Command::LearnMode(false)).unwrap();
        // Rotate spans -0.5..0.5 from 0: one tick up, then two down.
        midi(&mut s, &[1]);
        assert!((s.patch.modules[0].values[0] - 0.005).abs() < 1e-6);
        midi(&mut s, &[127, 127]);
        assert!((s.patch.modules[0].values[0] + 0.005).abs() < 1e-6);
    }

    #[test]
    fn small_encoder_steps_add_up_on_integer_params() {
        let mut s = session_with("noise");
        let octaves = s.patch.modules[0].def.slot_index("octaves").unwrap() as u16;
        s.apply(Command::LearnMode(true)).unwrap();
        s.apply(Command::LearnTarget(ModuleId(1), octaves)).unwrap();
        s.apply(Command::Midi(MidiEvent::cc(0, 71, 1))).unwrap();
        s.apply(Command::ToggleRelative).unwrap();
        s.apply(Command::LearnMode(false)).unwrap();
        // Octaves 1..6 from 3: one octave is 40 ticks of 1/200, and the value rounds over halfway, after 20.
        midi(&mut s, &[1; 19]);
        assert_eq!(s.patch.modules[0].values[usize::from(octaves)], 3.0);
        midi(&mut s, &[1; 2]);
        assert_eq!(s.patch.modules[0].values[usize::from(octaves)], 4.0);
    }

    #[test]
    fn control_outputs_start_cv_amounts_at_a_quarter() {
        let mut s = session_with("transform");
        for kind in ["audio", "ramps"] {
            let def = s.registry.get(kind).unwrap();
            s.apply(Command::Edit(Edit::Add { kind: def, position: None })).unwrap();
        }
        let def = s.patch.modules[0].def.clone();
        let jack = |param: &str| def.input_jack_index(param).unwrap() as u8;
        let amount = |s: &Session, param: &str| s.patch.modules[0].values[def.slot_index(&format!("{param}.amount")).unwrap()];
        let connect = |s: &mut Session, from, param| {
            s.apply(Command::Edit(Edit::Connect { from, to: (ModuleId(1), jack(param)) })).unwrap();
        };
        // Audio beat into zoom starts gentle; a ramp into rotate keeps the full range.
        let beat = s.registry.get("audio").unwrap().output_index("beat").unwrap() as u8;
        connect(&mut s, (ModuleId(2), beat), "zoom");
        assert_eq!(amount(&s, "zoom"), CONTROL_AMOUNT);
        connect(&mut s, (ModuleId(3), 0), "rotate");
        assert_eq!(amount(&s, "rotate"), 1.0);
        // An amount the user set stays when the jack is repatched.
        let slot = def.slot_index("x.amount").unwrap() as u16;
        s.apply(Command::Edit(Edit::SetParam { module: ModuleId(1), slot, value: 0.6 })).unwrap();
        connect(&mut s, (ModuleId(2), 0), "x");
        assert_eq!(amount(&s, "x"), 0.6);
    }

    #[test]
    fn osc_learn_binds_and_messages_move_knobs_and_programs() {
        let mut s = session_with("ramps");
        let osc = |address: &str, value| Command::Osc(OscMessage { address: address.into(), value: Some(value) });
        s.apply(Command::LearnMode(true)).unwrap();
        s.apply(Command::LearnTarget(ModuleId(1), 0)).unwrap();
        s.apply(osc("/1/fader1", 0.2)).unwrap();
        assert_eq!(s.patch.osc, [OscBinding { address: "/1/fader1".into(), module: ModuleId(1), slot: 0 }]);
        s.apply(Command::LearnMode(false)).unwrap();
        s.apply(osc("/1/fader1", 1.0)).unwrap();
        assert_eq!(s.patch.modules[0].values[0], s.patch.modules[0].def.slot_spec(0).max);
        // A program's next button bound to an OSC push steps on press only.
        s.apply(Command::AddProgram { family: Family::Gen, position: None }).unwrap();
        let next = s.patch.modules[1].def.slot_index("program.next").unwrap() as u16;
        s.apply(Command::Edit(Edit::BindOsc(OscBinding { address: "/1/push".into(), module: ModuleId(2), slot: next }))).unwrap();
        let before = s.patch.modules[1].kind.clone();
        s.apply(osc("/1/push", 0.0)).unwrap();
        assert_eq!(s.patch.modules[1].kind, before);
        s.apply(osc("/1/push", 1.0)).unwrap();
        assert_ne!(s.patch.modules[1].kind, before);
    }

    #[test]
    fn scenes_morph_in_knob_space_and_switch_choices_halfway() {
        let mut s = session_with("oscillator");
        let def = s.patch.modules[0].def.clone();
        let (freq, shape) = (def.slot_index("freq").unwrap() as u16, def.slot_index("shape").unwrap() as u16);
        let set = |s: &mut Session, slot, value| s.apply(Command::Edit(Edit::SetParam { module: ModuleId(1), slot, value })).unwrap();
        let values = |s: &Session| (s.patch.modules[0].values[usize::from(freq)], s.patch.modules[0].values[usize::from(shape)]);
        let store = |s: &mut Session, k| { s.apply(Command::ToggleSceneStore).unwrap(); s.apply(Command::Scene(k)).unwrap(); };
        set(&mut s, freq, 0.0);
        set(&mut s, shape, 0.0);
        store(&mut s, 0);
        assert!(!s.scene_store);
        set(&mut s, freq, 64.0);
        set(&mut s, shape, 3.0);
        store(&mut s, 1);
        // Without a morph time a recall jumps.
        s.apply(Command::Scene(0)).unwrap();
        assert_eq!(values(&s), (0.0, 0.0));
        s.apply(Command::Edit(Edit::SetMorph(2.0))).unwrap();
        let start = Instant::now();
        let at = |ms| start + std::time::Duration::from_millis(ms);
        s.recall_scene(1, start).unwrap();
        s.tick(at(900));
        assert!((values(&s).0 - 28.8).abs() < 1e-3 && values(&s).1 == 0.0, "{:?}", values(&s));
        s.tick(at(1000));
        assert_eq!(values(&s), (32.0, 3.0));
        // A recall during a morph starts from where the knobs are.
        s.recall_scene(0, at(1000)).unwrap();
        s.tick(at(2000));
        assert_eq!(values(&s), (16.0, 0.0));
        s.tick(at(5000));
        assert_eq!(values(&s), (0.0, 0.0));
        assert_eq!(s.apply(Command::Scene(5)).unwrap_err(), "Scene 6 is empty");
        // MIDI learns a scene button, then recalls the scene.
        s.apply(Command::Edit(Edit::SetMorph(0.0))).unwrap();
        s.apply(Command::LearnMode(true)).unwrap();
        s.apply(Command::LearnTarget(PATCH, 1)).unwrap();
        midi(&mut s, &[127]);
        s.apply(Command::LearnMode(false)).unwrap();
        midi(&mut s, &[0, 127]);
        assert_eq!((s.scene, values(&s)), (Some(1), (64.0, 3.0)));
    }

    #[test]
    fn examples_load_whole() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
        let mut loaded = 0;
        for path in std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "vbash")) {
            let text = std::fs::read_to_string(&path).unwrap();
            let mut s = Session::new(None, std::env::temp_dir().join("vbash-no-user-modules"), None);
            s.apply(Command::Open(path.clone())).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            assert_eq!(s.asset_dir(), std::path::absolute(&dir).ok().as_deref(), "{}", path.display());
            let patch = &s.patch;
            // Loading drops cables, bindings, scene values and params that do not resolve; the examples have none.
            let json: serde_json::Value = serde_json::from_str(&text).unwrap();
            let len = |key: &str| json[key].as_array().map_or(0, Vec::len);
            assert_eq!((patch.modules.len(), patch.cables.len(), patch.midi.len(), patch.osc.len()),
                (len("modules"), len("cables"), len("midi"), len("osc")), "{}", path.display());
            for (module, wire) in patch.modules.iter().zip(json["modules"].as_array().unwrap()) {
                for name in wire["params"].as_object().unwrap().keys() {
                    assert!(module.def.slot_index(name).is_some(), "{}: {} has no param {name}", path.display(), module.kind);
                }
            }
            for scene in json["scenes"].as_array().into_iter().flatten() {
                let k = scene["slot"].as_u64().unwrap() as usize - 1;
                let values = scene["values"].as_object().unwrap().values().map(|v| v.as_object().unwrap().len()).sum::<usize>();
                assert_eq!(patch.scene_targets(k).len(), values, "{} scene {}", path.display(), k + 1);
            }
            loaded += 1;
        }
        assert!(loaded > 0, "no examples in {}", dir.display());
    }

    #[test]
    fn file_dialogs_remember_their_folders_across_launches() {
        let guard = TempDir::new("dirs");
        let dir = guard.path();
        let patches = dir.join("patches");
        std::fs::create_dir_all(&patches).unwrap();
        let (settings, modules) = (dir.join("settings.json"), std::env::temp_dir().join("vbash-no-user-modules"));
        let mut s = Session::new(Some(settings.clone()), modules.clone(), None);
        let timeline = s.registry.get("timeline").unwrap();
        s.apply(Command::Edit(Edit::Add { kind: timeline, position: None })).unwrap();
        s.apply(Command::InsertTimelineClips { module: ModuleId(1), lane: 0, start: 0.0,
            files: vec![("/clips/night/a.mp4".into(), 3.0)], lengths: Vec::new() }).unwrap();
        s.apply(Command::SaveAs(patches.join("set"))).unwrap();
        let next = Session::new(Some(settings), modules, None);
        assert_eq!((next.patch_dir.as_deref(), next.file_dir.as_deref()), (Some(patches.as_path()), Some(Path::new("/clips/night"))));
    }

    #[test]
    fn examples_open_as_unsaved_copies() {
        let guard = TempDir::new("examples");
        let dir = guard.path();
        let (examples, patches) = (dir.join("examples"), dir.join("patches"));
        std::fs::create_dir_all(&examples).unwrap();
        std::fs::create_dir_all(&patches).unwrap();
        let mut s = session_with("timeline");
        let module = ModuleId(1);
        s.apply(Command::Edit(Edit::SetSetting { module, key: TIMELINE_KEY.into(),
            value: Timeline::single("clips/song.wav").to_setting() })).unwrap();
        s.examples_dir = Some(std::fs::canonicalize(&examples).unwrap());
        s.patch_dir = Some(patches.clone());
        s.apply(Command::SaveAs(examples.join("hello.vbash"))).unwrap();
        s.patch_dir = Some(patches.clone());
        // An example opens without a file: Save must ask, and the next dialog still starts in the user's folder.
        s.apply(Command::Open(examples.join("hello.vbash"))).unwrap();
        assert_eq!((s.path.as_deref(), s.example.as_deref()), (None, Some("hello.vbash")));
        assert_eq!(s.title(), "vbash — hello.vbash (example)");
        assert_eq!(s.apply(Command::Save).unwrap_err(), "Choose a file with Save As");
        assert_eq!(s.patch_dir.as_deref(), Some(patches.as_path()));
        let source = examples.join("clips/song.wav");
        assert_eq!(s.timeline_sources(module, 0).unwrap(), [("clips/song.wav".to_owned(), source.clone())]);
        // Saved elsewhere, it is the user's own patch.
        s.apply(Command::SaveAs(patches.join("mine.vbash"))).unwrap();
        assert_eq!((s.example.as_deref(), s.title().as_str()), (None, "vbash — mine.vbash"));
        s.apply(Command::Open(patches.join("mine.vbash"))).unwrap();
        assert_eq!(s.timeline_sources(module, 0).unwrap()[0].1, source);
    }

    fn set(module: u32, slot: u16, value: f32) -> Command {
        Command::Edit(Edit::SetParam { module: ModuleId(module), slot, value })
    }

    fn add(s: &mut Session, kind: &str, position: Option<[u16; 2]>) {
        let def = s.registry.get(kind).unwrap();
        s.apply(Command::Edit(Edit::Add { kind: def, position })).unwrap();
    }

    fn bind(module: u32, slot: u16) -> Command {
        Command::Edit(Edit::Bind(MidiBinding { channel: 0, cc: 21, module: ModuleId(module), slot, relative: false }))
    }

    #[test]
    fn a_knob_drag_undoes_in_one_step() {
        let mut s = session_with("ramps");
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        // Twenty changes 0.1 s apart: the drag lasts two seconds, but no change is a second after the last.
        for k in 0..20u16 { s.apply_at(set(1, 0, f32::from(k + 1) * 0.01), at(u64::from(k) * 100)).unwrap(); }
        assert_eq!(s.undo_label().as_deref(), Some("Change Rotate"));
        s.apply(Command::Undo).unwrap();
        assert_eq!((s.patch.modules[0].values[0], s.undo_label().as_deref()), (0.0, Some("Add Ramps")));
        // A pause over a second, or another knob in between, starts a new step.
        s.apply_at(set(1, 0, 0.1), at(5000)).unwrap();
        s.apply_at(set(1, 0, 0.2), at(6100)).unwrap();
        s.apply_at(set(1, 1, 2.0), at(6200)).unwrap();
        s.apply_at(set(1, 0, 0.3), at(6300)).unwrap();
        s.apply(Command::Undo).unwrap();
        assert_eq!(s.patch.modules[0].values[0], 0.2);
        s.apply(Command::Undo).unwrap();
        s.apply(Command::Undo).unwrap();
        assert_eq!(s.patch.modules[0].values[..2], [0.1, 1.0]);
    }

    #[test]
    fn undo_and_redo_walk_the_edits() {
        let mut s = session_with("ramps");
        s.path = Some(PathBuf::from("/patches/set.vbash"));
        add(&mut s, "oscillator", None);
        s.apply(Command::Edit(Edit::Connect { from: (ModuleId(1), 0), to: (ModuleId(2), 0) })).unwrap();
        s.modified = false;
        s.apply(Command::Undo).unwrap();
        s.apply(Command::Undo).unwrap();
        assert_eq!((s.patch.modules.len(), s.patch.cables.len()), (1, 0));
        s.apply(Command::Redo).unwrap();
        assert_eq!((s.patch.modules.len(), s.patch.cables.len()), (2, 0));
        assert_eq!((s.undo_label().as_deref(), s.redo_label().as_deref()), (Some("Add Oscillator"), Some("Connect cable")));
        assert_eq!((s.modified, s.path.as_deref()), (true, Some(Path::new("/patches/set.vbash"))));
        // A new edit drops what Redo would have done; Undo and Redo with nothing left do nothing.
        s.apply(Command::Edit(Edit::Arrange(ModuleId(2), [8, 8]))).unwrap();
        assert_eq!(s.redo_label(), None);
        s.apply(Command::Redo).unwrap();
        assert_eq!(s.patch.cables.len(), 0);
        for _ in 0..3 { s.apply(Command::Undo).unwrap(); }
        assert_eq!((s.patch.modules.len(), s.undo_label()), (0, None));
        s.apply(Command::Undo).unwrap();
        assert_eq!(s.redo_label().as_deref(), Some("Add Ramps"));
        s.apply(Command::New).unwrap();
        assert_eq!((s.undo_label(), s.redo_label()), (None, None));
        // At most 100 steps.
        add(&mut s, "ramps", None);
        let start = Instant::now();
        for k in 0..120u16 {
            s.apply_at(Command::Edit(Edit::Arrange(ModuleId(1), [k, 0])), start + Duration::from_secs(u64::from(k))).unwrap();
        }
        let mut steps = 0;
        while s.undo_label().is_some() { s.apply(Command::Undo).unwrap(); steps += 1; }
        assert_eq!((steps, s.patch.modules[0].position), (100, Some([19, 0])));
    }

    #[test]
    fn a_drop_that_pins_every_panel_is_one_step() {
        let mut s = session_with("ramps");
        add(&mut s, "oscillator", None);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let arrange = |s: &mut Session, id, position, ms| s.apply_at(Command::Edit(Edit::Arrange(ModuleId(id), position)), at(ms)).unwrap();
        arrange(&mut s, 1, [0, 0], 0);
        arrange(&mut s, 2, [200, 0], 1);
        assert_eq!(s.undo_label().as_deref(), Some("Move modules"));
        arrange(&mut s, 1, [0, 0], 5000);
        arrange(&mut s, 2, [300, 0], 5001);
        assert_eq!(s.undo_label().as_deref(), Some("Move Oscillator"));
        s.apply(Command::Undo).unwrap();
        assert_eq!(s.patch.modules[1].position, Some([200, 0]));
        s.apply(Command::Undo).unwrap();
        assert_eq!((s.patch.modules[0].position, s.patch.modules[1].position), (None, None));
    }

    #[test]
    fn timeline_loop_round_trips_and_undo_restores_the_full_range() {
        let mut s = session_with("timeline");
        let module = ModuleId(1);
        s.apply(Command::MediaLoop { module, start: 1.25, end: Some(3.5) }).unwrap();
        let loaded = Patch::from_json(&s.patch.to_json(), |kind| s.registry.get(kind)).unwrap();
        let (start, end) = loaded.module(module).unwrap().setting(LOOP_KEY).split_once(',').unwrap();
        assert_eq!((start.parse::<f64>().unwrap(), end.parse::<f64>().unwrap()), (1.25, 3.5));
        s.apply(Command::Undo).unwrap();
        assert_eq!(s.patch.module(module).unwrap().setting(LOOP_KEY), "");
    }

    #[test]
    fn timeline_insert_resolves_the_legacy_tail_and_deletion_is_undoable() {
        let mut s = session_with("timeline");
        let module = ModuleId(1);
        let legacy = Timeline::single("first.mov").to_setting();
        s.apply(Command::Edit(Edit::SetSetting { module, key: TIMELINE_KEY.into(), value: legacy.clone() })).unwrap();
        s.apply(Command::InsertTimelineClips { module, lane: 0, start: 2.5, files: vec![("next.png".into(), 5.0)],
            lengths: vec![("first.mov".into(), 2.5)] }).unwrap();
        let appended = s.timeline(module).unwrap().to_owned();
        let timeline = Timeline::parse(&appended);
        let first = &timeline.lanes[0].clips[0];
        let next = &timeline.lanes[0].clips[1];
        assert_eq!((first.length, next.path.as_str(), next.start, next.length),
            (Some(2.5), "next.png", 2.5, Some(5.0)));
        s.apply(Command::TimelineEdit { module, edit: TimelineEdit::Delete { lane: 0, index: 1 }, lengths: Vec::new() }).unwrap();
        assert_eq!(Timeline::parse(s.timeline(module).unwrap()).lanes[0].clips, [first.clone()]);
        s.apply(Command::Undo).unwrap();
        assert_eq!(s.timeline(module).unwrap(), appended);
        s.apply(Command::Undo).unwrap();
        assert_eq!(s.timeline(module).unwrap(), legacy);
    }

    #[test]
    fn timeline_insert_and_split_are_each_one_undo_step() {
        let mut s = session_with("timeline");
        let module = ModuleId(1);
        s.apply(Command::InsertTimelineClips { module, lane: 1, start: 2.0,
            files: vec![("a.mov".into(), 3.0), ("b.png".into(), 5.0)], lengths: Vec::new() }).unwrap();
        let before = s.timeline(module).unwrap().to_owned();
        assert_eq!(s.undo_label().as_deref(), Some("Insert clips"));
        s.apply(Command::TimelineEdit { module, edit: TimelineEdit::Split { lane: 1, index: 0, at: 3.25, source_length: Some(3.0) },
            lengths: Vec::new() }).unwrap();
        let timeline = Timeline::parse(s.timeline(module).unwrap());
        let clips = &timeline.lanes[1].clips;
        assert_eq!((clips[1].start, clips[1].offset, clips[2].start), (3.25, 1.25, 5.0));
        s.apply(Command::Undo).unwrap();
        assert_eq!(s.timeline(module).unwrap(), before);
        s.apply(Command::Undo).unwrap();
        assert!(s.timeline(module).unwrap().is_empty());
    }

    #[test]
    fn steps_say_what_they_undo() {
        let mut s = session_with("ramps");
        add(&mut s, "timeline", None);
        add(&mut s, "oscillator", None);
        let label = |s: &mut Session, cmd: Command| { s.apply(cmd).unwrap(); s.undo_label().unwrap() };
        let amount = s.patch.modules[0].def.amount_slot(0).unwrap() as u16;
        assert_eq!(label(&mut s, set(1, 0, 0.1)), "Change Rotate");
        assert_eq!(label(&mut s, set(1, amount, 0.5)), "Change Rotate amount");
        let insert = Command::InsertTimelineClips { module: ModuleId(2), lane: 0, start: 0.0,
            files: vec![("/clips/a.mp4".into(), 2.0)], lengths: Vec::new() };
        assert_eq!(label(&mut s, insert), "Insert clip");
        assert_eq!(label(&mut s, Command::Edit(Edit::Arrange(ModuleId(1), [0, 0]))), "Move Ramps");
        assert_eq!(label(&mut s, Command::Edit(Edit::Connect { from: (ModuleId(1), 0), to: (ModuleId(3), 0) })), "Connect cable");
        assert_eq!(label(&mut s, Command::Edit(Edit::Disconnect((ModuleId(3), 0)))), "Disconnect cable");
        assert_eq!(label(&mut s, bind(1, 0)), "Bind");
        // Performance moves the patch without a step.
        assert_eq!(label(&mut s, Command::Midi(MidiEvent::cc(0, 21, 127))), "Bind");
        assert_eq!(s.patch.modules[0].values[0], 0.5);
        assert_eq!(label(&mut s, Command::Edit(Edit::Unbind { module: ModuleId(1), slot: 0 })), "Unbind");
        s.apply(Command::ToggleSceneStore).unwrap();
        assert_eq!(label(&mut s, Command::Scene(2)), "Store scene 3");
        assert_eq!(label(&mut s, Command::Scene(2)), "Store scene 3");
        assert_eq!(label(&mut s, Command::LearnMode(true)), "Store scene 3");
        assert_eq!(label(&mut s, Command::Edit(Edit::SetMorph(2.0))), "Change morph time");
        assert_eq!(label(&mut s, Command::Edit(Edit::Remove(ModuleId(3)))), "Delete Oscillator");
        let added = label(&mut s, Command::AddProgram { family: Family::Gen, position: None });
        let program = s.patch.modules.last().unwrap();
        assert_eq!(added, format!("Add {}", program.def.name));
        let id = program.id;
        assert_eq!(label(&mut s, Command::Program { module: id, action: 1 }), "Change program");
    }

    #[test]
    fn duplicate_copies_values_and_settings_without_cables() {
        let mut s = session_with("ramps");
        add(&mut s, "oscillator", Some([40, 16]));
        add(&mut s, "timeline", None);
        s.apply(set(2, 0, 9.0)).unwrap();
        s.apply(Command::Edit(Edit::Connect { from: (ModuleId(1), 0), to: (ModuleId(2), 0) })).unwrap();
        s.apply(bind(2, 0)).unwrap();
        s.apply(Command::Edit(Edit::SetSetting { module: ModuleId(3), key: TIMELINE_KEY.into(),
            value: Timeline::single("/clips/a.mp4").to_setting() })).unwrap();
        s.apply(Command::Duplicate(ModuleId(2))).unwrap();
        assert_eq!(s.undo_label().as_deref(), Some("Duplicate Oscillator"));
        s.apply(Command::Duplicate(ModuleId(3))).unwrap();
        let (osc, copy) = (s.patch.module(ModuleId(2)).unwrap(), s.patch.module(ModuleId(4)).unwrap());
        assert_eq!((copy.kind.as_str(), copy.values[0], &copy.values, copy.position), ("oscillator", 9.0, &osc.values, Some([64, 40])));
        let timeline = s.patch.module(ModuleId(5)).unwrap();
        assert_eq!((timeline.setting(TIMELINE_KEY), timeline.position), (s.timeline(ModuleId(3)).unwrap(), None));
        assert_eq!((s.patch.cables.len(), s.patch.midi.len()), (1, 1));
        assert_eq!(s.undo_label().as_deref(), Some("Duplicate Timeline"));
        s.apply(Command::Undo).unwrap();
        s.apply(Command::Undo).unwrap();
        assert_eq!(s.patch.modules.len(), 3);
        assert_eq!(s.apply(Command::Duplicate(ModuleId(9))).unwrap_err(), UNKNOWN);
    }

    #[test]
    fn reset_restores_defaults_and_keeps_bindings() {
        let mut s = session_with("ramps");
        let def = s.patch.modules[0].def.clone();
        let amount = def.amount_slot(0).unwrap();
        s.apply(set(1, 0, 0.3)).unwrap();
        s.apply(set(1, amount as u16, 0.5)).unwrap();
        s.apply(bind(1, 0)).unwrap();
        s.apply(Command::ResetModule(ModuleId(1))).unwrap();
        assert_eq!((&s.patch.modules[0].values, s.patch.midi.len()), (&def.default_values(), 1));
        assert_eq!(s.undo_label().as_deref(), Some("Reset Ramps"));
        s.apply(Command::Undo).unwrap();
        assert_eq!((s.patch.modules[0].values[0], s.patch.modules[0].values[amount]), (0.3, 0.5));
        assert_eq!(s.apply(Command::ResetModule(ModuleId(9))).unwrap_err(), UNKNOWN);
    }

    #[test]
    fn recent_files_keep_the_last_ten_across_launches() {
        let guard = TempDir::new("recent");
        let dir = guard.path();
        let (examples, patches) = (dir.join("examples"), dir.join("patches"));
        std::fs::create_dir_all(&examples).unwrap();
        std::fs::create_dir_all(&patches).unwrap();
        let (settings, modules) = (dir.join("settings.json"), std::env::temp_dir().join("vbash-no-user-modules"));
        let mut s = Session::new(Some(settings.clone()), modules.clone(), None);
        s.examples_dir = Some(std::fs::canonicalize(&examples).unwrap());
        let file = |k: usize| patches.join(format!("p{k}.vbash"));
        let files = |order: &[usize]| order.iter().map(|&k| file(k)).collect::<Vec<_>>();
        for k in 0..12 { s.apply(Command::SaveAs(file(k))).unwrap(); }
        assert_eq!(s.recent, files(&[11, 10, 9, 8, 7, 6, 5, 4, 3, 2]));
        // Opening moves a file to the front, once; examples stay out.
        s.apply(Command::Open(file(5))).unwrap();
        std::fs::write(examples.join("hello.vbash"), Patch::default().to_json()).unwrap();
        s.apply(Command::Open(examples.join("hello.vbash"))).unwrap();
        assert_eq!(s.recent, files(&[5, 11, 10, 9, 8, 7, 6, 4, 3, 2]));
        // The next launch drops files that are gone.
        std::fs::remove_file(file(10)).unwrap();
        let mut next = Session::new(Some(settings.clone()), modules.clone(), None);
        assert_eq!(next.recent, files(&[5, 11, 9, 8, 7, 6, 4, 3, 2]));
        next.apply(Command::ClearRecent).unwrap();
        let last = Session::new(Some(settings), modules, None);
        assert!(next.recent.is_empty() && last.recent.is_empty());
    }

    #[test]
    fn taps_set_tempo_and_snap_the_beat() {
        let mut s = session_with("ramps");
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        for k in 0..5u64 { s.apply_at(Command::Tap, at(k * 400)).unwrap(); }
        assert!((s.patch.bpm - 150.0).abs() < 0.01, "{}", s.patch.bpm);
        assert_eq!((s.clock.anchor, s.clock.beats_at_anchor.fract()), (at(1600), 0.0));
        assert_eq!(s.undo_label().as_deref(), Some("Change tempo"));
        s.apply_at(Command::Undo, at(3000)).unwrap();
        assert_eq!(s.patch.bpm, 120.0);
        // Half and double keep the beat where it is: the new clock starts at the beat the old one had at that instant.
        for (k, bpm) in [60.0, 120.0].into_iter().enumerate() {
            let before = s.clock;
            let later = at(5000 + k as u64 * 4000);
            s.apply_at(Command::Edit(Edit::SetTempo(bpm)), later).unwrap();
            assert_eq!((s.clock.bpm, s.clock.anchor), (bpm, later));
            assert!((s.clock.beats_at_anchor - before.beats(later)).abs() < 1e-9);
        }
    }

    #[test]
    fn quantized_recall_waits_for_the_next_bar() {
        let mut s = session_with("ramps");
        s.apply(Command::Edit(Edit::SetQuantize(vbash_core::patch::Quantize::Bar))).unwrap();
        s.apply(Command::ToggleSceneStore).unwrap();
        s.apply(Command::Scene(0)).unwrap();
        s.apply(set(1, 0, 0.3)).unwrap();
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        s.clock = Tempo::new(120.0, t0);
        // Beat 5 is inside bar 2: the recall waits for beat 8.
        s.request_scene(0, at(2500)).unwrap();
        assert_eq!((s.patch.modules[0].values[0], s.pending_scene), (0.3, Some((0, at(4000)))));
        s.tick(at(3900));
        assert_eq!(s.patch.modules[0].values[0], 0.3);
        s.tick(at(4000));
        assert_eq!((s.patch.modules[0].values[0], s.pending_scene, s.scene), (0.0, None, Some(0)));
    }

    #[test]
    fn clip_launch_columns_and_midi_pads() {
        let mut s = session_with("clip_bank");
        add(&mut s, "clip_bank", None);
        for (module, key) in [(1, "clip1"), (2, "clip1"), (1, "clip2")] {
            let edit = Edit::SetSetting { module: ModuleId(module), key: key.into(), value: format!("/clips/{key}.mp4") };
            s.apply(Command::Edit(edit)).unwrap();
        }
        let def = s.patch.modules[0].def.clone();
        assert_eq!((def.midi_slot_count(), def.slot_index("clip.stop")), (def.slot_count() + 9, Some(def.slot_count() + 8)));
        let clip = def.slot_index("clip").unwrap();
        let values = |s: &Session| (s.patch.modules[0].values[clip], s.patch.modules[1].values[clip]);
        s.apply(Command::LaunchColumn(0)).unwrap();
        assert_eq!(values(&s), (1.0, 1.0));
        // Bank 2 has no clip 2 and keeps playing clip 1.
        s.apply(Command::LaunchColumn(1)).unwrap();
        assert_eq!((values(&s), s.undo_label().as_deref()), ((2.0, 1.0), Some("Launch column 2")));
        // A MIDI pad learned to Stop stops bank 1 on press.
        s.apply(Command::LearnMode(true)).unwrap();
        s.apply(Command::LearnTarget(ModuleId(1), (def.slot_count() + 8) as u16)).unwrap();
        midi(&mut s, &[127]);
        s.apply(Command::LearnMode(false)).unwrap();
        midi(&mut s, &[0]);
        assert_eq!(values(&s).0, 2.0);
        midi(&mut s, &[127]);
        assert_eq!(values(&s).0, 0.0);
        s.apply(Command::LaunchClip { module: ModuleId(2), clip: 2 }).unwrap();
        assert_eq!((values(&s).1, s.status.as_str()), (1.0, "Clip 2 of Clip Bank is empty"));
    }

    #[test]
    fn edit_warp_opens_outputs_and_clears_with_the_module() {
        let mut s = session_with("output");
        s.apply(Command::EditWarp(ModuleId(1))).unwrap();
        assert_eq!((s.warp_edit, s.output_open), (Some(ModuleId(1)), true));
        s.apply(Command::EditWarp(ModuleId(1))).unwrap();
        assert_eq!((s.warp_edit, s.output_open), (None, true));
        s.apply(Command::EditWarp(ModuleId(1))).unwrap();
        s.apply(Command::ToggleOutput).unwrap();
        assert_eq!((s.warp_edit, s.output_open), (None, false));
        s.apply(Command::EditWarp(ModuleId(1))).unwrap();
        s.apply(Command::Edit(Edit::Remove(ModuleId(1)))).unwrap();
        assert_eq!(s.warp_edit, None);
        // One corner drag is one undo step.
        add(&mut s, "output", None);
        let t0 = Instant::now();
        for (k, corners) in ["0.1 0 1 0 1 1 0 1", "0.2 0 1 0 1 1 0 1"].into_iter().enumerate() {
            let edit = Edit::SetSetting { module: ModuleId(2), key: WARP_KEY.into(), value: corners.into() };
            s.apply_at(Command::Edit(edit), t0 + Duration::from_millis(k as u64 * 100)).unwrap();
        }
        s.apply(Command::Undo).unwrap();
        assert_eq!(s.patch.module(ModuleId(2)).unwrap().setting(WARP_KEY), "");
    }

    #[test]
    fn slow_taps_still_make_one_tempo_step() {
        let mut s = session_with("ramps");
        let t0 = Instant::now();
        // 1.5 s apart: more than a knob gesture's second, less than the two that end a count.
        for k in 0..4u64 { s.apply_at(Command::Tap, t0 + Duration::from_millis(k * 1500)).unwrap(); }
        assert!((s.patch.bpm - 40.0).abs() < 0.01, "{}", s.patch.bpm);
        assert_eq!(s.undo_label().as_deref(), Some("Change tempo"));
        s.apply(Command::Undo).unwrap();
        assert_eq!((s.patch.bpm, s.undo_label().as_deref()), (120.0, Some("Add Ramps")));
    }

    #[test]
    fn recording_follows_the_engine_from_start_to_idle() {
        let mut s = session_with("ramps");
        let recording = |name: &str| EngineEvent::Recording { path: name.into(), note: None };
        let stopped = |name: &str, error: Option<&str>| EngineEvent::RecordingStopped { path: name.into(), error: error.map(str::to_owned) };
        assert_eq!(s.record, RecordState::Idle);
        s.toggle_recording(false).unwrap();
        assert_eq!((s.record, s.record.active(), s.record.busy()), (RecordState::Starting, true, true));
        s.engine_event(recording("a.mp4"));
        assert_eq!(s.record, RecordState::Recording);
        // A file that ends while the recording goes on changes only the message.
        s.engine_event(EngineEvent::RecordingSplit { path: "a.mp4".into(), error: None });
        assert_eq!((s.record, s.status.as_str()), (RecordState::Recording, "Recorded a.mp4"));
        s.toggle_recording(false).unwrap();
        assert_eq!((s.record, s.record.active(), s.record.busy()), (RecordState::Finishing, false, true));
        // Another press and a late "recording" event leave it finishing.
        s.toggle_recording(true).unwrap();
        s.engine_event(recording("b.mp4"));
        assert_eq!((s.record, s.status.as_str()), (RecordState::Finishing, "Finishing the recording…"));
        s.engine_event(stopped("a.mp4", Some("disk full")));
        assert_eq!((s.record, s.status.as_str()), (RecordState::Idle, "Recording failed: disk full"));
        s.toggle_recording(false).unwrap();
        s.engine_event(recording("c.mp4"));
        s.engine_event(stopped("c.mp4", None));
        assert_eq!((s.record, s.status.as_str()), (RecordState::Idle, "Recorded c.mp4"));
        // Stopped before the engine answered: it reports the recording cancelled.
        s.toggle_recording(true).unwrap();
        s.toggle_recording(true).unwrap();
        assert_eq!(s.record, RecordState::Finishing);
        s.engine_event(EngineEvent::RecordingCancelled);
        assert_eq!((s.record, s.status.as_str()), (RecordState::Idle, "Recording cancelled"));
        // A running export keeps a recording from starting.
        s.export = Some(ExportState::Starting);
        assert!(s.toggle_recording(false).is_err());
        assert_eq!(s.record, RecordState::Idle);
    }

    #[test]
    fn a_cancelling_export_ignores_progress_and_a_lost_engine_ends_both_jobs() {
        let mut s = session_with("ramps");
        s.export = Some(ExportState::Starting);
        s.engine_event(EngineEvent::ExportProgress { completed: 1, total: 9 });
        assert_eq!(s.export, Some(ExportState::Rendering { completed: 1, total: 9 }));
        s.export = Some(ExportState::Cancelling);
        s.engine_event(EngineEvent::ExportProgress { completed: 2, total: 9 });
        assert_eq!(s.export, Some(ExportState::Cancelling));
        s.record = RecordState::Recording;
        s.engine_lost();
        assert_eq!((s.export, s.record, s.engine.is_none()), (None, RecordState::Idle, true));
    }

    #[test]
    fn opening_a_patch_leaves_nothing_of_the_old_one_armed() {
        let dir = TempDir::new("open");
        let mut s = session_with("ramps");
        s.apply(Command::Edit(Edit::SetQuantize(vbash_core::patch::Quantize::Bar))).unwrap();
        s.apply(Command::ToggleSceneStore).unwrap();
        s.apply(Command::Scene(0)).unwrap();
        // The other patch has the same scene, but its knob stands elsewhere.
        let mut other = s.patch.clone();
        other.modules[0].values[0] = 0.4;
        let other_path = dir.path().join("other.vbash");
        std::fs::write(&other_path, other.to_json()).unwrap();
        s.apply(set(1, 0, 0.3)).unwrap();
        let t0 = Instant::now();
        s.clock = Tempo::new(120.0, t0);
        s.request_scene(0, t0 + Duration::from_millis(2500)).unwrap();
        assert!(s.pending_scene.is_some());
        s.apply(Command::LearnCc(ModuleId(1))).unwrap();
        s.apply(Command::ToggleSceneStore).unwrap();
        s.apply(Command::Open(other_path)).unwrap();
        assert_eq!((s.pending_scene, s.cc_learn, s.scene_store), (None, None, false));
        s.tick(t0 + Duration::from_millis(4000));
        assert_eq!((s.patch.modules[0].values[0], s.scene), (0.4, None));
    }

    #[test]
    fn a_learned_binding_is_its_own_undo_step() {
        let mut s = session_with("ramps");
        add(&mut s, "oscillator", None);
        s.apply(Command::Edit(Edit::Connect { from: (ModuleId(1), 0), to: (ModuleId(2), 0) })).unwrap();
        s.apply(Command::LearnMode(true)).unwrap();
        s.apply(Command::LearnTarget(ModuleId(1), 0)).unwrap();
        midi(&mut s, &[1]);
        s.apply(Command::LearnTarget(ModuleId(2), 0)).unwrap();
        s.apply(Command::Osc(OscMessage { address: "/a".into(), value: Some(0.5) })).unwrap();
        assert_eq!((s.patch.midi.len(), s.patch.osc.len(), s.undo_label().as_deref()), (1, 1, Some("Bind")));
        s.apply(Command::Undo).unwrap();
        assert_eq!((s.patch.midi.len(), s.patch.osc.len(), s.patch.cables.len()), (1, 0, 1));
        s.apply(Command::Undo).unwrap();
        assert_eq!((s.patch.midi.len(), s.patch.cables.len()), (0, 1));
        s.apply(Command::Redo).unwrap();
        assert_eq!(s.patch.midi.len(), 1);
    }

    #[test]
    fn undo_and_redo_after_a_shader_reload_keep_the_new_definition() {
        let dir = TempDir::new("modules");
        let source = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../engine/modules/ramps.wgsl")).unwrap();
        let mine = source.replacen("id = \"ramps\"", "id = \"mine\"", 1);
        let file = dir.path().join("mine.wgsl");
        std::fs::write(&file, &mine).unwrap();
        let mut s = Session::new(None, dir.path().to_path_buf(), None);
        add(&mut s, "mine", None);
        s.apply(set(1, 0, 0.2)).unwrap();
        s.apply(Command::Undo).unwrap();
        std::fs::write(&file, mine.replacen("name = \"Ramps\"", "name = \"Mine 2\"", 1)).unwrap();
        s.apply(Command::ModulesChanged(vec![file])).unwrap();
        let current = s.registry.get("mine").unwrap();
        assert_eq!(current.name, "Mine 2");
        assert!(Arc::ptr_eq(&s.patch.modules[0].def, &current));
        s.apply(Command::Redo).unwrap();
        assert!(Arc::ptr_eq(&s.patch.modules[0].def, &current));
        s.apply(Command::Undo).unwrap();
        assert!(Arc::ptr_eq(&s.patch.modules[0].def, &current));
    }

    #[test]
    fn a_failing_multi_edit_leaves_the_patch_as_it_was() {
        let mut s = session_with("ramps");
        s.modified = false;
        let (before, steps) = (s.patch.clone(), s.history.undo.len());
        let now = Instant::now();
        let result = s.record("Two edits".into(), None, now, |s| {
            s.edit(Edit::SetParam { module: ModuleId(1), slot: 0, value: 0.3 }, now)?;
            s.edit(Edit::Remove(ModuleId(9)), now)
        });
        assert_eq!(result.unwrap_err(), UNKNOWN);
        assert!(same(&before, &s.patch));
        assert_eq!((s.modified, s.history.undo.len()), (false, steps));
    }

    #[test]
    fn a_program_swap_ends_the_morph_of_its_knobs() {
        let mut s = session_with("ramps");
        s.apply(Command::AddProgram { family: Family::Gen, position: None }).unwrap();
        let program = ModuleId(2);
        let c = s.patch.module(program).unwrap().def.slot_index("c").unwrap() as u16;
        let def = s.patch.module(program).unwrap().def.clone();
        let spec = def.slot_spec(usize::from(c));
        let value = |s: &Session| s.patch.module(program).unwrap().values[usize::from(c)];
        s.apply(set(2, c, spec.min)).unwrap();
        s.apply(Command::ToggleSceneStore).unwrap();
        s.apply(Command::Scene(0)).unwrap();
        s.apply(set(2, c, spec.max)).unwrap();
        s.apply(Command::Edit(Edit::SetMorph(10.0))).unwrap();
        let t0 = Instant::now();
        s.recall_scene(0, t0).unwrap();
        s.tick(t0 + Duration::from_secs(1));
        assert!(value(&s) < spec.max);
        s.apply(Command::Program { module: program, action: 1 }).unwrap();
        let swapped = s.patch.module(program).unwrap().values.clone();
        s.tick(t0 + Duration::from_secs(9));
        assert_eq!(s.patch.module(program).unwrap().values, swapped);
    }

    #[test]
    fn references_to_a_removed_module_are_dropped() {
        let mut s = session_with("ramps");
        add(&mut s, "midi", None);
        s.apply(Command::LearnMode(true)).unwrap();
        // A target on the patch itself (a scene button) is not a module.
        s.apply(Command::LearnTarget(PATCH, 1)).unwrap();
        s.apply(set(1, 0, 0.1)).unwrap();
        assert_eq!(s.learn, Some((PATCH, 1)));
        s.apply(Command::LearnTarget(ModuleId(1), 0)).unwrap();
        s.apply(Command::LearnCc(ModuleId(2))).unwrap();
        s.encoder_positions.insert((ModuleId(1), 0), 0.5);
        s.module_errors.insert(ModuleId(1), "bad".into());
        s.module_errors.insert(ModuleId(2), "bad".into());
        s.apply(Command::Edit(Edit::Remove(ModuleId(1)))).unwrap();
        assert_eq!((s.learn, s.cc_learn), (None, Some(ModuleId(2))));
        assert!(s.encoder_positions.is_empty());
        assert_eq!(s.module_errors.keys().collect::<Vec<_>>(), [&ModuleId(2)]);
        s.apply(Command::Edit(Edit::Remove(ModuleId(2)))).unwrap();
        assert_eq!((s.cc_learn, s.module_errors.len()), (None, 0));
    }

    #[test]
    fn modified_tracks_the_difference_from_the_saved_patch() {
        let dir = TempDir::new("modified");
        let mut s = session_with("ramps");
        s.apply(Command::SaveAs(dir.path().join("a"))).unwrap();
        assert!(!s.modified);
        // An edit that changes nothing is no change.
        s.apply(set(1, 0, 0.0)).unwrap();
        assert!(!s.modified);
        s.apply(set(1, 0, 0.4)).unwrap();
        assert!(s.modified);
        s.apply(Command::Undo).unwrap();
        assert!(!s.modified);
        s.apply(Command::Redo).unwrap();
        assert!(s.modified);
        s.apply(Command::Save).unwrap();
        assert!(!s.modified);
        s.apply(Command::Undo).unwrap();
        assert!(s.modified);
    }

    #[test]
    fn save_as_appends_vbash_to_a_foreign_suffix() {
        let mut path = PathBuf::from("set.v2");
        assert!(ensure_vbash(&mut path));
        assert_eq!(path, Path::new("set.v2.vbash"));
        assert!(!ensure_vbash(&mut path));
        let mut bare = PathBuf::from("/x/set");
        assert!(ensure_vbash(&mut bare));
        assert_eq!(bare, Path::new("/x/set.vbash"));
        let dir = TempDir::new("save-as");
        let mut s = session_with("ramps");
        s.apply(Command::SaveAs(dir.path().join("set.v2"))).unwrap();
        assert_eq!(s.path.as_deref(), Some(dir.path().join("set.v2.vbash").as_path()));
        assert!(dir.path().join("set.v2.vbash").is_file() && !dir.path().join("set.vbash").exists());
    }

    #[test]
    fn a_write_replaces_the_file_whole_or_not_at_all() {
        let dir = TempDir::new("atomic");
        let file = dir.path().join("p.vbash");
        std::fs::write(&file, "old").unwrap();
        write_atomic(&file, b"new").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
        // A target that cannot be replaced stays, and no temp file is left beside it.
        let folder = dir.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        assert!(write_atomic(&folder, b"x").is_err());
        let mut names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        names.sort();
        assert_eq!(names, ["folder", "p.vbash"]);
    }

    #[test]
    fn a_relative_patch_path_is_stored_absolute() {
        // Cargo runs the tests in the package folder.
        let mut names: Vec<_> = std::fs::read_dir("../../examples").unwrap().flatten().map(|e| e.file_name())
            .filter(|n| Path::new(n).extension().is_some_and(|e| e == "vbash")).collect();
        names.sort();
        let relative = Path::new("../../examples").join(&names[0]);
        let mut s = Session::new(None, std::env::temp_dir().join("vbash-no-user-modules"), None);
        s.examples_dir = None;
        s.apply(Command::Open(relative.clone())).unwrap();
        let absolute = std::path::absolute(&relative).unwrap();
        assert!(absolute.is_absolute());
        assert_eq!((s.path.as_deref(), s.patch_dir.as_deref(), s.recent.first()), (Some(absolute.as_path()), absolute.parent(), Some(&absolute)));
    }

    #[test]
    fn unreadable_settings_are_kept_once_before_they_are_replaced() {
        let dir = TempDir::new("settings");
        let (settings, modules) = (dir.path().join("settings.json"), std::env::temp_dir().join("vbash-no-user-modules"));
        let backup = dir.path().join("settings.json.bak");
        std::fs::write(&settings, "{\"fps\": \"fast\"}").unwrap();
        let mut s = Session::new(Some(settings.clone()), modules.clone(), None);
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "{\"fps\": \"fast\"}");
        assert!(s.status.contains("settings.json.bak"), "{}", s.status);
        s.apply(Command::SetUpdateChecks(false)).unwrap();
        serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        // A second unreadable file does not replace the first copy.
        std::fs::write(&settings, "garbage").unwrap();
        let _ = Session::new(Some(settings), modules, None);
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "{\"fps\": \"fast\"}");
    }

    #[test]
    fn a_scene_button_stores_while_store_is_armed() {
        let mut s = session_with("ramps");
        s.apply(Command::LearnMode(true)).unwrap();
        s.apply(Command::LearnTarget(PATCH, 1)).unwrap();
        midi(&mut s, &[127]);
        s.apply(Command::LearnMode(false)).unwrap();
        s.apply(Command::ToggleSceneStore).unwrap();
        midi(&mut s, &[0, 127]);
        assert!(s.patch.scenes.get(1).is_some_and(Option::is_some));
        assert_eq!((s.scene_store, s.scene, s.status.as_str()), (false, Some(1), "Stored scene 2"));
    }

    #[test]
    fn a_timeline_that_cannot_be_read_is_never_overwritten() {
        let mut s = session_with("timeline");
        let module = ModuleId(1);
        let broken = "{\"lanes\": ";
        s.apply(Command::Edit(Edit::SetSetting { module, key: TIMELINE_KEY.into(), value: broken.into() })).unwrap();
        let insert = Command::InsertTimelineClips { module, lane: 0, start: 0.0, files: vec![("a.mov".into(), 3.0)], lengths: Vec::new() };
        assert!(s.apply(insert).unwrap_err().contains("cannot be read"));
        let delete = Command::TimelineEdit { module, edit: TimelineEdit::Delete { lane: 0, index: 0 }, lengths: Vec::new() };
        assert!(s.apply(delete).unwrap_err().contains("cannot be read"));
        assert!(s.timeline_sources(module, 0).unwrap_err().contains("cannot be read"));
        assert_eq!(s.timeline(module).unwrap(), broken);
    }
}
