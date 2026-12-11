// SPDX-License-Identifier: GPL-3.0-only

//! Modules written in Rust: control sources (LFO, audio, MIDI, OSC), media
//! sources (camera, media files), the audio mixer, and the output.

pub mod audio;
pub mod clip_bank;
pub mod clock;
pub mod lfo;
pub mod media;
pub mod midi;
pub mod osc;
pub mod timeline;

use std::collections::BTreeMap;

use vbash_core::def::{clip_key, Body, Category, ModuleDef, Native, ParamDef, PortDef, PortKind, Scale, SettingDef, SettingKind, CLIPS};
use vbash_core::timeline::{Timeline, LANES, LOOP_KEY, TIMELINE_KEY};
use vbash_core::warp::WARP_KEY;

use crate::gpu::{Gpu, OutputTex};
use crate::reader::FrameCache;
use crate::{MediaAction, MediaState};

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
    /// OSC messages since the last frame.
    pub osc: Vec<osc::OscMessage>,
    /// Beats of the tempo clock since beat 1 of bar 1.
    pub beats: f64,
    pub bpm: f32,
}

pub trait ControlModule: Send {
    fn process(&mut self, t: &FrameTime, values: &[f32], inputs: &[Option<f32>], outputs: &mut [f32]);
    /// This frame's sound on the module's audio jack, `None` while it is unpatched; called before `process`.
    fn hear(&mut self, _sound: Option<&[[f32; 2]]>) {}
    /// Why the module cannot work, if it found out after it was built; an error found while building comes with [`control`].
    fn error(&self) -> Option<String> { None }
}

pub struct SourceFrame<'a> {
    pub gpu: &'a Gpu,
    pub cache: &'a FrameCache,
    pub bpm: f32,
    /// Samples since the previous picture, at the common audio rate.
    pub samples: usize,
    /// Exact frame interval in seconds during export; absent for the live sample clock.
    pub offline_dt: Option<f64>,
    /// Seconds from the export frame's start to its first sample on the output audio grid.
    pub offline_sample_offset: f64,
    /// Leave all restarted transports at their first frame until the recorder starts.
    pub hold: bool,
}

pub trait SourceModule: Send {
    /// Uploads the newest frame and fits it into `out`. `inputs` are the control input jacks (`None` while
    /// unpatched); `controls` has a slot per output, and the control outputs' values go there.
    fn prepare(&mut self, frame: &SourceFrame<'_>, encoder: &mut wgpu::CommandEncoder, values: &[f32],
        inputs: &[Option<f32>], out: &OutputTex, controls: &mut [f32]) -> Result<(), String>;
    /// Fills `out` with this frame's sound at [`audio::RATE`]; silence when there is none.
    fn sound(&mut self, out: &mut [[f32; 2]]) { out.fill([0.0; 2]); }
    /// Decode errors from the most recent offline sound block.
    fn take_offline_error(&mut self) -> Option<String> { None }
    /// Starts the source over for recording. File playback still respects a patched Play gate.
    fn restart(&mut self) {}
    /// Whether the source shows its beginning again since [`SourceModule::restart`].
    fn restarted(&self) -> bool { true }
    fn media_action(&mut self, _action: MediaAction) {}
    fn set_media_loop(&mut self, _setting: &str) {}
    fn set_timeline(&mut self, _timeline: Timeline) {}
    fn media_state(&self) -> Option<MediaState> { None }
    /// Replaces one clip of a Clip Bank.
    fn set_clip(&mut self, _index: usize, _path: &str) {}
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

fn setting(key: &str, label: &str, kind: SettingKind, default: &str) -> SettingDef {
    SettingDef { key: key.into(), label: label.into(), kind, default: default.into() }
}

fn file(title: &str, extensions: &[&str]) -> SettingKind {
    SettingKind::File { title: title.into(), extensions: extensions.iter().map(|e| (*e).to_owned()).collect() }
}

#[allow(clippy::too_many_arguments)]
fn def(native: Native, id: &str, name: &str, category: Category, description: &str, inputs: Vec<PortDef>,
    params: Vec<ParamDef>, outputs: Vec<PortDef>, settings: Vec<SettingDef>) -> ModuleDef
{
    ModuleDef { id: id.into(), name: name.into(), category, description: description.into(), inputs, params, outputs,
        history: None, settings, body: Body::Native(native), revision: 0,
        audio: matches!(native, Native::Audio | Native::Spectrum), geometry: None, family: None, fader: None }
}
const FIT: [&str; 3] = ["stretch", "contain", "cover"];

pub fn defs() -> Vec<ModuleDef> {
    let rate = ParamDef { scale: Scale::Log, cv: true, ..param("rate", "Rate", 0.01, 20.0, 1.0) };
    let mut timeline_inputs = vec![port("play", PortKind::Control), port("restart", PortKind::Control)];
    let mut timeline_outputs = vec![port("out", PortKind::Rgb), port("sound", PortKind::Audio), port("end", PortKind::Control)];
    for lane in 1..=LANES {
        timeline_inputs.push(port(&format!("control_{lane}"), PortKind::Control));
        timeline_outputs.push(port(&format!("status_{lane}"), PortKind::Control));
    }
    vec![
        def(Native::Lfo, "lfo", "LFO", Category::Control,
            "A low-frequency oscillator: one control value per frame, 0 to 1. Cycle fires a one-frame trigger as each \
             cycle begins.",
            Vec::new(),
            vec![rate, choice("shape", "Shape", &["sine", "triangle", "saw", "square", "random"], 0.0), param("phase", "Phase", 0.0, 1.0, 0.0)],
            vec![port("out", PortKind::Control), port("cycle", PortKind::Control)], Vec::new()),
        def(Native::Clock, "clock", "Clock", Category::Control,
            "Follows the tempo in the top bar. Trigger fires a one-frame pulse on each step of Division, Gate is high for \
             the first part of each step (Gate knob), Ramp rises 0 to 1 across each step, and Bar fires on each bar.",
            Vec::new(),
            vec![choice("division", "Division", &clock::DIVISIONS, 4.0), param("width", "Gate", 0.05, 0.95, 0.5)],
            ["trigger", "gate", "ramp", "bar"].iter().map(|n| port(n, PortKind::Control)).collect(), Vec::new()),
        def(Native::Audio, "audio", "Audio", Category::Control,
            "Follows the sound on its audio jack, or the audio input chosen in Settings ▸ Audio Input while that is unpatched: overall \
             level, low, mid and high bands, each auto-ranged to swing 0 to 1 \
             with the recent music. Beat is a short gate on kicks; pulse jumps to 1 on each beat and fades over Pulse s. \
             Gain lifts every band within its range and each band's dB knob trims it; Release smooths the bands' fall; \
             Sensitivity catches softer kicks.",
            vec![port("in", PortKind::Audio)],
            vec![param("gain", "Gain dB", -24.0, 24.0, 0.0), param("release", "Release s", 0.01, 1.0, 0.2),
                param("level_trim", "Level dB", -24.0, 24.0, 0.0), param("low_trim", "Low dB", -24.0, 24.0, 0.0),
                param("mid_trim", "Mid dB", -24.0, 24.0, 0.0), param("high_trim", "High dB", -24.0, 24.0, 0.0),
                param("sensitivity", "Sensitivity", 0.0, 1.0, 0.5), param("pulse", "Pulse s", 0.01, 1.0, 0.2)],
            ["level", "low", "mid", "high", "beat", "pulse"].iter().map(|n| port(n, PortKind::Control)).collect(),
            Vec::new()),
        def(Native::Spectrum, "spectrum", "Spectrum", Category::Control,
            "Nine frequency bands, 40 Hz to 16 kHz, of the sound on its audio jack, or of the Settings audio input while that \
             is unpatched; each auto-ranged to swing 0 to 1 with the recent music.",
            vec![port("in", PortKind::Audio)],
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
        def(Native::Osc, "osc", "OSC", Category::Control,
            "Messages to one OSC address as control values: value 0 to 1, gate while it is 0.5 or more, \
             and a one-frame trigger per message. End the address with * to match every address it starts.",
            Vec::new(), Vec::new(), ["value", "gate", "trigger"].iter().map(|n| port(n, PortKind::Control)).collect(),
            vec![setting("address", "Address", SettingKind::Text, "/vbash/1")]),
        def(Native::OscOut, "osc_out", "OSC Out", Category::Control,
            "Sends its four control inputs as OSC floats to another app, as <address>/a to /d, whenever they change.",
            ["a", "b", "c", "d"].iter().map(|n| port(n, PortKind::Control)).collect(), Vec::new(), Vec::new(),
            vec![setting("target", "Target", SettingKind::Text, "127.0.0.1:9000"),
                setting("address", "Address", SettingKind::Text, "/vbash")]),
        def(Native::Camera, "camera", "Camera", Category::Source, "Live video from a camera.",
            Vec::new(), vec![choice("fit", "Fit", &FIT, 2.0)], vec![port("out", PortKind::Rgb)],
            vec![setting("device", "Camera", SettingKind::Camera, "")]),
        def(Native::Timeline, "timeline", "Timeline", Category::Source,
            "Plays four lanes of clips, with lane 1 on top. Play, Restart and Speed apply to all lanes. End pulses \
             when the main playhead wraps. Patch Lane Control for an independent playhead: 0 pauses, 0.5 is normal, \
             1 is double. Lane Status reports the actual rate on the same scale (zero while paused or in a gap). \
             Patch Sound to an Output's audio jack to hear the lane mix.",
            timeline_inputs,
            vec![param("speed", "Speed", 0.0, 4.0, 1.0), choice("fit", "Fit", &FIT, 2.0)],
            timeline_outputs, vec![setting(TIMELINE_KEY, "Timeline", SettingKind::Timeline, ""),
                setting(LOOP_KEY, "Loop Range", SettingKind::Text, "")]),
        def(Native::ClipBank, "clip_bank", "Clip Bank", Category::Source,
            "Eight clips in one layer. Click a pad to launch its clip and again to restart it; right-click a pad to choose \
             its file, Shift+right-click to clear it. The Columns buttons in the top bar launch the same pad in every Clip \
             Bank. MIDI Learn binds each pad and Stop.",
            vec![port("play", PortKind::Control), port("restart", PortKind::Control)],
            vec![param("speed", "Speed", 0.0, 4.0, 1.0), choice("fit", "Fit", &FIT, 2.0),
                choice("clip", "Clip", &["stop", "1", "2", "3", "4", "5", "6", "7", "8"], 0.0)],
            vec![port("out", PortKind::Rgb), port("sound", PortKind::Audio), port("end", PortKind::Control)],
            (0..CLIPS).map(|k| setting(&clip_key(k), &format!("Clip {}", k + 1), file("Open clip", &[]), "")).collect()),
        def(Native::AudioMixer, "audio_mixer", "Audio Mixer", Category::Audio,
            "Mixes four audio inputs. Each gain and the master go from silent at 0 to double at 2; \
             patch control values into them to duck or swell the sound.",
            ["a", "b", "c", "d"].iter().map(|n| port(n, PortKind::Audio)).collect(),
            [("gain_a", "A"), ("gain_b", "B"), ("gain_c", "C"), ("gain_d", "D"), ("master", "Master")].iter()
                .map(|(name, label)| ParamDef { cv: true, ..param(name, label, 0.0, 2.0, 1.0) }).collect(),
            vec![port("out", PortKind::Audio)], Vec::new()),
        def(Native::Output, "output", "Output", Category::Output,
            "An image for a window or a display. The lowest-numbered Output is the main one: the preview and recordings show it, \
             and its audio jack is the patch's sound, which plays, is analysed and is recorded while the Settings audio input \
             is Output. Brightness down to 0 blacks it out. Rec is high while recording: patch it into a Timeline's Restart to \
             start a clip with the recording.",
            vec![port("in", PortKind::Rgb), port("audio", PortKind::Audio)],
            vec![ParamDef { cv: true, ..param("brightness", "Brightness", 0.0, 1.0, 1.0) },
                ParamDef { cv: true, ..param("hue", "Hue", -0.5, 0.5, 0.0) },
                ParamDef { cv: true, ..param("saturation", "Saturation", 0.0, 2.0, 1.0) }],
            vec![port("rec", PortKind::Control)],
            vec![setting("display", "Display", SettingKind::Display, ""), setting(WARP_KEY, "Warp", SettingKind::Warp, "")]),
        def(Native::Blur, "blur", "Blur", Category::Processor,
            "A soft blur, or a glow that blooms the bright parts back over the image.",
            vec![port("in", PortKind::Rgb)],
            vec![ParamDef { cv: true, ..param("radius", "Radius", 0.0, 1.0, 0.3) }, choice("mode", "Mode", &["blur", "glow"], 0.0),
                ParamDef { cv: true, ..param("amount", "Amount", 0.0, 2.0, 1.0) }, param("threshold", "Threshold", 0.0, 1.0, 0.6)],
            vec![port("out", PortKind::Rgb)], Vec::new()),
        def(Native::Text, "text", "Text", Category::Generator,
            "Lines of text in any installed font, white on black: patch colour in through a mixer or keyer. \
             Size is in pixels of a 1080-line image; Reveal types the text in, line by line.",
            Vec::new(),
            vec![ParamDef { cv: true, ..param("size", "Size", 8.0, 400.0, 120.0) },
                ParamDef { cv: true, ..param("x", "X", -0.5, 0.5, 0.0) },
                ParamDef { cv: true, ..param("y", "Y", -0.5, 0.5, 0.0) },
                ParamDef { cv: true, ..param("rotate", "Rotate", -0.5, 0.5, 0.0) },
                choice("align", "Align", &["left", "center", "right"], 1.0),
                param("spacing", "Spacing", 0.8, 2.0, 1.2),
                ParamDef { cv: true, ..param("reveal", "Reveal", 0.0, 1.0, 1.0) }],
            vec![port("out", PortKind::Rgb), port("mask", PortKind::Mono)],
            vec![setting("text", "Text", SettingKind::Lines, "vbash"), setting("font", "Font", SettingKind::Font, "")]),
        def(Native::Model, "model", "Model", Category::Generator,
            "A 3D shape or an OBJ file: shaded by one light, as a wireframe, as points, or coloured by its normals. \
             Patch an image into texture to paint it on. Depth is brighter nearer the camera.",
            vec![port("texture", PortKind::Rgb)],
            vec![choice("shape", "Shape", &crate::model::SHAPES, 0.0),
                ParamDef { cv: true, ..param("rotate_x", "Rotate X", -0.5, 0.5, 0.0) },
                ParamDef { cv: true, ..param("rotate_y", "Rotate Y", -0.5, 0.5, 0.0) },
                ParamDef { cv: true, ..param("rotate_z", "Rotate Z", -0.5, 0.5, 0.0) },
                ParamDef { cv: true, ..param("spin", "Spin", 0.0, 2.0, 0.1) },
                ParamDef { cv: true, scale: Scale::Log, ..param("scale", "Scale", 0.1, 10.0, 1.0) },
                ParamDef { cv: true, ..param("x", "X", -2.0, 2.0, 0.0) },
                ParamDef { cv: true, ..param("y", "Y", -2.0, 2.0, 0.0) },
                ParamDef { cv: true, ..param("z", "Z", -2.0, 2.0, 0.0) },
                param("fov", "FOV", 20.0, 120.0, 50.0),
                choice("mode", "Mode", &crate::model::MODES, 0.0),
                param("light", "Light", 0.0, 1.0, 0.125)],
            vec![port("out", PortKind::Rgb), port("depth", PortKind::Mono)],
            vec![setting("path", "File", file("Open OBJ model", &["obj"]), "")]),
    ]
}

/// A control module, and the error to show when its settings are unusable.
pub fn control(native: Native, settings: &BTreeMap<String, String>) -> Option<(Box<dyn ControlModule>, Result<(), String>)> {
    let get = |key: &str| settings.get(key).map_or("", String::as_str);
    let ok = |module: Box<dyn ControlModule>| Some((module, Ok(())));
    match native {
        Native::Lfo => ok(Box::new(lfo::Lfo::default())),
        Native::Clock => ok(Box::new(clock::Clock::default())),
        Native::Audio => ok(Box::new(audio::AudioModule::default())),
        Native::Spectrum => ok(Box::new(audio::SpectrumModule::default())),
        Native::Midi => ok(Box::new(midi::MidiModule::default())),
        Native::Osc => ok(Box::new(osc::OscModule::new(get("address")))),
        Native::OscOut => {
            let (module, result) = osc::OscOut::new(get("target"), get("address"));
            Some((Box::new(module), result))
        }
        _ => None,
    }
}

/// A source module.
pub fn source(native: Native, settings: &BTreeMap<String, String>) -> Option<Box<dyn SourceModule>> {
    let get = |key: &str| settings.get(key).map_or("", String::as_str);
    match native {
        Native::Camera => Some(Box::new(media::Camera::new(get("device")))),
        Native::Timeline => {
            let mut module = timeline::Player::new(Timeline::parse(get(TIMELINE_KEY)));
            module.set_media_loop(get(LOOP_KEY));
            Some(Box::new(module))
        }
        Native::ClipBank => Some(Box::new(clip_bank::ClipBank::new(settings))),
        _ => None,
    }
}
