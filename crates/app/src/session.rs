// SPDX-License-Identifier: GPL-3.0-only

//! The app state without GPUI: the patch, the module registry, the engine,
//! the open file, MIDI learn, and the settings file.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use vbash_core::patch::{Change, Edit, MidiBinding, ModuleId, Patch};
use vbash_engine::{registry::Registry, Engine, EngineEvent, EngineMsg, Format};

#[derive(Clone, Debug)]
pub enum Command {
    Edit(Edit),
    New,
    Open(PathBuf),
    Save,
    SaveAs(PathBuf),
    SetFormat(Format),
    ToggleOutput,
    ToggleRecording,
    LearnMode(bool),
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
}

pub const NO_GPU: &str = "No GPU adapter found";

pub struct Session {
    pub patch: Patch,
    pub registry: Registry,
    pub engine: Option<Engine>,
    pub path: Option<PathBuf>,
    pub modified: bool,
    pub format: Format,
    pub learning: bool,
    pub learn: Option<(ModuleId, u16)>,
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
        let status = if engine.is_none() { NO_GPU.to_owned() } else { String::new() };
        let mut session = Session { patch: Patch::default(), registry: Registry::load(&modules_dir), engine, path: None,
            modified: false, format, learning: false, learn: None, recording: false, output_open: false, status,
            module_errors: HashMap::new(), modules_dir, settings_path };
        session.send(EngineMsg::SetFormat(format));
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
                if !on { self.learn = None; }
            }
            Command::LearnTarget(module, slot) => {
                if self.learning { self.learn = Some((module, slot)); }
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
        match self.patch.apply(edit)? {
            Change::Structure => self.load(),
            Change::Param { module, slot, value } => self.send(EngineMsg::SetParam { module, slot, value }),
            Change::Meta => (),
        }
        self.modified = true;
        Ok(())
    }

    fn midi(&mut self, channel: u8, cc: u8, value: u8) -> Result<(), String> {
        if self.learning {
            if let Some((module, slot)) = self.learn { self.edit(Edit::Bind(MidiBinding { channel, cc, module, slot }))?; }
            return Ok(());
        }
        let targets: Vec<(ModuleId, u16, f32)> = self.patch.midi.iter().filter(|b| (b.channel, b.cc) == (channel, cc))
            .filter_map(|b| {
                let spec = self.patch.module(b.module)?.def.slot_spec(usize::from(b.slot));
                Some((b.module, b.slot, spec.from_unit(f32::from(value) / 127.0)))
            }).collect();
        for (module, slot, value) in targets { self.edit(Edit::SetParam { module, slot, value })?; }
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
            last_patch: self.path.clone() };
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
            EngineEvent::Recording { path } => {
                self.recording = true;
                self.status = format!("Recording to {}", path.display());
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
