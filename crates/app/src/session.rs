// SPDX-License-Identifier: GPL-3.0-only

//! The app state without GPUI: the patch, the module registry, the engine,
//! the open file, MIDI learn, and the settings file.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use vbash_core::{def::PortKind, patch::{Change, Edit, MidiBinding, ModuleId, Patch}};
use vbash_engine::{registry::Registry, Engine, EngineEvent, EngineMsg, Format};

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
    LearnMode(bool),
    /// Switches the learn target's binding between absolute and relative.
    ToggleRelative,
    LearnTarget(ModuleId, u16),
    ClearBinding,
    Midi { channel: u8, cc: u8, value: u8 },
    ModulesChanged(Vec<PathBuf>),
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Settings {
    width: Option<u32>,
    height: Option<u32>,
    fps: Option<u32>,
    last_patch: Option<PathBuf>,
    audio_device: Option<String>,
}

pub const NO_GPU: &str = "No GPU adapter found";

/// The amount a control output (audio, LFO) starts with on a CV jack: a quarter of the param's range.
const CONTROL_AMOUNT: f32 = 0.25;

/// How far one encoder tick turns a knob: 200 ticks sweep the whole range.
const RELATIVE_STEP: f32 = 1.0 / 200.0;

/// The ticks of a relative encoder value: 1..63 turn up, 65..127 turn down by 128 − value.
fn relative_steps(value: u8) -> i32 { i32::from(value) - if value >= 64 { 128 } else { 0 } }

pub struct Session {
    pub patch: Patch,
    pub registry: Registry,
    pub engine: Option<Engine>,
    pub path: Option<PathBuf>,
    pub modified: bool,
    pub format: Format,
    /// The audio input: a device name, empty for the default input, or "System output".
    pub audio_device: String,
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
        let status = if engine.is_none() { NO_GPU.to_owned() } else { String::new() };
        let mut session = Session { patch: Patch::default(), registry: Registry::load(&modules_dir), engine, path: None,
            modified: false, format, audio_device, learning: false, learn: None, learn_last: None, encoder_positions: HashMap::new(),
            recording: false, output_open: false, status, module_errors: HashMap::new(), modules_dir, settings_path };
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
            Command::Edit(edit) => self.edit(edit)?,
            Command::New => {
                self.patch = Patch::default();
                self.path = None;
                self.modified = false;
                self.module_errors.clear();
                self.learn = None;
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
            Command::ToggleOutput => {
                self.output_open = !self.output_open;
                self.send(EngineMsg::FullReadback(self.output_open));
            }
            Command::ToggleRecording => {
                if self.engine.is_none() { return Err(NO_GPU.into()); }
                if self.recording {
                    self.send(EngineMsg::StopRecording);
                    self.status = "Finishing the recording…".into();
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
            Command::Midi { channel, cc, value } => self.midi(channel, cc, value)?,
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

    fn midi(&mut self, channel: u8, cc: u8, value: u8) -> Result<(), String> {
        if self.learning {
            let Some((module, slot)) = self.learn else { return Ok(()) };
            // Absolute controls send only when their value changes, so a repeat is an endless encoder.
            let repeat = self.learn_last == Some((channel, cc, value));
            let known = self.patch.binding(module, slot).is_some_and(|b| (b.channel, b.cc) == (channel, cc) && b.relative);
            self.learn_last = Some((channel, cc, value));
            return self.edit(Edit::Bind(MidiBinding { channel, cc, module, slot, relative: repeat || known }));
        }
        let targets: Vec<(ModuleId, u16, f32, Option<f32>)> = self.patch.midi.iter().filter(|b| (b.channel, b.cc) == (channel, cc))
            .filter_map(|b| {
                let module = self.patch.module(b.module)?;
                let slot = usize::from(b.slot);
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
        Ok(())
    }

    fn open(&mut self, path: &Path) -> Result<(), String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let patch = Patch::from_json(&text, |kind| self.registry.get(kind))?;
        self.patch = patch;
        self.path = Some(path.to_owned());
        self.modified = false;
        self.module_errors.clear();
        self.learn = None;
        Ok(())
    }

    fn write(&mut self, path: &Path) -> Result<(), String> {
        std::fs::write(path, self.patch.to_json()).map_err(|e| format!("{}: {e}", path.display()))?;
        self.modified = false;
        self.status = format!("Saved {}", path.display());
        Ok(())
    }

    fn save_settings(&self) {
        let Some(path) = &self.settings_path else { return };
        let settings = Settings { width: Some(self.format.width), height: Some(self.format.height), fps: Some(self.format.fps),
            last_patch: self.path.clone(), audio_device: Some(self.audio_device.clone()) };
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

    /// `vbash — name`, with `*` when modified.
    pub fn title(&self) -> String {
        let name = self.path.as_deref().and_then(|p| p.file_name()).map_or("Untitled".into(), |n| n.to_string_lossy());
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
        for &value in values { session.apply(Command::Midi { channel: 0, cc: 71, value }).unwrap(); }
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
        s.apply(Command::Midi { channel: 0, cc: 71, value: 1 }).unwrap();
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
}
