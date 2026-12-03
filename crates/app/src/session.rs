// SPDX-License-Identifier: GPL-3.0-only

//! The app state without GPUI: the patch, the module registry, the engine,
//! the open file, MIDI learn, and the settings file.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

use serde::{Deserialize, Serialize};
use vbash_core::{
    def::{Family, PortKind, SettingKind},
    patch::{Change, Edit, MidiBinding, ModuleId, OscBinding, Patch, MAX_MORPH, MORPH_SLOT, PATCH, SCENES},
};
use vbash_engine::{registry::Registry, Engine, EngineEvent, EngineMsg, Format, MidiEvent, OscMessage};

#[derive(Clone, Debug)]
pub enum Command {
    Edit(Edit),
    New,
    Open(PathBuf),
    Save,
    SaveAs(PathBuf),
    SetFormat(Format),
    /// The audio input every audio-reactive module hears.
    SetAudioDevice(String),
    ToggleOutput,
    ToggleRecording,
    /// Rewinds every movie and records from its first frame; stops a running recording like [`Command::ToggleRecording`].
    RecordFromStart,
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
    pub modified: bool,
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
    pub recording: bool,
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
    /// Where the Open and Save As dialogs start: the last patch's folder.
    pub patch_dir: Option<PathBuf>,
    /// Where module file dialogs start: the last picked file's folder.
    pub file_dir: Option<PathBuf>,
    /// The bundled examples, for "Open examples…".
    pub examples_dir: Option<PathBuf>,
    /// The file name of the example the patch was opened from. Examples open as unsaved copies, so Save asks
    /// where to save instead of writing into the app (signed on macOS, read-only in the AppImage).
    pub example: Option<String>,
}

/// A scene recall in progress: each knob goes from `from` to `to` over `seconds`.
struct Morph {
    targets: Vec<(ModuleId, u16, f32, f32)>,
    started: Instant,
    seconds: f32,
}

impl Session {
    pub fn new(settings_path: Option<PathBuf>, modules_dir: PathBuf, engine: Option<Engine>) -> Session {
        let settings: Settings = settings_path.as_ref().and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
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
        let mut session = Session { patch: Patch::default(), registry: Registry::load(&modules_dir), engine, path: None,
            modified: false, format, audio_device, osc_port, learning: false, learn: None, learn_last: None,
            encoder_positions: HashMap::new(),
            recording: false, output_open: false, status, module_errors: HashMap::new(), modules_dir, settings_path,
            rng: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) | 1,
            cc_learn: None, scene: None, scene_store: false, morph: None, patch_dir, file_dir: settings.file_dir,
            examples_dir: find_examples(), example: None };
        session.send(EngineMsg::SetFormat(format));
        session.send(EngineMsg::SetAudioDevice(session.audio_device.clone()));
        if let Some(path) = settings.last_patch.filter(|p| p.exists()) {
            if let Err(error) = session.open(&path) { session.status = error; }
        }
        session.load();
        session
    }

    fn send(&self, msg: EngineMsg) {
        if let Some(engine) = &self.engine { engine.send(msg); }
    }

    fn load(&self) { self.send(EngineMsg::Load(Arc::new(self.patch.clone()))); }

    pub fn apply(&mut self, cmd: Command) -> Result<(), String> {
        match cmd {
            Command::Edit(edit) => {
                let file_dir = self.file_setting_dir(&edit);
                self.edit(edit)?;
                if let Some(dir) = file_dir {
                    self.file_dir = Some(dir);
                    self.save_settings();
                }
            }
            Command::New => {
                self.patch = Patch::default();
                self.path = None;
                self.example = None;
                self.modified = false;
                self.module_errors.clear();
                self.learn = None;
                self.scene = None;
                self.morph = None;
                self.load();
            }
            Command::Open(path) => {
                self.open(&path)?;
                self.load();
                self.save_settings();
            }
            Command::Save => {
                let path = self.path.clone().ok_or("Choose a file with Save As")?;
                self.write(&path)?;
            }
            Command::SaveAs(path) => {
                let path = if path.extension().is_some_and(|e| e == "vbash") { path } else { path.with_extension("vbash") };
                self.write(&path)?;
                self.path = Some(path);
                self.example = None;
                self.patch_dir = self.path.as_deref().and_then(Path::parent).map(Path::to_path_buf);
                self.save_settings();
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
            }
            toggle @ (Command::ToggleRecording | Command::RecordFromStart) => {
                if self.engine.is_none() { return Err(NO_GPU.into()); }
                if self.recording {
                    self.send(EngineMsg::StopRecording);
                    self.status = "Finishing the recording…".into();
                } else if matches!(toggle, Command::RecordFromStart) {
                    self.send(EngineMsg::StartRecordingFromStart(vbash_engine::recording_path()));
                } else {
                    self.send(EngineMsg::StartRecording(vbash_engine::recording_path()));
                }
                self.recording = !self.recording;
            }
            Command::LearnMode(on) => {
                self.learning = on;
                self.learn_last = None;
                if !on { self.learn = None; }
            }
            Command::ToggleRelative => {
                let binding = self.learn.and_then(|(module, slot)| self.patch.binding(module, slot).copied());
                if let Some(binding) = binding { self.edit(Edit::Bind(MidiBinding { relative: !binding.relative, ..binding }))?; }
            }
            Command::LearnTarget(module, slot) => {
                if self.learning {
                    self.learn = Some((module, slot));
                    self.learn_last = None;
                }
            }
            Command::ClearBinding => {
                if let Some((module, slot)) = self.learn { self.edit(Edit::Unbind { module, slot })?; }
            }
            Command::Midi(event) => {
                self.send(EngineMsg::Midi(event));
                if !event.is_cc() { return Ok(()); }
                match self.cc_learn.take() {
                    Some(module) => {
                        let slots = self.patch.module(module).map(|m| (m.def.slot_index("cc"), m.def.slot_index("channel")));
                        if let Some((Some(cc), Some(channel))) = slots {
                            self.edit(Edit::SetParam { module, slot: cc as u16, value: f32::from(event.data1) })?;
                            self.edit(Edit::SetParam { module, slot: channel as u16, value: f32::from(event.channel + 1) })?;
                            self.status = format!("MIDI: CC{} on channel {}", event.data1, event.channel + 1);
                        }
                    }
                    None => self.midi(event.channel, event.data1, event.data2)?,
                }
            }
            Command::LearnCc(module) => self.cc_learn = if self.cc_learn == Some(module) { None } else { Some(module) },
            Command::Osc(message) => self.osc(message)?,
            Command::ModulesChanged(paths) => {
                for path in paths {
                    match self.registry.reload_file(&path) {
                        Some(def) => {
                            self.status = format!("Reloaded {}", def.name);
                            self.patch.redefine(def);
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
                self.edit(Edit::Add { kind, position })?;
            }
            Command::Program { module, action } => self.program(module, action)?,
            Command::Scene(k) if self.scene_store => {
                self.scene_store = false;
                self.edit(Edit::StoreScene(k))?;
                self.scene = Some(k);
                self.status = format!("Stored scene {}", k + 1);
            }
            Command::Scene(k) => self.recall_scene(k, Instant::now())?,
            Command::ToggleSceneStore => self.scene_store = !self.scene_store,
        }
        Ok(())
    }

    fn edit(&mut self, edit: Edit) -> Result<(), String> {
        let gentle = match &edit { Edit::Connect { from, to } => self.untouched_control_amount(*from, *to), _ => None };
        match self.patch.apply(edit)? {
            Change::Structure => self.load(),
            Change::Param { module, slot, value } => self.send(EngineMsg::SetParam { module, slot, value }),
            Change::Meta => (),
        }
        self.modified = true;
        if let Some((module, slot)) = gentle { self.edit(Edit::SetParam { module, slot, value: CONTROL_AMOUNT })?; }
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
    fn program(&mut self, module: ModuleId, action: usize) -> Result<(), String> {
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
        self.edit(Edit::Swap { module, kind })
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

    /// Moves a running morph to `now`; the frame loop calls it.
    pub fn tick(&mut self, now: Instant) {
        let Some(morph) = &self.morph else { return };
        let t = if morph.seconds <= 0.0 { 1.0 } else { (now.saturating_duration_since(morph.started).as_secs_f32() / morph.seconds).min(1.0) };
        let values: Vec<_> = morph.targets.iter().filter_map(|&(module, slot, from, to)| {
            let spec = self.patch.module(module)?.def.slot_spec(usize::from(slot));
            // Choices and integers switch halfway; the rest moves evenly in knob space, so log knobs morph smoothly.
            let value = if spec.integer { if t < 0.5 { from } else { to } }
                else { spec.from_unit(spec.to_unit(from) + (spec.to_unit(to) - spec.to_unit(from)) * t) };
            Some((module, slot, value))
        }).collect();
        for (module, slot, value) in values { let _ = self.edit(Edit::SetParam { module, slot, value }); }
        if t >= 1.0 { self.morph = None; }
    }

    /// A MIDI or OSC message for the patch itself: `value` 0..1 for absolute controls, or relative encoder `steps`.
    fn patch_action(&mut self, slot: u16, value: f32, steps: Option<i32>) -> Result<(), String> {
        if slot == MORPH_SLOT {
            let seconds = match steps { Some(steps) => self.patch.morph_seconds + steps as f32 * MORPH_STEP, None => value * MAX_MORPH };
            return self.edit(Edit::SetMorph(seconds));
        }
        let pressed = match steps { Some(steps) => steps != 0, None => value >= 0.5 };
        if pressed && usize::from(slot) < SCENES { self.recall_scene(usize::from(slot), Instant::now())?; }
        Ok(())
    }

    /// Sends an OSC message to OSC modules; it binds the learn target while learning, else moves bound knobs.
    fn osc(&mut self, message: OscMessage) -> Result<(), String> {
        self.send(EngineMsg::Osc(message.clone()));
        let Some(value) = message.value else { return Ok(()) };
        if self.learning {
            let Some((module, slot)) = self.learn else { return Ok(()) };
            self.status = format!("OSC {} learned", message.address);
            return self.edit(Edit::BindOsc(OscBinding { address: message.address, module, slot }));
        }
        let actions: Vec<u16> = self.patch.osc.iter().filter(|b| b.address == message.address && b.module == PATCH).map(|b| b.slot).collect();
        for slot in actions { self.patch_action(slot, value, None)?; }
        let targets: Vec<(ModuleId, u16)> = self.patch.osc.iter().filter(|b| b.address == message.address)
            .map(|b| (b.module, b.slot)).collect();
        for (module, slot) in targets {
            let Some(def) = self.patch.module(module).map(|m| m.def.clone()) else { continue };
            match def.program_action(usize::from(slot)) {
                Some(action) => if value >= 0.5 { self.program(module, action)? },
                None => self.edit(Edit::SetParam { module, slot, value: def.slot_spec(usize::from(slot)).from_unit(value) })?,
            }
        }
        Ok(())
    }

    fn midi(&mut self, channel: u8, cc: u8, value: u8) -> Result<(), String> {
        if self.learning {
            let Some((module, slot)) = self.learn else { return Ok(()) };
            // Absolute controls send only when their value changes, so a repeat is an endless encoder.
            let repeat = self.learn_last == Some((channel, cc, value));
            let known = self.patch.binding(module, slot).is_some_and(|b| (b.channel, b.cc) == (channel, cc) && b.relative);
            self.learn_last = Some((channel, cc, value));
            return self.edit(Edit::Bind(MidiBinding { channel, cc, module, slot, relative: repeat || known }));
        }
        let actions: Vec<(u16, bool)> = self.patch.midi.iter().filter(|b| (b.channel, b.cc) == (channel, cc) && b.module == PATCH)
            .map(|b| (b.slot, b.relative)).collect();
        for (slot, relative) in actions {
            self.patch_action(slot, f32::from(value) / 127.0, relative.then(|| relative_steps(value)))?;
        }
        let mut actions = Vec::new();
        let targets: Vec<(ModuleId, u16, f32, Option<f32>)> = self.patch.midi.iter().filter(|b| (b.channel, b.cc) == (channel, cc))
            .filter_map(|b| {
                let module = self.patch.module(b.module)?;
                let slot = usize::from(b.slot);
                if let Some(action) = module.def.program_action(slot) {
                    // Buttons act on press; encoders turned down run next and previous the other way.
                    let steps = if b.relative { relative_steps(value) } else { i32::from(value > 0) };
                    if steps != 0 { actions.push((b.module, if steps < 0 && action < 2 { 1 - action } else { action })); }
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
            self.edit(Edit::SetParam { module, slot, value })?;
        }
        for (module, action) in actions { self.program(module, action)?; }
        Ok(())
    }

    fn open(&mut self, path: &Path) -> Result<(), String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let patch = Patch::from_json(&text, |kind| self.registry.get(kind))?;
        self.patch = patch;
        let example = self.examples_dir.as_deref().is_some_and(|dir| {
            path.parent().and_then(|parent| std::fs::canonicalize(parent).ok()).as_deref() == Some(dir)
        });
        if example {
            self.path = None;
            self.example = path.file_name().map(|n| n.to_string_lossy().into_owned());
        } else {
            self.path = Some(path.to_owned());
            self.patch_dir = path.parent().map(Path::to_path_buf);
            self.example = None;
        }
        self.modified = false;
        self.module_errors.clear();
        self.learn = None;
        self.scene = None;
        self.morph = None;
        Ok(())
    }

    fn write(&mut self, path: &Path) -> Result<(), String> {
        std::fs::write(path, self.patch.to_json()).map_err(|e| format!("{}: {e}", path.display()))?;
        self.modified = false;
        self.status = format!("Saved {}", path.display());
        Ok(())
    }

    /// The folder of a file a module setting is about to take, to open the next file dialog there.
    fn file_setting_dir(&self, edit: &Edit) -> Option<PathBuf> {
        let Edit::SetSetting { module, key, value } = edit else { return None };
        let setting = self.patch.module(*module)?.def.settings.iter().find(|s| s.key == *key)?;
        if !matches!(setting.kind, SettingKind::File { .. }) { return None; }
        Path::new(value).parent().filter(|dir| !dir.as_os_str().is_empty()).map(Path::to_path_buf)
    }

    fn save_settings(&self) {
        let Some(path) = &self.settings_path else { return };
        let settings = Settings { width: Some(self.format.width), height: Some(self.format.height), fps: Some(self.format.fps),
            last_patch: self.path.clone(), audio_device: Some(self.audio_device.clone()), osc_port: Some(self.osc_port),
            patch_dir: self.patch_dir.clone(), file_dir: self.file_dir.clone() };
        if let Some(dir) = path.parent() { let _ = std::fs::create_dir_all(dir); }
        if let Ok(text) = serde_json::to_string_pretty(&settings) { let _ = std::fs::write(path, text); }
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
                self.recording = true;
                self.status = match note {
                    Some(note) => format!("Recording to {} ({note})", path.display()),
                    None => format!("Recording to {}", path.display()),
                };
            }
            EngineEvent::RecordingStopped { path, error } => {
                self.recording = false;
                self.status = match error {
                    Some(error) => format!("Recording failed: {error}"),
                    None => format!("Recorded {}", path.display()),
                };
            }
            EngineEvent::Fatal(message) => self.status = message,
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn session_with(kind: &str) -> Session {
        let mut session = Session::new(None, std::env::temp_dir().join("vbash-no-user-modules"), None);
        let def = session.registry.get(kind).unwrap();
        session.apply(Command::Edit(Edit::Add { kind: def, position: None })).unwrap();
        session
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
        connect(&mut s, (ModuleId(2), 4), "zoom");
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
        let registry = Registry::builtins();
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
        let mut loaded = 0;
        for path in std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "vbash")) {
            let text = std::fs::read_to_string(&path).unwrap();
            let patch = Patch::from_json(&text, |kind| registry.get(kind)).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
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
        let dir = std::env::temp_dir().join(format!("vbash-dirs-{}", std::process::id()));
        let patches = dir.join("patches");
        std::fs::create_dir_all(&patches).unwrap();
        let (settings, modules) = (dir.join("settings.json"), std::env::temp_dir().join("vbash-no-user-modules"));
        let mut s = Session::new(Some(settings.clone()), modules.clone(), None);
        let media = s.registry.get("media").unwrap();
        s.apply(Command::Edit(Edit::Add { kind: media, position: None })).unwrap();
        s.apply(Command::Edit(Edit::SetSetting { module: ModuleId(1), key: "path".into(), value: "/clips/night/a.mp4".into() })).unwrap();
        s.apply(Command::SaveAs(patches.join("set"))).unwrap();
        let next = Session::new(Some(settings), modules, None);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!((next.patch_dir.as_deref(), next.file_dir.as_deref()), (Some(patches.as_path()), Some(Path::new("/clips/night"))));
    }

    #[test]
    fn examples_open_as_unsaved_copies() {
        let dir = std::env::temp_dir().join(format!("vbash-examples-{}", std::process::id()));
        let (examples, patches) = (dir.join("examples"), dir.join("patches"));
        std::fs::create_dir_all(&examples).unwrap();
        std::fs::create_dir_all(&patches).unwrap();
        let mut s = session_with("lfo");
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
        // Saved elsewhere, it is the user's own patch.
        s.apply(Command::SaveAs(patches.join("mine.vbash"))).unwrap();
        assert_eq!((s.example.as_deref(), s.title().as_str()), (None, "vbash — mine.vbash"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
