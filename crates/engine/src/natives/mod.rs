// SPDX-License-Identifier: GPL-3.0-only

//! Modules written in Rust: control sources (LFO, audio), media sources
//! (camera, movie), and the output.

pub mod audio;
pub mod lfo;
pub mod media;
pub mod midi;

use std::collections::BTreeMap;

use vbash_core::def::{Body, Category, ModuleDef, Native, ParamDef, PortDef, PortKind, Scale, SettingDef};

use crate::gpu::{Gpu, OutputTex};

/// The audio analysis of this frame: linear amplitudes, where a full-scale sine is 1.
#[derive(Clone, Copy, Debug, Default)]
pub struct AudioLevels {
    pub level: f32,
    pub low: f32,
    pub mid: f32,
    pub high: f32,
    /// Nine log-spaced bands from 40 Hz to 16 kHz.
    pub bands: [f32; audio::BANDS],
}

pub struct FrameTime {
    /// Seconds since the last frame.
    pub dt: f32,
    /// Seconds since the engine started.
    pub time: f64,
    /// `None` without an audio input.
    pub audio: Option<AudioLevels>,
    /// MIDI messages since the last frame.
    pub midi: Vec<midi::MidiEvent>,
}

pub trait ControlModule: Send {
    fn process(&mut self, t: &FrameTime, values: &[f32], inputs: &[Option<f32>], outputs: &mut [f32]);
}

pub trait SourceModule: Send {
    /// Uploads the newest frame and fits it into `out`.
    fn prepare(&mut self, gpu: &Gpu, encoder: &mut wgpu::CommandEncoder, values: &[f32], out: &OutputTex) -> Result<(), String>;
}

fn param(name: &str, label: &str, min: f32, max: f32, default: f32) -> ParamDef {
    ParamDef { name: name.into(), label: label.into(), min, max, default, scale: Scale::Linear, integer: false,
        choices: Vec::new(), cv: false }
}

fn choice(name: &str, label: &str, choices: &[&str], default: f32) -> ParamDef {
    ParamDef { integer: true, choices: choices.iter().map(|c| (*c).to_owned()).collect(),
        ..param(name, label, 0.0, (choices.len() - 1) as f32, default) }
}

fn port(name: &str, kind: PortKind) -> PortDef { PortDef { name: name.into(), kind, default: 0.0 } }

fn setting(key: &str, label: &str) -> SettingDef { SettingDef { key: key.into(), label: label.into() } }

#[allow(clippy::too_many_arguments)]
fn def(native: Native, id: &str, name: &str, category: Category, description: &str, inputs: Vec<PortDef>,
    params: Vec<ParamDef>, outputs: Vec<PortDef>, settings: Vec<SettingDef>) -> ModuleDef
{
    ModuleDef { id: id.into(), name: name.into(), category, description: description.into(), inputs, params, outputs,
        history: None, settings, body: Body::Native(native), revision: 0,
        audio: matches!(native, Native::Audio | Native::Spectrum), geometry: None, family: None }
}

const FIT: [&str; 3] = ["stretch", "contain", "cover"];

pub fn defs() -> Vec<ModuleDef> {
    let rate = ParamDef { scale: Scale::Log, cv: true, ..param("rate", "Rate", 0.01, 20.0, 1.0) };
    vec![
        def(Native::Lfo, "lfo", "LFO", Category::Control, "A low-frequency oscillator: one control value per frame, 0 to 1.",
            Vec::new(),
            vec![rate, choice("shape", "Shape", &["sine", "triangle", "saw", "square", "random"], 0.0), param("phase", "Phase", 0.0, 1.0, 0.0)],
            vec![port("out", PortKind::Control)], Vec::new()),
        def(Native::Audio, "audio", "Audio", Category::Control,
            "Follows the audio input chosen in the toolbar: overall level, low, mid and high bands, auto-levelled to swing 0 to 1 with the music, and a beat pulse on kicks.",
            Vec::new(),
            vec![param("gain", "Gain dB", -24.0, 24.0, 0.0), param("release", "Release s", 0.01, 1.0, 0.2)],
            ["level", "low", "mid", "high", "beat"].iter().map(|n| port(n, PortKind::Control)).collect(),
            Vec::new()),
        def(Native::Spectrum, "spectrum", "Spectrum", Category::Control,
            "Nine frequency bands of the audio input, 40 Hz to 16 kHz, each auto-levelled to swing 0 to 1.",
            Vec::new(),
            vec![param("gain", "Gain dB", -24.0, 24.0, 0.0), param("release", "Release s", 0.01, 1.0, 0.2)],
            (1..=audio::BANDS).map(|k| port(&format!("b{k}"), PortKind::Control)).collect(),
            Vec::new()),
        def(Native::Midi, "midi", "MIDI", Category::Control,
            "Notes, one control change and pitch bend from any MIDI input, as control values 0 to 1. Gate is 1 while a key is held.",
            Vec::new(),
            vec![ParamDef { integer: true, choices: std::iter::once("omni".to_owned()).chain((1..=16).map(|c| c.to_string())).collect(),
                    ..param("channel", "Channel", 0.0, 16.0, 0.0) },
                ParamDef { integer: true, ..param("cc", "CC", 0.0, 127.0, 1.0) },
                choice("mode", "Mode", &["absolute", "relative"], 0.0), param("glide", "Glide s", 0.0, 1.0, 0.0)],
            ["cc", "gate", "velocity", "note", "bend"].iter().map(|n| port(n, PortKind::Control)).collect(),
            Vec::new()),
        def(Native::Camera, "camera", "Camera", Category::Source, "Live video from a camera.",
            Vec::new(), vec![choice("fit", "Fit", &FIT, 2.0)], vec![port("out", PortKind::Rgb)], vec![setting("device", "Camera")]),
        def(Native::Movie, "movie", "Movie", Category::Source, "Plays a movie in a loop, or shows a still image.",
            Vec::new(), vec![param("speed", "Speed", 0.0, 4.0, 1.0), choice("fit", "Fit", &FIT, 2.0)],
            vec![port("out", PortKind::Rgb)], vec![setting("path", "File")]),
        def(Native::Output, "output", "Output", Category::Output,
            "The main image: the output window and recordings show it. Brightness down to 0 blacks it out.",
            vec![port("in", PortKind::Rgb)],
            vec![ParamDef { cv: true, ..param("brightness", "Brightness", 0.0, 1.0, 1.0) },
                ParamDef { cv: true, ..param("hue", "Hue", -0.5, 0.5, 0.0) },
                ParamDef { cv: true, ..param("saturation", "Saturation", 0.0, 2.0, 1.0) }],
            Vec::new(), Vec::new()),
        def(Native::Blur, "blur", "Blur", Category::Processor,
            "A soft blur, or a glow that blooms the bright parts back over the image.",
            vec![port("in", PortKind::Rgb)],
            vec![ParamDef { cv: true, ..param("radius", "Radius", 0.0, 1.0, 0.3) }, choice("mode", "Mode", &["blur", "glow"], 0.0),
                ParamDef { cv: true, ..param("amount", "Amount", 0.0, 2.0, 1.0) }, param("threshold", "Threshold", 0.0, 1.0, 0.6)],
            vec![port("out", PortKind::Rgb)], Vec::new()),
    ]
}

pub fn control(native: Native) -> Option<Box<dyn ControlModule>> {
    match native {
        Native::Lfo => Some(Box::new(lfo::Lfo::default())),
        Native::Audio => Some(Box::new(audio::AudioModule::default())),
        Native::Spectrum => Some(Box::new(audio::SpectrumModule::default())),
        Native::Midi => Some(Box::new(midi::MidiModule::default())),
        _ => None,
    }
}

pub fn source(native: Native, settings: &BTreeMap<String, String>) -> Option<Box<dyn SourceModule>> {
    let get = |key: &str| settings.get(key).cloned().unwrap_or_default();
    match native {
        Native::Camera => Some(Box::new(media::Camera::new(&get("device")))),
        Native::Movie => Some(Box::new(media::Movie::new(&get("path")))),
        _ => None,
    }
}
