// SPDX-License-Identifier: GPL-3.0-only

//! The patch: modules, cables between their jacks, and MIDI and OSC bindings,
//! with the `.vbash` JSON file format.

use std::{collections::{BTreeMap, HashSet}, sync::Arc};

use serde::{Deserialize, Serialize};

use crate::def::{ModuleDef, Native, PortKind};
use crate::timeline::{Timeline, TIMELINE_KEY};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ModuleId(pub u32);

pub const MAX_MODULES: usize = 64;
pub const MAX_CABLES: usize = 256;
/// How many scenes a patch holds.
pub const SCENES: usize = 8;
/// The patch itself as a MIDI or OSC target: slots 0..8 recall scenes 1 to 8, slot [`MORPH_SLOT`] sets the morph time,
/// [`TAP_SLOT`] taps the tempo, and [`COLUMN_SLOT`]`..`[`PATCH_SLOTS`] launch clip columns 1 to 8.
pub const PATCH: ModuleId = ModuleId(0);
pub const MORPH_SLOT: u16 = SCENES as u16;
pub const TAP_SLOT: u16 = MORPH_SLOT + 1;
/// How many clip columns the Columns buttons launch.
pub const COLUMNS: usize = 8;
pub const COLUMN_SLOT: u16 = TAP_SLOT + 1;
/// How many binding slots the patch itself has.
pub const PATCH_SLOTS: u16 = COLUMN_SLOT + COLUMNS as u16;
/// The longest scene morph, in seconds.
pub const MAX_MORPH: f32 = 10.0;
pub const DEFAULT_BPM: f32 = 120.0;
pub const MIN_BPM: f32 = 20.0;
pub const MAX_BPM: f32 = 300.0;

/// When a scene recall lands: at once, or on the next beat or bar of the tempo clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Quantize {
    #[default]
    Off,
    Beat,
    Bar,
}

impl Quantize {
    pub const ALL: [Quantize; 3] = [Self::Off, Self::Beat, Self::Bar];

    pub fn id(self) -> &'static str {
        match self { Self::Off => "off", Self::Beat => "beat", Self::Bar => "bar" }
    }

    pub fn parse(s: &str) -> Option<Self> { Self::ALL.into_iter().find(|q| q.id() == s) }

    /// The grid in beats, or `None` when recalls land at once.
    pub fn beats(self) -> Option<f64> {
        match self { Self::Off => None, Self::Beat => Some(1.0), Self::Bar => Some(4.0) }
    }
}

/// Every module's knob values at one moment, by slot name, so they survive redefinitions and program swaps.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    pub values: BTreeMap<ModuleId, BTreeMap<String, f32>>,
}

#[derive(Clone, Debug)]
pub struct Module {
    pub id: ModuleId,
    pub kind: String,
    pub def: Arc<ModuleDef>,
    /// One value per slot of the def.
    pub values: Vec<f32>,
    pub settings: BTreeMap<String, String>,
    pub position: Option<[u16; 2]>,
    /// Folded down to its title and jacks on the board.
    pub collapsed: bool,
}

impl Module {
    /// A setting's value, or its default when the patch has none.
    pub fn setting(&self, key: &str) -> &str {
        self.settings.get(key).map(String::as_str)
            .or_else(|| self.def.settings.iter().find(|s| s.key == key).map(|s| s.default.as_str()))
            .unwrap_or("")
    }

    /// Every setting, defaults filled in.
    pub fn settings_with_defaults(&self) -> BTreeMap<String, String> {
        self.def.settings.iter().map(|s| (s.key.clone(), self.setting(&s.key).to_owned())).collect()
    }
}

/// A cable from an output jack to an input jack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cable {
    pub from: (ModuleId, u8),
    pub to: (ModuleId, u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidiBinding {
    pub channel: u8,
    pub cc: u8,
    pub module: ModuleId,
    pub slot: u16,
    /// The control is an endless encoder: values from 64 up step down (128 − value), lower values step up.
    pub relative: bool,
}

/// An OSC address bound to a knob slot or a program action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OscBinding {
    pub address: String,
    pub module: ModuleId,
    pub slot: u16,
}

#[derive(Clone, Debug)]
pub struct Patch {
    pub modules: Vec<Module>,
    pub cables: Vec<Cable>,
    pub midi: Vec<MidiBinding>,
    pub osc: Vec<OscBinding>,
    pub scenes: [Option<Scene>; SCENES],
    /// How long recalling a scene takes to morph there.
    pub morph_seconds: f32,
    /// The tempo in beats per minute, [`MIN_BPM`] to [`MAX_BPM`].
    pub bpm: f32,
    /// When scene recalls land.
    pub quantize: Quantize,
    pub next_id: u32,
}

impl Default for Patch {
    fn default() -> Self {
        Self { modules: Vec::new(), cables: Vec::new(), midi: Vec::new(), osc: Vec::new(), scenes: Default::default(),
            morph_seconds: 0.0, bpm: DEFAULT_BPM, quantize: Quantize::Off, next_id: 1 }
    }
}

#[derive(Clone, Debug)]
pub enum Edit {
    Add { kind: Arc<ModuleDef>, position: Option<[u16; 2]> },
    Remove(ModuleId),
    Arrange(ModuleId, [u16; 2]),
    /// Folds a module down to its title and jacks, or opens it again.
    Collapse(ModuleId, bool),
    Connect { from: (ModuleId, u8), to: (ModuleId, u8) },
    Disconnect((ModuleId, u8)),
    SetParam { module: ModuleId, slot: u16, value: f32 },
    SetSetting { module: ModuleId, key: String, value: String },
    Bind(MidiBinding),
    /// Binds an OSC address, replacing other bindings of the address or the slot.
    BindOsc(OscBinding),
    /// Replaces a program with another of its family.
    Swap { module: ModuleId, kind: Arc<ModuleDef> },
    /// Removes the MIDI and OSC bindings of a slot.
    Unbind { module: ModuleId, slot: u16 },
    /// Stores every knob value as scene `k` (0-based).
    StoreScene(usize),
    /// The morph time in seconds, 0 to [`MAX_MORPH`].
    SetMorph(f32),
    /// The tempo in beats per minute, clamped to [`MIN_BPM`]..=[`MAX_BPM`].
    SetTempo(f32),
    SetQuantize(Quantize),
}

/// What an edit changed, for the engine.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    /// The engine needs the whole patch again.
    Structure,
    Param { module: ModuleId, slot: u16, value: f32 },
    /// Layout or MIDI bindings: nothing the engine renders.
    Meta,
    /// The tempo changed: the engine needs the clock again.
    Tempo,
}

pub const UNKNOWN: &str = "Unknown module or port";
pub const VIDEO_INTO_CONTROL: &str = "Video outputs cannot patch into control inputs";
pub const AUDIO_ONLY: &str = "Audio jacks connect only to audio jacks";
/// Output modules per patch: one window or display each.
pub const MAX_OUTPUTS: usize = 4;
pub const TOO_MANY_OUTPUTS: &str = "At most 4 Output modules per patch";
pub const FULL: &str = "The patch is full";
pub const SWAP_FAMILY: &str = "Programs can only swap within their family";

/// Whether a cable may run from an output jack to an input jack: both exist, audio meets only audio, and video stays out of control inputs.
fn connectable(modules: &[Module], from: (ModuleId, u8), to: (ModuleId, u8)) -> Result<(), &'static str> {
    let find = |id: ModuleId| modules.iter().find(|m| m.id == id);
    let source = find(from.0).and_then(|m| m.def.outputs.get(usize::from(from.1))).map(|p| p.kind).ok_or(UNKNOWN)?;
    let target = find(to.0).and_then(|m| m.def.input_jack(usize::from(to.1))).map(|(_, k)| k).ok_or(UNKNOWN)?;
    if (source == PortKind::Audio) != (target == PortKind::Audio) { return Err(AUDIO_ONLY); }
    if target == PortKind::Control && source != PortKind::Control { return Err(VIDEO_INTO_CONTROL); }
    Ok(())
}

impl Patch {
    pub fn module(&self, id: ModuleId) -> Option<&Module> { self.modules.iter().find(|m| m.id == id) }

    fn module_mut(&mut self, id: ModuleId) -> Result<&mut Module, String> {
        self.modules.iter_mut().find(|m| m.id == id).ok_or_else(|| UNKNOWN.to_owned())
    }

    /// The file key of a binding target: a module's slot name, or the patch's `scene.N`, `morph`, `tap` and `column.N`.
    pub fn slot_name(&self, module: ModuleId, slot: u16) -> Option<String> {
        if module == PATCH {
            return match slot {
                MORPH_SLOT => Some("morph".into()),
                TAP_SLOT => Some("tap".into()),
                s if usize::from(s) < SCENES => Some(format!("scene.{}", s + 1)),
                s if (COLUMN_SLOT..PATCH_SLOTS).contains(&s) => Some(format!("column.{}", s - COLUMN_SLOT + 1)),
                _ => None,
            };
        }
        self.module(module)?.def.slot_name(usize::from(slot))
    }

    /// The binding target a file key names; the inverse of [`Patch::slot_name`].
    pub fn slot_index(&self, module: ModuleId, name: &str) -> Option<u16> {
        if module == PATCH {
            if name == "morph" { return Some(MORPH_SLOT); }
            if name == "tap" { return Some(TAP_SLOT); }
            if let Some(k) = name.strip_prefix("column.") {
                let k: usize = k.parse().ok()?;
                return (1..=COLUMNS).contains(&k).then(|| COLUMN_SLOT + (k - 1) as u16);
            }
            let k: usize = name.strip_prefix("scene.")?.parse().ok()?;
            return (1..=SCENES).contains(&k).then(|| (k - 1) as u16);
        }
        self.module(module)?.def.slot_index(name).map(|s| s as u16)
    }

    /// Where scene `k` sends each knob, for modules still in the patch.
    pub fn scene_targets(&self, k: usize) -> Vec<(ModuleId, u16, f32)> {
        let Some(Some(scene)) = self.scenes.get(k) else { return Vec::new() };
        scene.values.iter().filter_map(|(id, values)| Some((*id, self.module(*id)?, values)))
            .flat_map(|(id, m, values)| values.iter().filter_map(move |(name, &v)| {
                let slot = m.def.slot_index(name)?;
                Some((id, slot as u16, m.def.slot_spec(slot).clamp(v)))
            }))
            .collect()
    }

    /// Whether MIDI or OSC can bind this target.
    fn bindable(&self, module: ModuleId, slot: u16) -> bool {
        if module == PATCH { return slot < PATCH_SLOTS; }
        self.module(module).is_some_and(|m| usize::from(slot) < m.def.midi_slot_count())
    }

    /// The output feeding an input jack.
    pub fn source(&self, input: (ModuleId, u8)) -> Option<(ModuleId, u8)> {
        self.cables.iter().find(|c| c.to == input).map(|c| c.from)
    }

    pub fn binding(&self, module: ModuleId, slot: u16) -> Option<&MidiBinding> {
        self.midi.iter().find(|b| b.module == module && b.slot == slot)
    }

    pub fn osc_binding(&self, module: ModuleId, slot: u16) -> Option<&OscBinding> {
        self.osc.iter().find(|b| b.module == module && b.slot == slot)
    }

    pub fn output_kind(&self, (id, jack): (ModuleId, u8)) -> Option<PortKind> {
        self.module(id)?.def.outputs.get(usize::from(jack)).map(|p| p.kind)
    }

    /// The Output modules by id: the first is the main output, which the preview and recordings show.
    pub fn outputs(&self) -> Vec<ModuleId> {
        let mut ids: Vec<ModuleId> = self.modules.iter().filter(|m| m.def.native() == Some(Native::Output)).map(|m| m.id).collect();
        ids.sort();
        ids
    }

    /// Adds a module of `kind` with the next free id and returns it.
    pub fn add_module(&mut self, kind: Arc<ModuleDef>, position: Option<[u16; 2]>) -> Result<ModuleId, String> {
        if self.modules.len() >= MAX_MODULES { return Err(FULL.into()); }
        if kind.native() == Some(Native::Output) && self.outputs().len() >= MAX_OUTPUTS {
            return Err(TOO_MANY_OUTPUTS.into());
        }
        let id = ModuleId(self.next_id);
        self.next_id = self.next_id.checked_add(1).ok_or(FULL)?;
        self.modules.push(Module { id, kind: kind.id.clone(), values: kind.default_values(), def: kind,
            settings: BTreeMap::new(), position, collapsed: false });
        Ok(id)
    }

    pub fn apply(&mut self, edit: Edit) -> Result<Change, String> {
        match edit {
            Edit::Add { kind, position } => self.add_module(kind, position).map(|_| Change::Structure),
            Edit::Remove(id) => {
                let index = self.modules.iter().position(|m| m.id == id).ok_or(UNKNOWN)?;
                self.modules.remove(index);
                self.cables.retain(|c| c.from.0 != id && c.to.0 != id);
                self.midi.retain(|b| b.module != id);
                self.osc.retain(|b| b.module != id);
                for scene in self.scenes.iter_mut().flatten() { scene.values.remove(&id); }
                Ok(Change::Structure)
            }
            Edit::Arrange(id, position) => {
                self.module_mut(id)?.position = Some(position);
                Ok(Change::Meta)
            }
            Edit::Collapse(id, collapsed) => {
                self.module_mut(id)?.collapsed = collapsed;
                Ok(Change::Meta)
            }
            Edit::Connect { from, to } => {
                connectable(&self.modules, from, to)?;
                let replaced = self.cables.iter().position(|c| c.to == to);
                match replaced {
                    Some(k) => self.cables[k].from = from,
                    None if self.cables.len() >= MAX_CABLES => return Err(FULL.into()),
                    None => self.cables.push(Cable { from, to }),
                }
                Ok(Change::Structure)
            }
            Edit::Disconnect(input) => {
                let before = self.cables.len();
                self.cables.retain(|c| c.to != input);
                if self.cables.len() == before { return Err(UNKNOWN.into()); }
                Ok(Change::Structure)
            }
            Edit::SetParam { module, slot, value } => {
                let m = self.module_mut(module)?;
                if usize::from(slot) >= m.values.len() { return Err(UNKNOWN.into()); }
                let value = m.def.slot_spec(usize::from(slot)).clamp(value);
                m.values[usize::from(slot)] = value;
                Ok(Change::Param { module, slot, value })
            }
            Edit::SetSetting { module, key, value } => {
                let m = self.module_mut(module)?;
                if !m.def.settings.iter().any(|s| s.key == key) { return Err(UNKNOWN.into()); }
                m.settings.insert(key, value);
                Ok(Change::Structure)
            }
            Edit::Bind(binding) => {
                if !self.bindable(binding.module, binding.slot) { return Err(UNKNOWN.into()); }
                self.midi.retain(|b| (b.channel, b.cc) != (binding.channel, binding.cc) && (b.module, b.slot) != (binding.module, binding.slot));
                self.midi.push(binding);
                Ok(Change::Meta)
            }
            Edit::BindOsc(binding) => {
                if !self.bindable(binding.module, binding.slot) { return Err(UNKNOWN.into()); }
                self.osc.retain(|b| b.address != binding.address && (b.module, b.slot) != (binding.module, binding.slot));
                self.osc.push(binding);
                Ok(Change::Meta)
            }
            Edit::StoreScene(k) => {
                let scene = self.scenes.get_mut(k).ok_or(UNKNOWN)?;
                *scene = Some(Scene { values: self.modules.iter().map(|m| {
                    let values = m.values.iter().enumerate().map(|(slot, &v)| (m.def.slot_name(slot).expect("slot in range"), v));
                    (m.id, values.collect())
                }).collect() });
                Ok(Change::Meta)
            }
            Edit::SetMorph(seconds) => {
                self.morph_seconds = if seconds.is_finite() { seconds.clamp(0.0, MAX_MORPH) } else { 0.0 };
                Ok(Change::Meta)
            }
            Edit::SetTempo(bpm) => {
                self.bpm = if bpm.is_finite() { bpm.clamp(MIN_BPM, MAX_BPM) } else { DEFAULT_BPM };
                Ok(Change::Tempo)
            }
            Edit::SetQuantize(quantize) => {
                self.quantize = quantize;
                Ok(Change::Meta)
            }
            Edit::Swap { module, kind } => {
                let index = self.modules.iter().position(|m| m.id == module).ok_or(UNKNOWN)?;
                let m = &mut self.modules[index];
                if m.def.family.is_none() || m.def.family != kind.family { return Err(SWAP_FAMILY.into()); }
                m.kind = kind.id.clone();
                self.remap(index, kind);
                Ok(Change::Structure)
            }
            Edit::Unbind { module, slot } => {
                self.midi.retain(|b| (b.module, b.slot) != (module, slot));
                self.osc.retain(|b| (b.module, b.slot) != (module, slot));
                Ok(Change::Meta)
            }
        }
    }

    /// Moves every module of `def.id` onto the new definition, keeping what
    /// survives by name.
    pub fn redefine(&mut self, def: Arc<ModuleDef>) {
        for index in 0..self.modules.len() {
            if self.modules[index].kind == def.id { self.remap(index, def.clone()); }
        }
    }

    /// Moves one module onto `def`: values, cables and bindings survive by name.
    fn remap(&mut self, index: usize, def: Arc<ModuleDef>) {
        let Self { modules, cables, midi, osc, .. } = self;
        let m = &mut modules[index];
        let old = std::mem::replace(&mut m.def, def.clone());
        let values = (0..def.slot_count()).map(|slot| {
            let name = def.slot_name(slot).expect("slot in range");
            match old.slot_index(&name) {
                Some(k) => def.slot_spec(slot).clamp(m.values[k]),
                None => def.slot_spec(slot).default,
            }
        }).collect();
        let slot_map = |slot: u16| old.slot_name(usize::from(slot)).and_then(|name| def.slot_index(&name)).map(|s| s as u16);
        m.values = values;
        let id = m.id;
        midi.retain_mut(|b| {
            if b.module != id { return true; }
            slot_map(b.slot).map(|slot| b.slot = slot).is_some()
        });
        osc.retain_mut(|b| {
            if b.module != id { return true; }
            slot_map(b.slot).map(|slot| b.slot = slot).is_some()
        });
        cables.retain_mut(|c| {
            if c.to.0 == id {
                let name = old.input_jack(usize::from(c.to.1)).map(|(n, _)| n);
                match name.and_then(|n| def.input_jack_index(n)) {
                    Some(j) => c.to.1 = j as u8,
                    None => return false,
                }
            }
            if c.from.0 == id {
                let name = old.outputs.get(usize::from(c.from.1)).map(|p| p.name.as_str());
                match name.and_then(|n| def.output_index(n)) {
                    Some(j) => c.from.1 = j as u8,
                    None => return false,
                }
            }
            // A kind change can turn a cable invalid.
            connectable(modules, c.from, c.to).is_ok()
        });
    }

    pub fn to_json(&self) -> String {
        let wire = WirePatch {
            version: 1,
            modules: self.modules.iter().map(|m| WireModule {
                id: m.id.0,
                kind: m.kind.clone(),
                position: m.position,
                collapsed: m.collapsed,
                params: m.values.iter().enumerate().map(|(slot, &v)| (m.def.slot_name(slot).expect("slot in range"), v)).collect(),
                settings: m.settings.clone(),
            }).collect(),
            cables: self.cables.iter().filter_map(|c| {
                let from = self.module(c.from.0)?.def.outputs.get(usize::from(c.from.1))?.name.clone();
                let to = self.module(c.to.0)?.def.input_jack(usize::from(c.to.1))?.0.to_owned();
                Some(WireCable { from: WireEnd { module: c.from.0.0, port: from }, to: WireEnd { module: c.to.0.0, port: to } })
            }).collect(),
            midi: self.midi.iter().filter_map(|b| Some(WireMidi { channel: b.channel, cc: b.cc, module: b.module.0,
                param: self.slot_name(b.module, b.slot)?, relative: b.relative })).collect(),
            osc: self.osc.iter().filter_map(|b| Some(WireOsc { address: b.address.clone(), module: b.module.0,
                param: self.slot_name(b.module, b.slot)? })).collect(),
            scenes: self.scenes.iter().enumerate().filter_map(|(k, scene)| Some(WireScene {
                slot: k + 1,
                values: scene.as_ref()?.values.iter().map(|(id, values)| (id.0.to_string(), values.clone())).collect(),
            })).collect(),
            morph_seconds: self.morph_seconds,
            bpm: self.bpm,
            quantize: if self.quantize == Quantize::Off { String::new() } else { self.quantize.id().to_owned() },
        };
        let mut text = serde_json::to_string_pretty(&wire).expect("patch serializes");
        text.push('\n');
        text
    }

    /// Reads a `.vbash` file. Values clamp to their ranges, missing params take
    /// their defaults, and unknown params, cables and bindings drop.
    pub fn from_json(text: &str, lookup: impl Fn(&str) -> Option<Arc<ModuleDef>>) -> Result<Patch, String> {
        let probe: VersionProbe = serde_json::from_str(text).map_err(|e| format!("Invalid patch file: {e}"))?;
        if probe.version != 1 { return Err(format!("Unsupported patch version {}", probe.version)); }
        let mut wire: WirePatch = serde_json::from_str(text).map_err(|e| format!("Invalid patch file: {e}"))?;
        wire.modules.iter_mut().for_each(migrate_media);
        let mut unknown: Vec<&str> = wire.modules.iter().filter(|m| lookup(&m.kind).is_none()).map(|m| m.kind.as_str()).collect();
        if !unknown.is_empty() {
            unknown.sort_unstable();
            unknown.dedup();
            return Err(format!("Patch uses unknown modules: {}", unknown.join(", ")));
        }
        if wire.modules.len() > MAX_MODULES { return Err(FULL.into()); }
        let mut patch = Patch::default();
        let mut ids = HashSet::new();
        let mut outputs = 0;
        for w in &wire.modules {
            if w.id == 0 { return Err("Invalid patch file: module id 0 is reserved".into()); }
            if !ids.insert(w.id) { return Err(format!("Invalid patch file: module id {} repeats", w.id)); }
            let def = lookup(&w.kind).expect("checked above");
            if def.native() == Some(Native::Output) {
                outputs += 1;
                if outputs > MAX_OUTPUTS { return Err(TOO_MANY_OUTPUTS.into()); }
            }
            let values = (0..def.slot_count()).map(|slot| {
                let spec = def.slot_spec(slot);
                let name = def.slot_name(slot).expect("slot in range");
                w.params.get(&name).map_or(spec.default, |&v| spec.clamp(v))
            }).collect();
            let settings = w.settings.iter().filter(|(k, _)| def.settings.iter().any(|s| &s.key == *k))
                .map(|(k, v)| (k.clone(), v.clone())).collect();
            // The def's id, not the file's kind, so a module whose kind has another name now saves under it.
            patch.modules.push(Module { id: ModuleId(w.id), kind: def.id.clone(), def, values, settings, position: w.position,
                collapsed: w.collapsed });
        }
        for c in &wire.cables {
            let from = patch.module(ModuleId(c.from.module)).and_then(|m| {
                m.def.output_index(&c.from.port).or_else(|| {
                    // Old Playing cables have a rate signal now. Start pulses and clip numbers have no equivalent.
                    let lane = c.from.port.strip_prefix("playing_")
                        .filter(|n| m.def.native() == Some(Native::Timeline) && matches!(*n, "1" | "2" | "3" | "4"))?;
                    m.def.output_index(&format!("status_{lane}"))
                })
            });
            let to = patch.module(ModuleId(c.to.module)).and_then(|m| m.def.input_jack_index(&c.to.port));
            if let (Some(from), Some(to)) = (from, to) {
                let edit = Edit::Connect { from: (ModuleId(c.from.module), from as u8), to: (ModuleId(c.to.module), to as u8) };
                if patch.cables.len() < MAX_CABLES { let _ = patch.apply(edit); }
            }
        }
        for b in &wire.midi {
            if let Some(slot) = patch.slot_index(ModuleId(b.module), &b.param) {
                let _ = patch.apply(Edit::Bind(MidiBinding { channel: b.channel, cc: b.cc, module: ModuleId(b.module), slot,
                    relative: b.relative }));
            }
        }
        for b in &wire.osc {
            if let Some(slot) = patch.slot_index(ModuleId(b.module), &b.param) {
                let _ = patch.apply(Edit::BindOsc(OscBinding { address: b.address.clone(), module: ModuleId(b.module), slot }));
            }
        }
        // A scene keeps only the modules the patch still has, so a freed id never inherits their values.
        let Patch { modules, scenes, .. } = &mut patch;
        for s in &wire.scenes {
            let Some(scene) = s.slot.checked_sub(1).and_then(|k| scenes.get_mut(k)) else { continue };
            *scene = Some(Scene { values: s.values.iter().filter_map(|(id, values)| {
                let id = ModuleId(id.parse().ok()?);
                modules.iter().any(|m| m.id == id).then(|| (id, values.clone()))
            }).collect() });
        }
        let _ = patch.apply(Edit::SetMorph(wire.morph_seconds));
        let _ = patch.apply(Edit::SetTempo(wire.bpm));
        patch.quantize = Quantize::parse(&wire.quantize).unwrap_or_default();
        let max_id = patch.modules.iter().map(|m| m.id.0).max().unwrap_or(0);
        patch.next_id = max_id.checked_add(1).ok_or_else(|| format!("Invalid patch file: module id {max_id} leaves no id for a new module"))?;
        Ok(patch)
    }
}

#[derive(Deserialize)]
struct VersionProbe { version: u32 }

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WirePatch {
    version: u32,
    #[serde(default)]
    modules: Vec<WireModule>,
    #[serde(default)]
    cables: Vec<WireCable>,
    #[serde(default)]
    midi: Vec<WireMidi>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    osc: Vec<WireOsc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    scenes: Vec<WireScene>,
    #[serde(default, skip_serializing_if = "is_zero")]
    morph_seconds: f32,
    #[serde(default = "default_bpm", skip_serializing_if = "is_default_bpm")]
    bpm: f32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    quantize: String,
}

fn is_zero(v: &f32) -> bool { *v == 0.0 }
fn default_bpm() -> f32 { DEFAULT_BPM }
fn is_default_bpm(v: &f32) -> bool { *v == DEFAULT_BPM }

/// A stored scene: slot 1 to 8, values by module id and slot name.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireScene {
    slot: usize,
    values: BTreeMap<String, BTreeMap<String, f32>>,
}

/// Media (Movie before it played audio files) became the Timeline: its file is the timeline's one clip, and its
/// params, jacks, loop range and bindings keep their names.
fn migrate_media(module: &mut WireModule) {
    if module.kind != "media" && module.kind != "movie" { return; }
    module.kind = "timeline".into();
    let timeline = Timeline::single(&module.settings.remove("path").unwrap_or_default()).to_setting();
    if !timeline.is_empty() { module.settings.insert(TIMELINE_KEY.into(), timeline); }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireModule {
    id: u32,
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    position: Option<[u16; 2]>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    collapsed: bool,
    #[serde(default)]
    params: BTreeMap<String, f32>,
    #[serde(default)]
    settings: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireCable { from: WireEnd, to: WireEnd }

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireEnd { module: u32, port: String }

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireMidi {
    channel: u8,
    cc: u8,
    module: u32,
    param: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    relative: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireOsc {
    address: String,
    module: u32,
    param: String,
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::def::{parse_shader, Body, Category, ParamDef, PortDef, Scale};

    pub(crate) fn shader(id: &str, inputs: &[&str], params: &[&str], outputs: &[&str]) -> Arc<ModuleDef> {
        let mut text = format!("//! id = \"{id}\"\n//! name = \"{id}\"\n//! category = \"processor\"\n");
        for name in inputs { text += &format!("//! [[inputs]]\n//! name = \"{name}\"\n//! kind = \"rgb\"\n"); }
        for name in params { text += &format!("//! [[params]]\n//! name = \"{name}\"\n//! min = 0\n//! max = 2\n//! default = 1\n//! cv = true\n"); }
        for name in outputs { text += &format!("//! [[outputs]]\n//! name = \"{name}\"\n//! kind = \"mono\"\n"); }
        Arc::new(parse_shader("t.wgsl", &text).unwrap())
    }

    fn lfo() -> Arc<ModuleDef> {
        let rate = ParamDef { name: "rate".into(), label: "Rate".into(), min: 0.01, max: 20.0, default: 1.0, scale: Scale::Log,
            integer: false, choices: Vec::new(), cv: true };
        Arc::new(ModuleDef { id: "lfo".into(), name: "LFO".into(), category: Category::Control, description: String::new(),
            inputs: Vec::new(), params: vec![rate], outputs: vec![PortDef { name: "out".into(), kind: PortKind::Control, default: 0.0 }],
            history: None, settings: Vec::new(), body: Body::Native(Native::Lfo), revision: 0, audio: false, geometry: None,
            family: None, fader: None })
    }

    fn add(patch: &mut Patch, def: &Arc<ModuleDef>) -> ModuleId { patch.add_module(def.clone(), None).unwrap() }

    fn output_def() -> Arc<ModuleDef> {
        let mut output = (*lfo()).clone();
        output.id = "out".into();
        output.body = Body::Native(Native::Output);
        Arc::new(output)
    }

    /// A patch file of bare modules, `(id, kind)` in file order.
    fn file(modules: &[(u32, &str)]) -> String {
        let modules: Vec<_> = modules.iter().map(|(id, kind)| format!("{{\"id\": {id}, \"kind\": \"{kind}\"}}")).collect();
        format!("{{\"version\": 1, \"modules\": [{}]}}", modules.join(", "))
    }

    fn load(text: &str) -> Result<Patch, String> {
        Patch::from_json(text, |kind| match kind { "lfo" => Some(lfo()), "out" => Some(output_def()), _ => None })
    }

    #[test]
    fn json_round_trip_is_identical() {
        let fx = shader("fx", &["in"], &["rotate"], &["out", "luma"]);
        let mut patch = Patch::default();
        let a = add(&mut patch, &fx);
        let b = add(&mut patch, &fx);
        patch.apply(Edit::Arrange(a, [40, 16])).unwrap();
        patch.apply(Edit::SetParam { module: a, slot: 0, value: 0.1 }).unwrap();
        patch.apply(Edit::SetParam { module: b, slot: 1, value: -0.3 }).unwrap();
        patch.apply(Edit::Connect { from: (a, 1), to: (b, 1) }).unwrap();
        patch.apply(Edit::Bind(MidiBinding { channel: 0, cc: 21, module: b, slot: 1, relative: true })).unwrap();
        let text = patch.to_json();
        assert!(text.contains("\"rotate.amount\": -0.3"), "{text}");
        assert!(text.contains("\"relative\": true"), "{text}");
        let lookup = |kind: &str| (kind == "fx").then(|| fx.clone());
        let loaded = Patch::from_json(&text, lookup).unwrap();
        assert_eq!(loaded.to_json(), text);
        assert_eq!(loaded.next_id, 3);
        assert_eq!(loaded.cables, patch.cables);
        assert_eq!(Patch::from_json(&text, |_| None).unwrap_err(), "Patch uses unknown modules: fx");
        assert_eq!(Patch::from_json("{\"version\": 2}", lookup).unwrap_err(), "Unsupported patch version 2");
    }

    #[test]
    fn connect_rules() {
        let fx = shader("fx", &["in"], &[], &["out"]);
        let lfo = lfo();
        let mut patch = Patch::default();
        let (a, b) = (add(&mut patch, &lfo), add(&mut patch, &lfo));
        let v = add(&mut patch, &fx);
        assert_eq!(patch.apply(Edit::Connect { from: (a, 0), to: (b, 0) }), Ok(Change::Structure));
        assert_eq!(patch.apply(Edit::Connect { from: (v, 0), to: (b, 0) }).unwrap_err(), VIDEO_INTO_CONTROL);
        assert_eq!(patch.apply(Edit::Connect { from: (a, 0), to: (v, 0) }), Ok(Change::Structure));
        assert_eq!(patch.apply(Edit::Connect { from: (a, 5), to: (v, 0) }).unwrap_err(), UNKNOWN);
        // Audio jacks connect only to each other.
        let mut mixer = (*lfo).clone();
        (mixer.id, mixer.body, mixer.params) = ("mix".into(), Body::Native(Native::AudioMixer), Vec::new());
        mixer.inputs = vec![PortDef { name: "a".into(), kind: PortKind::Audio, default: 0.0 }];
        mixer.outputs = vec![PortDef { name: "out".into(), kind: PortKind::Audio, default: 0.0 }];
        let mixer = Arc::new(mixer);
        let (m1, m2) = (add(&mut patch, &mixer), add(&mut patch, &mixer));
        assert_eq!(patch.apply(Edit::Connect { from: (m1, 0), to: (m2, 0) }), Ok(Change::Structure));
        assert_eq!(patch.apply(Edit::Connect { from: (m1, 0), to: (v, 0) }).unwrap_err(), AUDIO_ONLY);
        assert_eq!(patch.apply(Edit::Connect { from: (a, 0), to: (m2, 0) }).unwrap_err(), AUDIO_ONLY);
        patch.apply(Edit::Remove(m1)).unwrap();
        patch.apply(Edit::Remove(m2)).unwrap();
        // A new cable into a patched input replaces the old one.
        patch.apply(Edit::Connect { from: (b, 0), to: (v, 0) }).unwrap();
        assert_eq!(patch.cables.len(), 2);
        patch.apply(Edit::Remove(b)).unwrap();
        assert!(patch.cables.is_empty());
        assert_eq!(patch.apply(Edit::SetParam { module: a, slot: 0, value: 99.0 }),
            Ok(Change::Param { module: a, slot: 0, value: 20.0 }));
    }

    #[test]
    fn bind_replaces_same_cc_or_slot() {
        let lfo = lfo();
        let mut patch = Patch::default();
        let a = add(&mut patch, &lfo);
        let bind = |cc, slot| Edit::Bind(MidiBinding { channel: 0, cc, module: a, slot, relative: false });
        patch.apply(bind(1, 0)).unwrap();
        patch.apply(bind(2, 0)).unwrap();
        patch.apply(bind(2, 1)).unwrap();
        assert_eq!(patch.midi, [MidiBinding { channel: 0, cc: 2, module: a, slot: 1, relative: false }]);
    }

    #[test]
    fn redefine_keeps_values_and_drops_removed_ports() {
        let old = shader("fx", &["a", "b"], &["gain", "tilt"], &["out"]);
        let mut patch = Patch::default();
        let src = add(&mut patch, &old);
        let m = add(&mut patch, &old);
        patch.apply(Edit::SetParam { module: m, slot: 1, value: 1.5 }).unwrap();
        patch.apply(Edit::SetParam { module: m, slot: 3, value: -0.5 }).unwrap();
        patch.apply(Edit::Connect { from: (src, 0), to: (m, 0) }).unwrap();
        patch.apply(Edit::Connect { from: (src, 0), to: (m, 1) }).unwrap();
        patch.apply(Edit::Bind(MidiBinding { channel: 0, cc: 7, module: m, slot: 3, relative: false })).unwrap();
        // `a` and `gain` go away; `b` and `tilt` survive at new indices.
        let new = shader("fx", &["b"], &["tilt", "drive"], &["out"]);
        patch.redefine(new);
        let module = patch.module(m).unwrap();
        assert_eq!(module.values, [1.5, 1.0, -0.5, 1.0]);
        assert_eq!(patch.cables, [Cable { from: (src, 0), to: (m, 0) }]);
        assert_eq!(patch.midi, [MidiBinding { channel: 0, cc: 7, module: m, slot: 2, relative: false }]);
    }

    #[test]
    fn osc_bindings_round_trip_and_follow_redefines() {
        let old = shader("fx", &[], &["gain", "tilt"], &["out"]);
        let mut patch = Patch::default();
        let m = add(&mut patch, &old);
        let bind = |address: &str, slot| Edit::BindOsc(OscBinding { address: address.into(), module: m, slot });
        patch.apply(bind("/1/fader1", 1)).unwrap();
        patch.apply(bind("/1/fader2", 0)).unwrap();
        // Binding an address again moves it; binding a slot again replaces its address.
        patch.apply(bind("/1/fader2", 1)).unwrap();
        assert_eq!(patch.osc, [OscBinding { address: "/1/fader2".into(), module: m, slot: 1 }]);
        let defs = [old.clone()];
        let reloaded = Patch::from_json(&patch.to_json(), |id| defs.iter().find(|d| d.id == id).cloned()).unwrap();
        assert_eq!(reloaded.osc, patch.osc);
        patch.redefine(shader("fx", &[], &["tilt"], &["out"]));
        assert_eq!(patch.osc, [OscBinding { address: "/1/fader2".into(), module: m, slot: 0 }]);
        patch.apply(Edit::Unbind { module: m, slot: 0 }).unwrap();
        assert!(patch.osc.is_empty());
    }

    #[test]
    fn at_most_four_outputs_and_the_lowest_id_is_main() {
        // The file lists the Outputs out of id order, so `outputs` has to sort them.
        let mut patch = load(&file(&[(9, "out"), (4, "out"), (1, "lfo"), (6, "out"), (2, "out")])).unwrap();
        let ids = |patch: &Patch| patch.outputs().iter().map(|id| id.0).collect::<Vec<_>>();
        assert_eq!(ids(&patch), [2, 4, 6, 9]);
        assert_eq!(patch.apply(Edit::Add { kind: output_def(), position: None }).unwrap_err(), TOO_MANY_OUTPUTS);
        patch.apply(Edit::Remove(ModuleId(2))).unwrap();
        assert_eq!(ids(&patch), [4, 6, 9]);
        assert_eq!(patch.add_module(output_def(), None), Ok(ModuleId(10)));
        assert_eq!(ids(&patch), [4, 6, 9, 10]);
    }

    #[test]
    fn add_module_returns_the_id_it_took_and_refuses_a_full_patch() {
        let mut patch = Patch::default();
        assert_eq!(patch.add_module(lfo(), Some([3, 4])), Ok(ModuleId(1)));
        assert_eq!(patch.module(ModuleId(1)).unwrap().position, Some([3, 4]));
        patch.apply(Edit::Remove(ModuleId(1))).unwrap();
        assert_eq!(patch.add_module(lfo(), None), Ok(ModuleId(2)));
        for _ in 1..MAX_MODULES { patch.add_module(lfo(), None).unwrap(); }
        let next_id = patch.next_id;
        assert_eq!(patch.add_module(lfo(), None), Err(FULL.into()));
        assert_eq!((patch.modules.len(), patch.next_id), (MAX_MODULES, next_id));
    }

    #[test]
    fn a_file_cannot_make_a_module_the_patch_or_overflow_the_ids() {
        assert!(load(&file(&[(0, "lfo")])).unwrap_err().contains("module id 0"));
        assert!(load(&file(&[(1, "lfo"), (2, "lfo"), (1, "lfo")])).unwrap_err().contains("module id 1 repeats"));
        assert!(load(&file(&[(u32::MAX, "lfo")])).unwrap_err().contains("no id for a new module"));
        // The last id that leaves one more to count on loads, but the patch then has nothing to give a new module.
        let mut patch = load(&file(&[(u32::MAX - 1, "lfo")])).unwrap();
        assert_eq!(patch.next_id, u32::MAX);
        assert_eq!(patch.add_module(lfo(), None), Err(FULL.into()));
        assert_eq!(patch.modules.len(), 1);
    }

    #[test]
    fn a_file_with_too_many_modules_or_outputs_is_refused() {
        let many: Vec<(u32, &str)> = (1..=MAX_MODULES as u32 + 1).map(|id| (id, "lfo")).collect();
        assert_eq!(load(&file(&many)).unwrap_err(), FULL);
        assert_eq!(load(&file(&many[..MAX_MODULES])).unwrap().modules.len(), MAX_MODULES);
        let outputs: Vec<(u32, &str)> = (1..=MAX_OUTPUTS as u32 + 1).map(|id| (id, "out")).collect();
        assert_eq!(load(&file(&outputs)).unwrap_err(), TOO_MANY_OUTPUTS);
        assert_eq!(load(&file(&outputs[..MAX_OUTPUTS])).unwrap().outputs().len(), MAX_OUTPUTS);
    }

    #[test]
    fn a_removed_modules_scene_values_do_not_reach_the_module_that_reuses_its_id() {
        let mut patch = Patch::default();
        let (a, b) = (add(&mut patch, &lfo()), add(&mut patch, &lfo()));
        patch.apply(Edit::StoreScene(0)).unwrap();
        patch.apply(Edit::Remove(b)).unwrap();
        assert_eq!(patch.scenes[0].as_ref().unwrap().values.keys().copied().collect::<Vec<_>>(), [a]);
        let mut loaded = load(&patch.to_json()).unwrap();
        assert_eq!(add(&mut loaded, &lfo()), b, "the freed id comes round again");
        let targets = loaded.scene_targets(0);
        assert!(!targets.is_empty() && targets.iter().all(|(id, _, _)| *id == a), "{targets:?}");
        // A file that still has an entry for an absent module loses it on load.
        patch.scenes[0].as_mut().unwrap().values.insert(b, BTreeMap::from([("rate".to_owned(), 5.0)]));
        let loaded = load(&patch.to_json()).unwrap();
        assert_eq!(loaded.scenes[0].as_ref().unwrap().values.keys().copied().collect::<Vec<_>>(), [a]);
    }

    #[test]
    fn a_redefined_module_loses_cables_the_connect_rules_would_refuse() {
        let (src, fx) = (shader("src", &[], &[], &["out"]), shader("fx", &["in"], &[], &["out"]));
        let mut patch = Patch::default();
        let (s, f) = (add(&mut patch, &src), add(&mut patch, &fx));
        patch.apply(Edit::Connect { from: (s, 0), to: (f, 0) }).unwrap();
        assert_eq!(patch.cables.len(), 1);
        let mut audio = (*src).clone();
        audio.outputs = vec![PortDef { name: "out".into(), kind: PortKind::Audio, default: 0.0 }];
        patch.redefine(Arc::new(audio));
        assert!(patch.cables.is_empty());
    }

    fn program(id: &str, family: &str, input: Option<&str>, extra: &str) -> Arc<ModuleDef> {
        let mut text = format!("//! id = \"{id}\"\n//! name = \"{id}\"\n//! category = \"generator\"\n//! family = \"{family}\"\n");
        if let Some(name) = input { text += &format!("//! [[inputs]]\n//! name = \"{name}\"\n//! kind = \"rgb\"\n"); }
        for name in ["a", "b", "c", "speed"].into_iter().chain((!extra.is_empty()).then_some(extra)) {
            let cv = if name == extra { "" } else { "//! cv = true\n" };
            text += &format!("//! [[params]]\n//! name = \"{name}\"\n//! min = 0\n//! max = 1\n//! default = 0.5\n{cv}");
        }
        text += "//! [[outputs]]\n//! name = \"out\"\n//! kind = \"rgb\"\n";
        Arc::new(parse_shader("p.wgsl", &text).unwrap())
    }

    #[test]
    fn swap_keeps_cables_values_and_bindings_within_a_family() {
        let (plasma, rings, mirror) = (program("plasma", "gen", None, "warp"), program("rings", "gen", None, ""),
            program("mirror", "efx", Some("in"), ""));
        let mut patch = Patch::default();
        let (lfo, g, efx) = (add(&mut patch, &lfo()), add(&mut patch, &plasma), add(&mut patch, &mirror));
        patch.apply(Edit::Connect { from: (g, 0), to: (efx, 0) }).unwrap();
        let c_jack = plasma.input_jack_index("c").unwrap() as u8;
        patch.apply(Edit::Connect { from: (lfo, 0), to: (g, c_jack) }).unwrap();
        patch.apply(Edit::SetParam { module: g, slot: 1, value: 0.9 }).unwrap();
        let next = plasma.slot_index("program.next").unwrap() as u16;
        patch.apply(Edit::Bind(MidiBinding { channel: 0, cc: 20, module: g, slot: 1, relative: false })).unwrap();
        patch.apply(Edit::Bind(MidiBinding { channel: 0, cc: 21, module: g, slot: next, relative: false })).unwrap();

        assert_eq!(patch.apply(Edit::Swap { module: g, kind: mirror.clone() }).unwrap_err(), SWAP_FAMILY);
        assert_eq!(patch.apply(Edit::Swap { module: lfo, kind: rings.clone() }).unwrap_err(), SWAP_FAMILY);
        patch.apply(Edit::Swap { module: g, kind: rings.clone() }).unwrap();

        let m = patch.module(g).unwrap();
        assert_eq!((m.kind.as_str(), m.values.len()), ("rings", rings.slot_count()));
        assert_eq!(m.values[1], 0.9);
        assert_eq!(patch.source((efx, 0)), Some((g, 0)));
        assert_eq!(patch.source((g, rings.input_jack_index("c").unwrap() as u8)), Some((lfo, 0)));
        assert_eq!(patch.binding(g, 1).map(|b| b.cc), Some(20));
        assert_eq!(patch.binding(g, rings.slot_index("program.next").unwrap() as u16).map(|b| b.cc), Some(21));
        let defs = [plasma.clone(), rings.clone(), mirror.clone(), self::lfo()];
        let reloaded = Patch::from_json(&patch.to_json(), |id| defs.iter().find(|d| d.id == id).cloned()).unwrap();
        assert_eq!(reloaded.midi, patch.midi);
    }

    #[test]
    fn scenes_round_trip_by_name_and_follow_swaps() {
        let (one, two) = (program("one", "gen", None, ""), program("two", "gen", None, ""));
        let mut patch = Patch::default();
        let m = add(&mut patch, &one);
        let a = one.slot_index("a").unwrap() as u16;
        patch.apply(Edit::SetParam { module: m, slot: a, value: 0.9 }).unwrap();
        patch.apply(Edit::StoreScene(2)).unwrap();
        patch.apply(Edit::SetMorph(42.0)).unwrap();
        assert_eq!(patch.morph_seconds, MAX_MORPH);
        // The patch itself takes bindings: scene buttons and the morph time.
        patch.apply(Edit::Bind(MidiBinding { channel: 0, cc: 20, module: PATCH, slot: 2, relative: false })).unwrap();
        patch.apply(Edit::BindOsc(OscBinding { address: "/morph".into(), module: PATCH, slot: MORPH_SLOT })).unwrap();
        assert!(patch.apply(Edit::BindOsc(OscBinding { address: "/x".into(), module: PATCH, slot: PATCH_SLOTS })).is_err());
        let defs = [one.clone(), two.clone()];
        let text = patch.to_json();
        assert!(text.contains("\"scene.3\"") && text.contains("\"morph\""), "{text}");
        let reloaded = Patch::from_json(&text, |id| defs.iter().find(|d| d.id == id).cloned()).unwrap();
        assert_eq!((&reloaded.scenes, reloaded.morph_seconds), (&patch.scenes, MAX_MORPH));
        assert_eq!((&reloaded.midi, &reloaded.osc), (&patch.midi, &patch.osc));
        // Another program of the family takes the stored values of the params it shares.
        patch.apply(Edit::Swap { module: m, kind: two.clone() }).unwrap();
        assert!(patch.scene_targets(2).contains(&(m, two.slot_index("a").unwrap() as u16, 0.9)));
        assert!(patch.scene_targets(0).is_empty());
    }

    #[test]
    fn tempo_and_quantize_round_trip_and_patch_slots_name_tap_and_columns() {
        let mut patch = Patch::default();
        let text = patch.to_json();
        assert!(!text.contains("bpm") && !text.contains("quantize"), "{text}");
        patch.apply(Edit::SetTempo(128.0)).unwrap();
        patch.apply(Edit::SetQuantize(Quantize::Bar)).unwrap();
        assert_eq!(patch.apply(Edit::SetTempo(1000.0)), Ok(Change::Tempo));
        assert_eq!(patch.bpm, MAX_BPM);
        patch.apply(Edit::SetTempo(128.0)).unwrap();
        let reloaded = Patch::from_json(&patch.to_json(), |_| None).unwrap();
        assert_eq!((reloaded.bpm, reloaded.quantize), (128.0, Quantize::Bar));
        assert_eq!(patch.slot_name(PATCH, TAP_SLOT).as_deref(), Some("tap"));
        assert_eq!(patch.slot_index(PATCH, "column.3"), Some(COLUMN_SLOT + 2));
        assert_eq!(patch.slot_name(PATCH, COLUMN_SLOT + 7).as_deref(), Some("column.8"));
        assert_eq!(patch.slot_index(PATCH, "column.9"), None);
        assert!(patch.apply(Edit::BindOsc(OscBinding { address: "/tap".into(), module: PATCH, slot: TAP_SLOT })).is_ok());
        assert!(patch.apply(Edit::BindOsc(OscBinding { address: "/x".into(), module: PATCH, slot: PATCH_SLOTS })).is_err());
    }
}
