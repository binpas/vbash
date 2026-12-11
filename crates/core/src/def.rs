// SPDX-License-Identifier: GPL-3.0-only

//! Module definitions: ports, params, history, and the `//!` TOML header of a
//! WGSL shader module.

use serde::Deserialize;

/// What a jack carries: a mono or RGB voltage field, one control value per frame, or sound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortKind { Mono, Rgb, Control, Audio }

impl PortKind {
    pub fn label(self) -> &'static str {
        match self { Self::Mono => "mono", Self::Rgb => "rgb", Self::Control => "control", Self::Audio => "audio" }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PortDef {
    pub name: String,
    pub kind: PortKind,
    /// The value an unpatched input reads.
    pub default: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scale { Linear, Log }

#[derive(Clone, Debug, PartialEq)]
pub struct ParamDef {
    pub name: String,
    pub label: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub scale: Scale,
    pub integer: bool,
    pub choices: Vec<String>,
    /// The param has a CV jack and an amount slot.
    pub cv: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum HistorySource { Input(String), Output(String) }

/// A ring of past frames of one input or output.
#[derive(Clone, Debug, PartialEq)]
pub struct History {
    pub source: HistorySource,
    pub frames: u32,
}

/// A string setting of a native module.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingDef {
    pub key: String,
    pub label: String,
    pub kind: SettingKind,
    /// The value until the patch sets one.
    pub default: String,
}

/// How a setting is edited on the panel.
#[derive(Clone, Debug, PartialEq)]
pub enum SettingKind {
    /// A camera, picked from the connected ones.
    Camera,
    /// A file path, picked in a dialog titled `title`; `extensions` filter it (empty: any file).
    File { title: String, extensions: Vec<String> },
    /// One line of text.
    Text,
    /// Several lines of text.
    Lines,
    /// Where an Output shows: a display's key (see the app), or empty for a window.
    Display,
    /// An installed font family; empty for the default sans-serif.
    Font,
    /// Four output corners for projection mapping (see [`crate::warp`]), edited in the output window.
    Warp,
    /// A Timeline's lanes of clips (see [`crate::timeline`]), edited on its faceplate.
    Timeline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Native { Lfo, Clock, Audio, Spectrum, Midi, Osc, OscOut, Camera, Timeline, ClipBank, Output, Blur, Text, Model, AudioMixer }

#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    /// The full WGSL file text.
    Shader(String),
    /// Complete WGSL, entry points included, translated from an imported ISF or Shadertoy file.
    Translated(String),
    Native(Native),
}

/// How a geometry module's vertices join up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Primitive { Lines, LineStrip, Points, Triangles }

/// A vertex or instance count: fixed, or the value of an integer param.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Count { Fixed(u32), Param(usize) }

impl Count {
    pub fn resolve(self, values: &[f32]) -> u32 {
        match self { Self::Fixed(n) => n, Self::Param(i) => values.get(i).map_or(0, |v| v.round().max(0.0) as u32) }
    }
}

/// A geometry module draws lines, points or triangles instead of colouring every pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub primitive: Primitive,
    pub vertices: Count,
    pub instances: Count,
    /// The slots of the `blend` [add, over] and `background` params every geometry module gets.
    pub blend: usize,
    pub background: usize,
}

/// The most vertices or instances a geometry module may draw.
pub const MAX_VERTICES: u32 = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Category { Source, Generator, Processor, Color, Key, Feedback, Control, Audio, Output }

impl Category {
    pub const ALL: [Category; 9] = [Self::Source, Self::Generator, Self::Processor, Self::Color, Self::Key,
        Self::Feedback, Self::Control, Self::Audio, Self::Output];

    pub fn id(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Generator => "generator",
            Self::Processor => "processor",
            Self::Color => "color",
            Self::Key => "key",
            Self::Feedback => "feedback",
            Self::Control => "control",
            Self::Audio => "audio",
            Self::Output => "output",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Source => "Sources",
            Self::Generator => "Generators",
            Self::Processor => "Processors",
            Self::Color => "Color",
            Self::Key => "Keyers",
            Self::Feedback => "Feedback",
            Self::Control => "Control",
            Self::Audio => "Audio",
            Self::Output => "Output",
        }
    }

    fn parse(id: &str) -> Option<Self> { Self::ALL.into_iter().find(|c| c.id() == id) }
}

/// A program family: interchangeable programs with the same jacks and knobs a, b, c and speed,
/// which swap in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Family { Gen, Efx, Mix, Rast, Scope, Trigger }

/// The CV params every program has.
pub const PROGRAM_PARAMS: [&str; 4] = ["a", "b", "c", "speed"];
/// The MIDI-learnable program actions, as slot names after a program's slots: previous, next, random.
pub const PROGRAM_ACTIONS: [&str; 3] = ["program.prev", "program.next", "program.random"];
/// How many clips a Clip Bank holds.
pub const CLIPS: usize = 8;
/// The MIDI-learnable Clip Bank actions, as slot names after its slots: launch clip 1 to 8, then stop.
pub const CLIP_ACTIONS: [&str; 9] = ["clip.1", "clip.2", "clip.3", "clip.4", "clip.5", "clip.6", "clip.7", "clip.8", "clip.stop"];

/// The Clip Bank setting that holds clip `k` (0-based).
pub fn clip_key(k: usize) -> String { format!("clip{}", k + 1) }

impl Family {
    pub const ALL: [Family; 6] = [Self::Gen, Self::Efx, Self::Mix, Self::Rast, Self::Scope, Self::Trigger];

    pub fn id(self) -> &'static str {
        match self {
            Self::Gen => "gen",
            Self::Efx => "efx",
            Self::Mix => "mix",
            Self::Rast => "rast",
            Self::Scope => "scope",
            Self::Trigger => "trigger",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Gen => "Gen",
            Self::Efx => "Efx",
            Self::Mix => "Mix",
            Self::Rast => "Raster",
            Self::Scope => "Scope",
            Self::Trigger => "Trigger",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Gen => "Generator programs. Step through them with the arrows, or roll the dice.",
            Self::Efx => "Effect programs for one input. Step through them with the arrows, or roll the dice.",
            Self::Mix => "Programs that mix two inputs. Step through them with the arrows, or roll the dice.",
            Self::Rast => "Programs that redraw the input as lines and dots. Step through them with the arrows, or roll the dice.",
            Self::Scope => "Audio scope programs. Step through them with the arrows, or roll the dice.",
            Self::Trigger => "Programs that draw a shape on each trigger. Step through them with the arrows, or roll the dice.",
        }
    }

    pub fn parse(id: &str) -> Option<Self> { Self::ALL.into_iter().find(|f| f.id() == id) }

    /// The inputs every program of the family has.
    fn inputs(self) -> &'static [(&'static str, PortKind)] {
        match self {
            Self::Gen | Self::Scope => &[],
            Self::Efx | Self::Rast => &[("in", PortKind::Rgb)],
            Self::Mix => &[("a_in", PortKind::Rgb), ("b_in", PortKind::Rgb)],
            Self::Trigger => &[("trigger", PortKind::Mono)],
        }
    }

    fn geometry(self) -> bool { matches!(self, Self::Rast | Self::Scope | Self::Trigger) }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModuleDef {
    pub id: String,
    pub name: String,
    pub category: Category,
    pub description: String,
    pub inputs: Vec<PortDef>,
    pub params: Vec<ParamDef>,
    pub outputs: Vec<PortDef>,
    pub history: Option<History>,
    pub settings: Vec<SettingDef>,
    pub body: Body,
    /// Bumped on every hot reload, so the engine rebuilds the instance.
    pub revision: u64,
    /// The module reads the audio input: the engine opens it while such a module is in the patch.
    pub audio: bool,
    /// Set for geometry modules.
    pub geometry: Option<Geometry>,
    /// Set for programs.
    pub family: Option<Family>,
    /// The param drawn as an A/B crossfader on the faceplate.
    pub fader: Option<usize>,
}

/// The range and stepping of one param slot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SlotSpec<'a> {
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub scale: Scale,
    pub integer: bool,
    pub choices: &'a [String],
}

impl SlotSpec<'_> {
    /// Clamps to the range and rounds integer slots.
    pub fn clamp(&self, value: f32) -> f32 {
        let value = if value.is_finite() { value } else { self.default };
        let value = value.clamp(self.min, self.max);
        if self.integer { value.round() } else { value }
    }

    /// Maps 0..1 onto the range: exponentially for log slots.
    pub fn from_unit(&self, unit: f32) -> f32 {
        let unit = unit.clamp(0.0, 1.0);
        let value = match self.scale {
            Scale::Linear => self.min + unit * (self.max - self.min),
            Scale::Log => self.min * (self.max / self.min).powf(unit),
        };
        self.clamp(value)
    }

    /// The inverse of [`SlotSpec::from_unit`].
    pub fn to_unit(&self, value: f32) -> f32 {
        let unit = match self.scale {
            Scale::Linear => (value - self.min) / (self.max - self.min),
            Scale::Log => (value / self.min).ln() / (self.max / self.min).ln(),
        };
        if unit.is_finite() { unit.clamp(0.0, 1.0) } else { 0.0 }
    }
}

/// The amount slot of a CV param: how much the CV jack moves the param.
const AMOUNT: SlotSpec<'static> = SlotSpec { min: -1.0, max: 1.0, default: 1.0, scale: Scale::Linear, integer: false, choices: &[] };

impl ModuleDef {
    pub fn is_shader(&self) -> bool { matches!(self.body, Body::Shader(_) | Body::Translated(_)) }

    pub fn native(&self) -> Option<Native> {
        match self.body { Body::Native(native) => Some(native), Body::Shader(_) | Body::Translated(_) => None }
    }

    /// The params with a CV jack, in param order, with their param index.
    pub fn cv_params(&self) -> impl Iterator<Item = (usize, &ParamDef)> {
        self.params.iter().enumerate().filter(|(_, p)| p.cv)
    }

    /// Every input jack: the inputs, then one CV jack per CV param.
    pub fn input_jacks(&self) -> impl Iterator<Item = (&str, PortKind)> {
        let cv_kind = if self.is_shader() { PortKind::Mono } else { PortKind::Control };
        self.inputs.iter().map(|p| (p.name.as_str(), p.kind))
            .chain(self.cv_params().map(move |(_, p)| (p.name.as_str(), cv_kind)))
    }

    pub fn input_jack_count(&self) -> usize { self.inputs.len() + self.cv_params().count() }

    pub fn input_jack(&self, jack: usize) -> Option<(&str, PortKind)> { self.input_jacks().nth(jack) }

    pub fn input_jack_index(&self, name: &str) -> Option<usize> { self.input_jacks().position(|(n, _)| n == name) }

    pub fn output_index(&self, name: &str) -> Option<usize> { self.outputs.iter().position(|p| p.name == name) }

    /// The knob slots, then one amount slot per CV param.
    pub fn slot_count(&self) -> usize { self.params.len() + self.cv_params().count() }

    pub fn slot_spec(&self, slot: usize) -> SlotSpec<'_> {
        match self.params.get(slot) {
            Some(p) => SlotSpec { min: p.min, max: p.max, default: p.default, scale: p.scale, integer: p.integer, choices: &p.choices },
            None => AMOUNT,
        }
    }

    /// The param a slot belongs to, and whether it is the CV amount slot.
    pub fn slot_param(&self, slot: usize) -> Option<(&ParamDef, bool)> {
        if let Some(p) = self.params.get(slot) { return Some((p, false)); }
        self.cv_params().nth(slot.checked_sub(self.params.len())?).map(|(_, p)| (p, true))
    }

    /// The file key of a slot: the param name, `<name>.amount`, or an action.
    pub fn slot_name(&self, slot: usize) -> Option<String> {
        if let Some(action) = self.action(slot) { return Some(self.actions()[action].into()); }
        self.slot_param(slot).map(|(p, amount)| if amount { format!("{}.amount", p.name) } else { p.name.clone() })
    }

    pub fn slot_index(&self, key: &str) -> Option<usize> {
        if let Some(k) = self.actions().iter().position(|a| *a == key) {
            return Some(self.slot_count() + k);
        }
        if let Some(name) = key.strip_suffix(".amount") {
            return self.cv_params().position(|(_, p)| p.name == name).map(|k| self.params.len() + k);
        }
        self.params.iter().position(|p| p.name == key)
    }

    /// The amount slot of the param with index `param`, if it has CV.
    pub fn amount_slot(&self, param: usize) -> Option<usize> {
        self.cv_params().position(|(k, _)| k == param).map(|k| self.params.len() + k)
    }

    /// The MIDI-learnable actions after the knob slots: a program's [`PROGRAM_ACTIONS`] or a Clip Bank's [`CLIP_ACTIONS`].
    pub fn actions(&self) -> &'static [&'static str] {
        if self.family.is_some() { &PROGRAM_ACTIONS }
        else if self.native() == Some(Native::ClipBank) { &CLIP_ACTIONS }
        else { &[] }
    }

    /// The action a MIDI slot past the knob slots triggers, as an index into [`ModuleDef::actions`].
    pub fn action(&self, slot: usize) -> Option<usize> {
        let k = slot.checked_sub(self.slot_count())?;
        (k < self.actions().len()).then_some(k)
    }

    /// What an action does, for the panel and MIDI Learn.
    pub fn action_label(&self, action: usize) -> String {
        if self.family.is_some() {
            return ["Previous program", "Next program", "Random program"].get(action).copied().unwrap_or_default().to_owned();
        }
        if action < CLIPS { format!("Clip {}", action + 1) } else { "Stop".to_owned() }
    }

    /// How many slots a MIDI binding can target: the knob slots, then the actions.
    pub fn midi_slot_count(&self) -> usize { self.slot_count() + self.actions().len() }

    pub fn default_values(&self) -> Vec<f32> { (0..self.slot_count()).map(|s| self.slot_spec(s).default).collect() }
}

// --- The shader header -------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    id: String,
    name: String,
    category: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    history: Option<HistoryHeader>,
    #[serde(default)]
    audio: bool,
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    geometry: Option<GeometryHeader>,
    #[serde(default)]
    family: Option<String>,
    #[serde(default)]
    labels: Option<Vec<String>>,
    #[serde(default)]
    fader: Option<String>,
    #[serde(default)]
    inputs: Vec<PortHeader>,
    #[serde(default)]
    params: Vec<ParamHeader>,
    #[serde(default)]
    outputs: Vec<PortHeader>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryHeader {
    input: Option<String>,
    output: Option<String>,
    frames: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GeometryHeader {
    primitive: String,
    vertices: CountHeader,
    #[serde(default)]
    instances: Option<CountHeader>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CountHeader { Number(u32), Param(String) }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PortHeader {
    name: String,
    kind: String,
    #[serde(default)]
    default: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ParamHeader {
    name: String,
    label: Option<String>,
    min: Option<f32>,
    max: Option<f32>,
    default: Option<f32>,
    #[serde(default)]
    scale: Option<String>,
    #[serde(default)]
    integer: bool,
    #[serde(default)]
    choices: Vec<String>,
    #[serde(default)]
    cv: bool,
}

pub const MAX_OUTPUTS: usize = 4;
pub const MAX_INPUT_JACKS: usize = 14;
pub const MAX_PARAMS: usize = 32;
pub const MAX_HISTORY: u32 = 30;

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && name.len() <= 24
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !name.starts_with("vb_")
}

fn port_kind(kind: &str) -> Result<PortKind, String> {
    match kind {
        "mono" => Ok(PortKind::Mono),
        "rgb" => Ok(PortKind::Rgb),
        "control" => Err("shader modules cannot use the control kind".into()),
        "audio" => Err("shader modules cannot use the audio kind".into()),
        other => Err(format!("unknown port kind '{other}'")),
    }
}

fn port(p: PortHeader) -> Result<PortDef, String> {
    if !p.default.is_finite() { return Err(format!("port '{}': default must be finite", p.name)); }
    Ok(PortDef { kind: port_kind(&p.kind)?, name: p.name, default: p.default })
}

fn param(p: ParamHeader) -> Result<ParamDef, String> {
    let n = &p.name;
    let choice = !p.choices.is_empty();
    if choice && p.cv { return Err(format!("param '{n}': a choice param cannot have cv")); }
    if p.choices.len() == 1 { return Err(format!("param '{n}': a choice param needs at least two choices")); }
    let (min, max) = if choice {
        (0.0, (p.choices.len() - 1) as f32)
    } else {
        (p.min.ok_or(format!("param '{n}' needs min"))?, p.max.ok_or(format!("param '{n}' needs max"))?)
    };
    let scale = match p.scale.as_deref() {
        None | Some("linear") => Scale::Linear,
        Some("log") => Scale::Log,
        Some(other) => return Err(format!("param '{n}': unknown scale '{other}'")),
    };
    if !(min.is_finite() && max.is_finite() && (max - min).is_finite()) {
        return Err(format!("param '{n}': min and max must be finite, with a finite range"));
    }
    if !(min < max) { return Err(format!("param '{n}': min must be less than max")); }
    if scale == Scale::Log && min <= 0.0 { return Err(format!("param '{n}': a log scale needs min > 0")); }
    let default = p.default.unwrap_or(min);
    if !default.is_finite() { return Err(format!("param '{n}': default must be finite")); }
    if !(min..=max).contains(&default) { return Err(format!("param '{n}': default is out of range")); }
    if p.integer || choice {
        for (what, value) in [("min", min), ("max", max), ("default", default)] {
            if value.fract() != 0.0 { return Err(format!("param '{n}': an integer param needs a whole number {what}")); }
        }
    }
    Ok(ParamDef { label: p.label.unwrap_or_else(|| n.clone()), name: p.name, min, max, default, scale,
        integer: p.integer || choice, choices: p.choices, cv: p.cv })
}

/// The `//!` block, after any leading plain `//` comments such as the licence line.
fn header_text(source: &str) -> String {
    source.lines().skip_while(|line| line.starts_with("//") && !line.starts_with("//!"))
        .map_while(|line| line.strip_prefix("//!"))
        .map(|line| line.strip_prefix(' ').unwrap_or(line))
        .collect::<Vec<_>>().join("\n")
}

fn build(source: &str) -> Result<ModuleDef, String> {
    let header: Header = toml::from_str(&header_text(source)).map_err(|e| format!("header: {}", e.message()))?;
    let category = Category::parse(&header.category).ok_or(format!("unknown category '{}'", header.category))?;
    let inputs = header.inputs.into_iter().map(port).collect::<Result<Vec<_>, _>>()?;
    let outputs = header.outputs.into_iter().map(port).collect::<Result<Vec<_>, _>>()?;
    let mut params = header.params.into_iter().map(param).collect::<Result<Vec<_>, _>>()?;
    if !valid_name(&header.id) { return Err(format!("invalid id '{}'", header.id)); }
    for name in inputs.iter().map(|p| &p.name).chain(params.iter().map(|p| &p.name)).chain(outputs.iter().map(|p| &p.name)) {
        if !valid_name(name) { return Err(format!("invalid name '{name}'")); }
    }
    let mut names: Vec<_> = inputs.iter().map(|p| &p.name).chain(params.iter().map(|p| &p.name)).collect();
    names.sort();
    if let Some(w) = names.windows(2).find(|w| w[0] == w[1]) { return Err(format!("duplicate input or param name '{}'", w[0])); }
    let mut names: Vec<_> = outputs.iter().map(|p| &p.name).collect();
    names.sort();
    if let Some(w) = names.windows(2).find(|w| w[0] == w[1]) { return Err(format!("duplicate output name '{}'", w[0])); }
    if outputs.is_empty() || outputs.len() > MAX_OUTPUTS { return Err(format!("a module needs 1 to {MAX_OUTPUTS} outputs")); }
    if inputs.len() + params.iter().filter(|p| p.cv).count() > MAX_INPUT_JACKS {
        return Err(format!("at most {MAX_INPUT_JACKS} inputs and cv params"));
    }
    let geometry = match (header.kind.as_deref().unwrap_or("shader"), header.geometry) {
        ("shader", None) => None,
        ("shader", Some(_)) => return Err("geometry needs type = \"geometry\"".into()),
        ("geometry", None) => return Err("a geometry module needs geometry = { primitive, vertices }".into()),
        ("geometry", Some(g)) => Some(geometry(g, &mut params, &outputs)?),
        (other, _) => return Err(format!("unknown type '{other}'")),
    };
    if params.len() > MAX_PARAMS { return Err(format!("at most {MAX_PARAMS} params")); }
    let family = header.family.map(|id| {
        let family = Family::parse(&id).ok_or(format!("unknown family '{id}'"))?;
        program(family, &inputs, &params, &outputs, geometry.is_some()).map(|()| family)
    }).transpose()?;
    if let Some(labels) = header.labels {
        if family.is_none() { return Err("labels needs a family".into()); }
        if labels.len() != 3 { return Err("labels needs three names, for a, b and c".into()); }
        for (name, label) in ["a", "b", "c"].into_iter().zip(labels) {
            if let Some(p) = params.iter_mut().find(|p| p.name == name) { p.label = label; }
        }
    }
    let fader = header.fader.map(|name| match params.iter().position(|p| p.name == name) {
        None => Err(format!("fader param '{name}' does not exist")),
        Some(i) if params[i].integer => Err(format!("fader param '{name}' must be a continuous param")),
        Some(i) => Ok(i),
    }).transpose()?;
    let history = header.history.map(|h| {
        let source = match (h.input, h.output) {
            (Some(name), None) if inputs.iter().any(|p| p.name == name) => HistorySource::Input(name),
            (None, Some(name)) if outputs.iter().any(|p| p.name == name) => HistorySource::Output(name),
            (Some(name), None) => return Err(format!("history input '{name}' does not exist")),
            (None, Some(name)) => return Err(format!("history output '{name}' does not exist")),
            _ => return Err("history needs exactly one of input or output".into()),
        };
        if !(1..=MAX_HISTORY).contains(&h.frames) { return Err(format!("history frames must be 1 to {MAX_HISTORY}")); }
        Ok(History { source, frames: h.frames })
    }).transpose()?;
    Ok(ModuleDef { id: header.id, name: header.name, category, description: header.description, inputs, params, outputs,
        history, settings: Vec::new(), body: Body::Shader(source.to_owned()), revision: 0, audio: header.audio, geometry, family,
        fader })
}

/// Checks a program against its family's interface.
fn program(family: Family, inputs: &[PortDef], params: &[ParamDef], outputs: &[PortDef], geometry: bool) -> Result<(), String> {
    let id = family.id();
    if family.geometry() != geometry {
        return Err(format!("family '{id}' needs type = \"{}\"", if family.geometry() { "geometry" } else { "shader" }));
    }
    let wanted = family.inputs();
    if inputs.len() != wanted.len() || !inputs.iter().zip(wanted).all(|(p, (name, kind))| p.name == *name && p.kind == *kind) {
        let names: Vec<_> = wanted.iter().map(|(name, _)| format!("'{name}'")).collect();
        return Err(if names.is_empty() { format!("family '{id}' takes no inputs") }
            else { format!("family '{id}' takes the inputs {}", names.join(", ")) });
    }
    for name in PROGRAM_PARAMS {
        match params.iter().find(|p| p.name == name) {
            None => return Err(format!("family '{id}' needs param '{name}'")),
            Some(p) if !p.cv => return Err(format!("family '{id}': param '{name}' needs cv = true")),
            Some(_) => {}
        }
    }
    if let Some(p) = params.iter().find(|p| p.cv && !PROGRAM_PARAMS.contains(&p.name.as_str())) {
        return Err(format!("family '{id}': only a, b, c and speed have cv, not '{}'", p.name));
    }
    if outputs.len() != 1 || outputs[0].name != "out" || outputs[0].kind != PortKind::Rgb {
        return Err(format!("family '{id}' needs one rgb output 'out'"));
    }
    Ok(())
}

/// Checks a geometry header and adds the `blend` and `background` params.
fn geometry(header: GeometryHeader, params: &mut Vec<ParamDef>, outputs: &[PortDef]) -> Result<Geometry, String> {
    if outputs.len() != 1 || outputs[0].kind != PortKind::Rgb { return Err("a geometry module has exactly one rgb output".into()); }
    if let Some(p) = params.iter().find(|p| p.name == "blend" || p.name == "background") {
        return Err(format!("param '{}' is reserved for geometry modules", p.name));
    }
    let primitive = match header.primitive.as_str() {
        "lines" => Primitive::Lines,
        "line_strip" => Primitive::LineStrip,
        "points" => Primitive::Points,
        "triangles" => Primitive::Triangles,
        other => return Err(format!("unknown primitive '{other}'")),
    };
    let count = |c: CountHeader, what: &str| match c {
        CountHeader::Number(n) if (1..=MAX_VERTICES).contains(&n) => Ok(Count::Fixed(n)),
        CountHeader::Number(_) => Err(format!("{what} must be 1 to {MAX_VERTICES}")),
        CountHeader::Param(name) => match params.iter().position(|p| p.name == name) {
            Some(i) if params[i].integer && params[i].max <= MAX_VERTICES as f32 => Ok(Count::Param(i)),
            Some(_) => Err(format!("{what} param '{name}' must be an integer param up to {MAX_VERTICES}")),
            None => Err(format!("{what} param '{name}' does not exist")),
        },
    };
    let vertices = count(header.vertices, "vertices")?;
    let instances = header.instances.map_or(Ok(Count::Fixed(1)), |c| count(c, "instances"))?;
    let (blend, background) = (params.len(), params.len() + 1);
    params.push(ParamDef { name: "blend".into(), label: "Blend".into(), min: 0.0, max: 1.0, default: 0.0, scale: Scale::Linear,
        integer: true, choices: vec!["add".into(), "over".into()], cv: false });
    params.push(ParamDef { name: "background".into(), label: "Background".into(), min: 0.0, max: 1.0, default: 0.0,
        scale: Scale::Linear, integer: false, choices: Vec::new(), cv: false });
    Ok(Geometry { primitive, vertices, instances, blend, background })
}

/// Parses the `//!` header of a shader module file.
pub fn parse_shader(file_name: &str, source: &str) -> Result<ModuleDef, String> {
    build(source).map_err(|e| format!("{file_name}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = "//! id = \"blend\"
//! name = \"Blend\"
//! category = \"processor\"
//! description = \"Mixes two inputs.\"
//! history = { output = \"out\", frames = 2 }
//! [[inputs]]
//! name = \"a\"
//! kind = \"rgb\"
//! [[inputs]]
//! name = \"b\"
//! kind = \"mono\"
//! default = 1
//! [[params]]
//! name = \"mix\"
//! label = \"Mix\"
//! min = 0
//! max = 1
//! default = 0.5
//! cv = true
//! [[params]]
//! name = \"mode\"
//! choices = [\"one\", \"two\"]
//! [[outputs]]
//! name = \"out\"
//! kind = \"rgb\"
fn module(uv: vec2f) -> Out { var o: Out; return o; }
";

    fn with(replace: &str, by: &str) -> Result<ModuleDef, String> {
        assert!(VALID.contains(replace), "{replace}");
        parse_shader("t.wgsl", &VALID.replacen(replace, by, 1))
    }

    fn rejects(replace: &str, by: &str, message: &str) {
        let error = with(replace, by).expect_err(message);
        assert!(error.starts_with("t.wgsl: "), "{error}");
        assert!(error.contains(message), "{error} does not contain {message}");
    }

    #[test]
    fn valid_header_parses() {
        let def = parse_shader("t.wgsl", VALID).unwrap();
        assert_eq!(def.id, "blend");
        assert_eq!(def.category, Category::Processor);
        assert_eq!(def.inputs[1], PortDef { name: "b".into(), kind: PortKind::Mono, default: 1.0 });
        assert_eq!(def.params[1].max, 1.0);
        assert!(def.params[1].integer);
        assert_eq!(def.history, Some(History { source: HistorySource::Output("out".into()), frames: 2 }));
        assert_eq!(def.input_jacks().collect::<Vec<_>>(), [("a", PortKind::Rgb), ("b", PortKind::Mono), ("mix", PortKind::Mono)]);
        assert_eq!(def.slot_count(), 3);
        assert_eq!(def.slot_name(2).as_deref(), Some("mix.amount"));
        assert_eq!(def.slot_index("mix.amount"), Some(2));
        assert_eq!(def.slot_spec(2).default, 1.0);
        assert_eq!(def.default_values(), [0.5, 0.0, 1.0]);
    }

    #[test]
    fn rules_reject() {
        rejects("name = \"a\"", "name = \"A\"", "invalid name 'A'");
        rejects("name = \"a\"", "name = \"vb_a\"", "invalid name 'vb_a'");
        rejects("name = \"a\"", "name = \"abcdefghijklmnopqrstuvwxy\"", "invalid name");
        rejects("name = \"a\"", "name = \"mix\"", "duplicate input or param name 'mix'");
        rejects("history = { output = \"out\", frames = 2 }", "history = { output = \"nope\", frames = 2 }",
            "history output 'nope' does not exist");
        rejects("history = { output = \"out\", frames = 2 }", "history = { input = \"out\", frames = 2 }",
            "history input 'out' does not exist");
        rejects("frames = 2", "frames = 31", "history frames must be 1 to 30");
        rejects("frames = 2", "frames = 0", "history frames must be 1 to 30");
        rejects("kind = \"rgb\"\n//! [[inputs]]", "kind = \"control\"\n//! [[inputs]]", "shader modules cannot use the control kind");
        rejects("min = 0\n//! max = 1", "min = 1\n//! max = 1", "min must be less than max");
        rejects("min = 0\n//! max = 1\n//! default = 0.5", "min = 0\n//! max = 1\n//! default = 0.5\n//! scale = \"log\"",
            "a log scale needs min > 0");
        rejects("default = 0.5", "default = 2", "default is out of range");
        rejects("choices = [\"one\", \"two\"]", "choices = [\"one\", \"two\"]\n//! cv = true", "a choice param cannot have cv");
        rejects("description", "colour = 1\n//! description", "unknown field");
        rejects("description", "fader = \"nope\"\n//! description", "fader param 'nope' does not exist");
        rejects("description", "fader = \"mode\"\n//! description", "fader param 'mode' must be a continuous param");
        assert_eq!(with("description", "fader = \"mix\"\n//! description").unwrap().fader, Some(0));
        let outputs = (0..5).map(|k| format!("//! [[outputs]]\n//! name = \"o{k}\"\n//! kind = \"mono\"\n")).collect::<String>();
        rejects("//! [[outputs]]\n//! name = \"out\"\n//! kind = \"rgb\"\n", &outputs, "a module needs 1 to 4 outputs");
        rejects("//! [[outputs]]\n//! name = \"out\"\n//! kind = \"rgb\"\n", "", "a module needs 1 to 4 outputs");
        let inputs = (0..13).map(|k| format!("//! [[inputs]]\n//! name = \"i{k}\"\n//! kind = \"mono\"\n")).collect::<String>();
        rejects("//! [[params]]", &format!("{inputs}//! [[params]]"), "at most 14 inputs and cv params");
        let params = (0..31).map(|k| format!("//! [[params]]\n//! name = \"p{k}\"\n//! min = 0\n//! max = 1\n")).collect::<String>();
        rejects("//! [[outputs]]", &format!("{params}//! [[outputs]]"), "at most 32 params");
        rejects("//! [[outputs]]\n//! name = \"out\"\n//! kind = \"rgb\"\n",
            "//! [[outputs]]\n//! name = \"out\"\n//! kind = \"rgb\"\n//! [[outputs]]\n//! name = \"out\"\n//! kind = \"mono\"\n",
            "duplicate output name 'out'");
    }

    #[test]
    fn params_and_ports_must_be_finite_and_integer_params_whole() {
        let range = "min = 0\n//! max = 1";
        rejects(range, "min = nan\n//! max = 1", "min and max must be finite");
        rejects(range, "min = 0\n//! max = inf", "min and max must be finite");
        rejects(range, "min = -3e38\n//! max = 3e38", "min and max must be finite");
        rejects("default = 0.5", "default = inf", "default must be finite");
        rejects("default = 0.5", "default = nan", "default must be finite");
        rejects("default = 1\n//! [[params]]", "default = inf\n//! [[params]]", "port 'b': default must be finite");
        rejects("default = 1\n//! [[params]]", "default = nan\n//! [[params]]", "port 'b': default must be finite");
        let whole = "min = 0\n//! max = 1\n//! default = 0.5";
        rejects(whole, "min = 0\n//! max = 4\n//! default = 2.5\n//! integer = true", "an integer param needs a whole number default");
        rejects(whole, "min = 0.5\n//! max = 4\n//! default = 1\n//! integer = true", "an integer param needs a whole number min");
        rejects(whole, "min = 0\n//! max = 4.5\n//! default = 1\n//! integer = true", "an integer param needs a whole number max");
        rejects("choices = [\"one\", \"two\"]", "choices = [\"one\", \"two\"]\n//! default = 0.5", "an integer param needs a whole number default");
        rejects("choices = [\"one\", \"two\"]", "choices = [\"one\"]", "a choice param needs at least two choices");
        let def = with(whole, "min = 0\n//! max = 4\n//! default = 2\n//! integer = true").unwrap();
        assert_eq!((def.params[0].min, def.params[0].max, def.params[0].default), (0.0, 4.0, 2.0));
    }

    #[test]
    fn knobs_map_unit_values_onto_linear_and_log_ranges_and_back() {
        let close = |a: f32, b: f32| assert!((a - b).abs() < 1e-4 * b.abs().max(1.0), "{a} != {b}");
        let linear = SlotSpec { min: 10.0, max: 20.0, default: 10.0, scale: Scale::Linear, integer: false, choices: &[] };
        assert_eq!([0.0, 0.5, 1.0].map(|u| linear.from_unit(u)), [10.0, 15.0, 20.0]);
        assert_eq!([-1.0, 2.0].map(|u| linear.from_unit(u)), [10.0, 20.0]);
        assert_eq!([5.0, 15.0, 25.0].map(|v| linear.to_unit(v)), [0.0, 0.5, 1.0]);
        let log = SlotSpec { min: 1.0, max: 100.0, default: 1.0, scale: Scale::Log, integer: false, choices: &[] };
        close(log.from_unit(0.5), 10.0);
        close(log.to_unit(10.0), 0.5);
        for unit in [0.0, 0.1, 0.5, 0.9, 1.0] {
            close(log.to_unit(log.from_unit(unit)), unit);
            close(linear.to_unit(linear.from_unit(unit)), unit);
        }
        let steps = SlotSpec { min: 0.0, max: 10.0, default: 0.0, scale: Scale::Linear, integer: true, choices: &[] };
        assert_eq!(steps.from_unit(0.26), 3.0);
        close(steps.to_unit(3.0), 0.3);
    }

    fn geometry_module(top: &str, output_kind: &str) -> Result<ModuleDef, String> {
        parse_shader("g.wgsl", &format!("//! id = \"g\"\n//! name = \"G\"\n//! category = \"generator\"\n{top}\
            //! [[params]]\n//! name = \"count\"\n//! min = 2\n//! max = 64\n//! default = 8\n//! integer = true\n\
            //! [[outputs]]\n//! name = \"out\"\n//! kind = \"{output_kind}\"\n"))
    }

    #[test]
    fn geometry_headers() {
        let strip = "//! type = \"geometry\"\n//! geometry = { primitive = \"line_strip\", vertices = \"count\" }\n";
        let def = geometry_module(strip, "rgb").unwrap();
        let g = def.geometry.unwrap();
        assert_eq!((g.primitive, g.vertices, g.instances), (Primitive::LineStrip, Count::Param(0), Count::Fixed(1)));
        assert_eq!(def.params.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["count", "blend", "background"]);
        assert_eq!((g.blend, g.background), (1, 2));
        let fails = |top: &str, kind: &str, message: &str| {
            let error = geometry_module(top, kind).unwrap_err();
            assert!(error.contains(message), "{error} does not contain {message}");
        };
        fails("//! geometry = { primitive = \"lines\", vertices = 2 }\n", "rgb", "geometry needs type");
        fails("//! type = \"geometry\"\n", "rgb", "a geometry module needs geometry");
        fails(strip, "mono", "exactly one rgb output");
        fails("//! type = \"geometry\"\n//! geometry = { primitive = \"lines\", vertices = \"nope\" }\n", "rgb",
            "vertices param 'nope' does not exist");
        fails("//! type = \"geometry\"\n//! geometry = { primitive = \"quads\", vertices = 4 }\n", "rgb", "unknown primitive 'quads'");
    }
}
