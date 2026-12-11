// SPDX-License-Identifier: GPL-3.0-only

//! Imports single-pass ISF (`.fs`) and Shadertoy (`.glsl`) fragment shaders.
//! The author's GLSL goes, unchanged apart from rewritten image lookups, into
//! a GLSL 450 shader with vbash's bindings; naga parses it and writes it out
//! as WGSL, so the engine runs it like any WGSL module. Errors carry the
//! author's line numbers.

use std::fmt::Write as _;

use serde_json::Value;
use vbash_core::def::{Body, Category, ModuleDef, ParamDef, PortDef, PortKind, Scale};

use crate::shader::{AUDIO_BINDING, JACK_SLOT, PARAM_SLOT};

/// The most jacks and params a module has room for; `shader.rs` asserts that the uniform slots hold them.
const MAX_JACKS: usize = vbash_core::def::MAX_INPUT_JACKS;
const MAX_PARAMS: usize = vbash_core::def::MAX_PARAMS;
/// The most choices of a `long` input, from `VALUES` or from `MIN..=MAX`.
const MAX_CHOICES: usize = 64;

/// What an imported file is, by its extension.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind { Isf, Shadertoy }

pub fn kind(file: &str) -> Option<Kind> {
    match file.rsplit_once('.')?.1 {
        "fs" => Some(Kind::Isf),
        "glsl" => Some(Kind::Shadertoy),
        _ => None,
    }
}

/// Builds a module from an imported file; `has_vertex_shader` says an ISF file has a `.vs` beside it.
pub fn import(kind: Kind, file: &str, source: &str, has_vertex_shader: bool) -> Result<ModuleDef, String> {
    match kind {
        Kind::Isf if has_vertex_shader => Err(format!("{file}: ISF with a vertex shader is not supported yet")),
        Kind::Isf => isf(file, source),
        Kind::Shadertoy => shadertoy(file, source),
    }
}

/// How a name in the author's code reads its value.
enum Uniform {
    /// A param with CV, by param index.
    Float(usize),
    Bool(usize),
    /// A choice whose index picks one of `values`.
    Long(usize, Vec<i64>),
    /// Three params from this one; the alpha is fixed.
    Color(usize, f32),
    /// Two params from this one, in pixels, or 0..1 of the image when `normalized`.
    Point(usize, bool),
    /// An image jack.
    Image(usize),
    /// The audio texture: the waveform, or the spectrum when `fft`.
    Audio(bool),
}

/// The inputs, params and uniforms an import collects before the GLSL is written.
#[derive(Default)]
struct Interface {
    inputs: Vec<PortDef>,
    params: Vec<ParamDef>,
    uniforms: Vec<(String, Uniform)>,
    audio: bool,
}

fn param(name: &str, label: &str, min: f32, max: f32, default: f32) -> ParamDef {
    ParamDef { name: name.into(), label: label.into(), min, max, default: default.clamp(min.min(max), max.max(min)), scale: Scale::Linear,
        integer: false, choices: Vec::new(), cv: false }
}

/// The bounds of an ISF input's range, lowest first: `MIN > MAX` is swapped; equal or non-finite bounds, or a non-finite default, are errors.
fn ordered_bounds(file: &str, name: &str, min: f32, max: f32, default: Option<f32>) -> Result<(f32, f32), String> {
    if ![min, max, default.unwrap_or(min)].iter().all(|v| v.is_finite()) {
        return Err(format!("{file}: input '{name}': MIN, MAX and DEFAULT must be finite"));
    }
    if min == max { return Err(format!("{file}: input '{name}': MIN and MAX must differ")); }
    Ok((min.min(max), min.max(max)))
}

fn choice(name: &str, label: &str, choices: Vec<String>, default: usize) -> ParamDef {
    let max = choices.len().saturating_sub(1) as f32;
    ParamDef { integer: true, choices, ..param(name, label, 0.0, max, default as f32) }
}

impl Interface {
    fn image(&mut self, glsl_name: &str, port: &str) {
        self.uniforms.push((glsl_name.to_owned(), Uniform::Image(self.inputs.len())));
        self.inputs.push(PortDef { name: port.to_owned(), kind: PortKind::Rgb, default: 0.0 });
    }

    /// The jack of each CV param, after the image jacks, in param order.
    fn cv_jack(&self, param: usize) -> usize {
        self.inputs.len() + self.params[..param].iter().filter(|p| p.cv).count()
    }

    fn jack_count(&self) -> usize { self.inputs.len() + self.params.iter().filter(|p| p.cv).count() }

    /// The GLSL before the author's code: bindings, ISF built-ins, and one helper per input.
    fn header(&self) -> String {
        let mut s = String::from("#version 450\n\
            layout(set = 0, binding = 0) uniform VbUniforms { vec4 vb_u[64]; };\n\
            layout(set = 0, binding = 1) uniform sampler vb_samp;\n");
        if self.audio { let _ = writeln!(s, "layout(set = 0, binding = {AUDIO_BINDING}) uniform texture2D vb_audio;"); }
        for j in 0..self.jack_count() { let _ = writeln!(s, "layout(set = 1, binding = {j}) uniform texture2D vb_tex_{j};"); }
        s.push_str("layout(location = 0) out vec4 vb_out;\n\
            #define RENDERSIZE (vb_u[0].xy)\n#define TIME (vb_u[0].z)\n#define TIMEDELTA (1.0 / 60.0)\n\
            #define FRAMEINDEX int(vb_u[1].x)\n#define DATE vec4(0.0)\n#define PASSINDEX 0\n\
            vec2 isf_FragNormCoord;\nvec4 vb_fc;\nvec4 vb_color;\n#define vv_FragNormCoord isf_FragNormCoord\n\
            float vb_luma(vec3 c) { return dot(c, vec3(0.2126, 0.7152, 0.0722)); }\n\
            vec2 vb_uv() { return vec2(isf_FragNormCoord.x, 1.0 - isf_FragNormCoord.y); }\n");
        for j in 0..self.jack_count() {
            let slot = JACK_SLOT + j;
            let _ = writeln!(s, "vec3 vb_jack_{j}(vec2 uv) {{ vec4 j = vb_u[{slot}]; \
                if (j.x == 1.0) {{ return textureLod(sampler2D(vb_tex_{j}, vb_samp), uv, 0.0).rgb; }} \
                if (j.x == 2.0) {{ return vec3(j.y); }} return vec3(j.z); }}");
        }
        // The inputs are globals set at the start of `main`, so the author's locals and parameters may shadow them.
        let mut globals = String::new();
        for (name, uniform) in &self.uniforms {
            match uniform {
                Uniform::Float(i) if self.params[*i].cv => {
                    let (slot, jack) = (PARAM_SLOT + i, self.cv_jack(*i));
                    let _ = writeln!(s, "float vb_param_{i}() {{ vec4 q = vb_u[{slot}]; \
                        return clamp(q.x + q.y * vb_luma(vb_jack_{jack}(vb_uv())) * (q.w - q.z), q.z, q.w); }}");
                }
                Uniform::Long(i, values) => {
                    let mut body = String::new();
                    for (k, v) in values.iter().enumerate().take(values.len().saturating_sub(1)) { let _ = write!(body, "if (k == {k}) {{ return {v}; }} "); }
                    let _ = write!(body, "return {};", values.last().copied().unwrap_or(0));
                    let _ = writeln!(s, "int vb_long_{i}() {{ int k = int(vb_u[{}].x + 0.5); {body} }}", PARAM_SLOT + i);
                }
                Uniform::Image(j) => {
                    let _ = writeln!(s, "vec4 vb_img_{name}(vec2 c) {{ return vec4(vb_jack_{j}(vec2(c.x, 1.0 - c.y)), 1.0); }}");
                }
                Uniform::Audio(fft) => {
                    // vbash's audio texture: row 0 the waveform (−1..1), row 1 the log spectrum.
                    let (row, level) = if *fft { (0.75, "v") } else { (0.25, "v * 0.5 + 0.5") };
                    let _ = writeln!(s, "vec4 vb_img_{name}(vec2 c) {{ float v = textureLod(sampler2D(vb_audio, vb_samp), vec2(c.x, {row:?}), 0.0).r; \
                        v = {level}; return vec4(v, v, v, 1.0); }}");
                }
                _ => (),
            }
            if matches!(uniform, Uniform::Image(_) | Uniform::Audio(_)) {
                let _ = writeln!(s, "vec4 vb_pix_{name}(vec2 p) {{ return vb_img_{name}(p / RENDERSIZE); }}\n\
                    vec4 vb_this_{name}() {{ return vb_img_{name}(isf_FragNormCoord); }}");
            }
            if let Some((ty, _)) = self.value(uniform) { let _ = writeln!(globals, "{ty} {name};"); }
        }
        s.push_str(&globals);
        s.push_str("#define IMG_SIZE(image) RENDERSIZE\n#define gl_FragCoord vb_fc\n#define gl_FragColor vb_color\n");
        s
    }

    /// The GLSL type and value of an input the author's code reads by name.
    fn value(&self, uniform: &Uniform) -> Option<(&'static str, String)> {
        let slot = |i: &usize| PARAM_SLOT + i;
        Some(match uniform {
            Uniform::Float(i) if self.params[*i].cv => ("float", format!("vb_param_{i}()")),
            Uniform::Float(i) => ("float", format!("vb_u[{}].x", slot(i))),
            Uniform::Bool(i) => ("bool", format!("vb_u[{}].x > 0.5", slot(i))),
            Uniform::Long(i, _) => ("int", format!("vb_long_{i}()")),
            Uniform::Color(i, alpha) => ("vec4", format!("vec4(vb_u[{}].x, vb_u[{}].x, vb_u[{}].x, {alpha:?})", slot(i), slot(i) + 1, slot(i) + 2)),
            Uniform::Point(i, normalized) => {
                let scale = if *normalized { " * RENDERSIZE" } else { "" };
                ("vec2", format!("vec2(vb_u[{}].x, vb_u[{}].x){scale}", slot(i), slot(i) + 1))
            }
            Uniform::Image(_) | Uniform::Audio(_) => return None,
        })
    }

    /// The statements at the start of `main` that set the inputs' globals.
    fn assignments(&self) -> String {
        self.uniforms.iter().filter_map(|(name, uniform)| Some(format!("    {name} = {};\n", self.value(uniform)?.1))).collect()
    }
}

/// Replaces calls `func(arg, …)` with `with(…)` and `func(arg)` with `with()`; whitespace may sit between the tokens.
fn rewrite_calls(source: &str, func: &str, arg: &str, with: &str) -> String {
    let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(at) = rest.find(func) {
        let before_ok = rest[..at].chars().next_back().is_none_or(|c| !ident(c));
        let after = &rest[at + func.len()..];
        let tail = after.trim_start();
        let replaced = before_ok && tail.starts_with('(') && {
            let inner = tail[1..].trim_start();
            inner.starts_with(arg) && {
                let next = inner[arg.len()..].trim_start();
                !inner[arg.len()..].starts_with(ident) && (next.starts_with(',') || next.starts_with(')'))
            }
        };
        if !replaced {
            out.push_str(&rest[..at + func.len()]);
            rest = after;
            continue;
        }
        out.push_str(&rest[..at]);
        out.push_str(with);
        out.push('(');
        let inner = tail[1..].trim_start();
        let next = inner[arg.len()..].trim_start();
        rest = if let Some(after_comma) = next.strip_prefix(',') { after_comma } else { next };
    }
    out.push_str(rest);
    out
}

/// The author's code with `#version` and `precision` lines blanked, keeping every line in place.
fn strip_directives(source: &str) -> String {
    source.lines().map(|line| {
        let t = line.trim_start();
        if t.starts_with("#version") || t.starts_with("precision ") { "" } else { line }
    }).collect::<Vec<_>>().join("\n")
}

/// Parses the wrapped GLSL with naga and writes it as WGSL with vbash's entry point names.
fn translate(file: &str, header: &str, body: &str, footer: &str) -> Result<String, String> {
    let source = format!("{header}{body}\n{footer}");
    let offset = header.matches('\n').count() as u32;
    let author_lines = body.lines().count() as u32;
    let at = |line: u32| if line > offset && line <= offset + author_lines { format!("{file}:{}", line - offset) } else { format!("{file} (vbash wrapper)") };
    let mut module = naga::front::glsl::Frontend::default()
        .parse(&naga::front::glsl::Options::from(naga::ShaderStage::Fragment), &source)
        .map_err(|errors| errors.errors.iter().map(|e| format!("{}: {}", at(e.meta.location(&source).line_number), e.kind))
            .collect::<Vec<_>>().join("\n"))?;
    for entry in &mut module.entry_points { entry.name = "vb_fs".into(); }
    let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::default())
        .validate(&module)
        .map_err(|e| match e.location(&source) {
            Some(location) => format!("{}: {}", at(location.line_number), e.as_inner()),
            None => format!("{file}: {}", e.as_inner()),
        })?;
    let mut wgsl = naga::back::wgsl::write_string(&module, &info, naga::back::wgsl::WriterFlags::empty()).map_err(|e| format!("{file}: {e}"))?;
    wgsl.push_str("\n@vertex fn vb_vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {\n\
        \x20   let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));\n    return vec4f(p * 2.0 - 1.0, 0.0, 1.0);\n}\n");
    Ok(wgsl)
}

/// The file name without its folder and extension.
fn stem(file: &str) -> &str {
    let name = file.rsplit('/').next().unwrap_or(file);
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

/// A module id from a file name: `prefix` and the lowercased stem, with other characters as `_`.
fn module_id(prefix: &str, file: &str) -> String {
    let id: String = stem(file).chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect();
    format!("{prefix}_{id}")
}

fn check_room(file: &str, interface: &Interface) -> Result<(), String> {
    if interface.jack_count() > MAX_JACKS { return Err(format!("{file}: more than {MAX_JACKS} image inputs and CV params")); }
    if interface.params.len() > MAX_PARAMS { return Err(format!("{file}: more than {MAX_PARAMS} params")); }
    Ok(())
}

fn number(value: &Value) -> Option<f32> { value.as_f64().map(|v| v as f32).or_else(|| value.as_bool().map(|b| if b { 1.0 } else { 0.0 })) }

/// An ISF file: the JSON header in the first comment describes its inputs.
pub fn isf(file: &str, source: &str) -> Result<ModuleDef, String> {
    let start = source.find("/*").ok_or_else(|| format!("{file}: no ISF header (a JSON comment at the top)"))?;
    let end = source[start + 2..].find("*/").map(|e| start + 2 + e).ok_or_else(|| format!("{file}: the ISF header comment is not closed"))?;
    let json: Value = serde_json::from_str(&source[start + 2..end]).map_err(|e| format!("{file}: ISF header: {e}"))?;
    let passes = json["PASSES"].as_array().map_or(0, Vec::len);
    if passes > 1 || json["PASSES"].as_array().is_some_and(|p| p.iter().any(|pass| pass.get("TARGET").is_some())) {
        return Err(format!("{file}: multi-pass ISF is not supported yet"));
    }
    if json["IMPORTED"].as_object().is_some_and(|o| !o.is_empty()) || json["IMPORTED"].as_array().is_some_and(|a| !a.is_empty()) {
        return Err(format!("{file}: imported images are not supported yet"));
    }
    let mut interface = Interface::default();
    for input in json["INPUTS"].as_array().into_iter().flatten() {
        let name = input["NAME"].as_str().ok_or_else(|| format!("{file}: an ISF input has no NAME"))?;
        let label = input["LABEL"].as_str().unwrap_or(name);
        let kind = input["TYPE"].as_str().unwrap_or_default();
        let index = interface.params.len();
        match kind {
            "float" => {
                let default = number(&input["DEFAULT"]);
                let (min, max) = ordered_bounds(file, name, number(&input["MIN"]).unwrap_or(0.0), number(&input["MAX"]).unwrap_or(1.0), default)?;
                interface.params.push(ParamDef { cv: true, ..param(name, label, min, max, default.unwrap_or(min)) });
                interface.uniforms.push((name.into(), Uniform::Float(index)));
            }
            "bool" | "event" => {
                let on = number(&input["DEFAULT"]).unwrap_or(0.0) >= 0.5;
                interface.params.push(choice(name, label, vec!["off".into(), "on".into()], usize::from(on)));
                interface.uniforms.push((name.into(), Uniform::Bool(index)));
            }
            "long" => {
                let too_many = || format!("{file}: input '{name}' has more than {MAX_CHOICES} values");
                let values: Vec<i64> = match input["VALUES"].as_array() {
                    Some(values) if values.len() > MAX_CHOICES => return Err(too_many()),
                    Some(values) => values.iter().filter_map(Value::as_i64).collect(),
                    None => {
                        let (min, max) = (number(&input["MIN"]).unwrap_or(0.0) as i64, number(&input["MAX"]).unwrap_or(1.0) as i64);
                        if max.saturating_sub(min) >= MAX_CHOICES as i64 { return Err(too_many()); }
                        (min..=max).collect()
                    }
                };
                let labels: Vec<String> = match input["LABELS"].as_array() {
                    Some(labels) if labels.len() == values.len() => labels.iter().map(|l| l.as_str().unwrap_or_default().to_owned()).collect(),
                    _ => values.iter().map(i64::to_string).collect(),
                };
                let default = input["DEFAULT"].as_i64().and_then(|d| values.iter().position(|v| *v == d)).unwrap_or(0);
                interface.params.push(choice(name, label, labels, default));
                interface.uniforms.push((name.into(), Uniform::Long(index, values)));
            }
            "color" => {
                let default = |k: usize| input["DEFAULT"].get(k).and_then(number).unwrap_or(if k == 3 { 1.0 } else { 0.5 });
                for (k, part) in ["r", "g", "b"].iter().enumerate() {
                    interface.params.push(param(&format!("{name}_{part}"), &format!("{label} {}", part.to_uppercase()), 0.0, 1.0, default(k)));
                }
                interface.uniforms.push((name.into(), Uniform::Color(index, default(3))));
            }
            "point2D" => {
                let range = |key: &str, k: usize| input[key].get(k).and_then(number);
                let normalized = range("MIN", 0).is_none() || range("MAX", 0).is_none();
                for (k, part) in ["x", "y"].iter().enumerate() {
                    let (min, max, default) = if normalized { (0.0, 1.0, 0.5) } else {
                        let (min, max) = ordered_bounds(file, name, range("MIN", k).unwrap_or(0.0), range("MAX", k).unwrap_or(1.0), range("DEFAULT", k))?;
                        (min, max, range("DEFAULT", k).unwrap_or((min + max) / 2.0))
                    };
                    interface.params.push(param(&format!("{name}_{part}"), &format!("{label} {}", part.to_uppercase()), min, max, default));
                }
                interface.uniforms.push((name.into(), Uniform::Point(index, normalized)));
            }
            "image" => interface.image(name, if name == "inputImage" { "in" } else { name }),
            "audio" | "audioFFT" => {
                interface.audio = true;
                interface.uniforms.push((name.into(), Uniform::Audio(kind == "audioFFT")));
            }
            other => return Err(format!("{file}: ISF input type '{other}' is not supported")),
        }
    }
    // Floats past the room for jacks lose their CV jack, the last ones first.
    while interface.jack_count() > MAX_JACKS {
        let Some(param) = interface.params.iter_mut().rev().find(|p| p.cv) else { break };
        param.cv = false;
    }
    check_room(file, &interface)?;
    let mut body = strip_directives(source);
    for (name, uniform) in &interface.uniforms {
        if !matches!(uniform, Uniform::Image(_) | Uniform::Audio(_)) { continue; }
        for func in ["IMG_NORM_PIXEL", "texture2D", "texture"] { body = rewrite_calls(&body, func, name, &format!("vb_img_{name}")); }
        body = rewrite_calls(&body, "IMG_PIXEL", name, &format!("vb_pix_{name}"));
        for func in ["IMG_THIS_PIXEL", "IMG_THIS_NORM_PIXEL"] { body = rewrite_calls(&body, func, name, &format!("vb_this_{name}")); }
    }
    let header = interface.header() + "#define main isf_main\n";
    let footer = format!("#undef main\n#undef gl_FragCoord\n#undef gl_FragColor\nvoid main() {{\n\
        \x20   vb_fc = vec4(gl_FragCoord.x, RENDERSIZE.y - gl_FragCoord.y, gl_FragCoord.z, gl_FragCoord.w);\n\
        \x20   isf_FragNormCoord = vb_fc.xy / RENDERSIZE;\n{}    vb_color = vec4(0.0);\n    isf_main();\n\
        \x20   vb_out = vec4(vb_color.rgb, 1.0);\n}}\n", interface.assignments());
    let wgsl = translate(file, &header, &body, &footer)?;
    let categories: Vec<&str> = json["CATEGORIES"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let category = if categories.iter().any(|c| c.contains("Color")) && !interface.inputs.is_empty() { Category::Color }
        else if interface.inputs.is_empty() { Category::Generator } else { Category::Processor };
    let mut description = json["DESCRIPTION"].as_str().unwrap_or_default().trim().to_owned();
    if let Some(credit) = json["CREDIT"].as_str().map(str::trim).filter(|c| !c.is_empty()) {
        if !description.is_empty() && !description.ends_with('.') { description.push('.'); }
        // Credits often start with "by" already.
        let credit = credit.strip_prefix("by ").or_else(|| credit.strip_prefix("By ")).unwrap_or(credit).trim_end_matches('.');
        let _ = write!(description, "{}By {credit}.", if description.is_empty() { "" } else { " " });
    }
    if description.is_empty() { description = "An imported ISF shader.".into(); }
    Ok(module(module_id("isf", file), stem(file), category, description, interface, wgsl))
}

/// A Shadertoy shader: `mainImage(out vec4 fragColor, in vec2 fragCoord)`, single pass, without the Common tab.
pub fn shadertoy(file: &str, source: &str) -> Result<ModuleDef, String> {
    if !source.contains("mainImage") { return Err(format!("{file}: no mainImage function")); }
    let mut interface = Interface::default();
    let word = |name: &str| source.match_indices(name).any(|(at, _)| {
        let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
        source[..at].chars().next_back().is_none_or(|c| !ident(c)) && source[at + name.len()..].chars().next().is_none_or(|c| !ident(c))
    });
    let audio_channels: Vec<usize> = source.lines().filter_map(|line| line.trim().strip_prefix("// vbash: audio iChannel"))
        .filter_map(|n| n.trim().parse().ok()).collect();
    let mut channels = Vec::new();
    for n in 0..4 {
        let name = format!("iChannel{n}");
        if !word(&name) { continue; }
        if audio_channels.contains(&n) {
            interface.audio = true;
            channels.push((n, None));
        } else {
            channels.push((n, Some(interface.inputs.len())));
            interface.image(&format!("vb_channel_{n}"), &format!("ch{n}"));
        }
    }
    let mouse = word("iMouse").then(|| {
        let index = interface.params.len();
        interface.params.push(param("mouse_x", "Mouse X", 0.0, 1.0, 0.5));
        interface.params.push(param("mouse_y", "Mouse Y", 0.0, 1.0, 0.5));
        interface.params.push(choice("mouse_down", "Mouse", vec!["up".into(), "down".into()], 0));
        index
    });
    check_room(file, &interface)?;
    let mut header = interface.header();
    if interface.audio {
        header.push_str("vec4 vb_sound(vec2 c) { float v = textureLod(sampler2D(vb_audio, vb_samp), vec2(c.x, c.y < 0.5 ? 0.75 : 0.25), 0.0).r; \
            if (c.y >= 0.5) { v = v * 0.5 + 0.5; } return vec4(v, v, v, 1.0); }\n");
    }
    header.push_str("#define iResolution vec3(RENDERSIZE, 1.0)\n#define iTime TIME\n#define iTimeDelta TIMEDELTA\n\
        #define iFrame FRAMEINDEX\n#define iFrameRate 60.0\n#define iDate vec4(0.0)\n#define iSampleRate 44100.0\n\
        vec3 iChannelResolution[4];\n");
    match mouse {
        Some(i) => {
            let (x, y, down) = (PARAM_SLOT + i, PARAM_SLOT + i + 1, PARAM_SLOT + i + 2);
            let _ = writeln!(header, "vec4 vb_mouse() {{ vec2 m = vec2(vb_u[{x}].x, vb_u[{y}].x) * RENDERSIZE; \
                return vb_u[{down}].x > 0.5 ? vec4(m, m) : vec4(m, -m); }}\n#define iMouse vb_mouse()");
        }
        None => header.push_str("#define iMouse vec4(0.0)\n"),
    }
    let mut body = strip_directives(source);
    for (n, jack) in &channels {
        let read = match jack {
            Some(_) => format!("vb_img_vb_channel_{n}(c)"),
            // Shadertoy's sound texture has the spectrum in its lower row and the waveform above, 0 to 1.
            None => "vb_sound(c)".to_owned(),
        };
        let _ = writeln!(header, "vec4 vb_ch{n}(vec2 c) {{ return {read}; }}\nvec4 vb_ch{n}(vec2 c, float bias) {{ return vb_ch{n}(c); }}\n\
            vec4 vb_ch{n}_lod(vec2 c, float lod) {{ return vb_ch{n}(c); }}\n\
            vec4 vb_ch{n}_fetch(ivec2 p, int lod) {{ return vb_ch{n}((vec2(p) + 0.5) / RENDERSIZE); }}\n\
            ivec2 vb_ch{n}_size(int lod) {{ return ivec2(RENDERSIZE); }}");
        let name = format!("iChannel{n}");
        body = rewrite_calls(&body, "texture", &name, &format!("vb_ch{n}"));
        body = rewrite_calls(&body, "textureLod", &name, &format!("vb_ch{n}_lod"));
        body = rewrite_calls(&body, "texelFetch", &name, &format!("vb_ch{n}_fetch"));
        body = rewrite_calls(&body, "textureSize", &name, &format!("vb_ch{n}_size"));
    }
    let footer = "#undef gl_FragCoord\n#undef gl_FragColor\nvoid main() {\n\
        \x20   vb_fc = vec4(gl_FragCoord.x, RENDERSIZE.y - gl_FragCoord.y, gl_FragCoord.z, gl_FragCoord.w);\n\
        \x20   isf_FragNormCoord = vb_fc.xy / RENDERSIZE;\n\
        \x20   for (int k = 0; k < 4; k++) { iChannelResolution[k] = vec3(RENDERSIZE, 1.0); }\n\
        \x20   vec4 color = vec4(0.0);\n    mainImage(color, vb_fc.xy);\n    vb_out = vec4(color.rgb, 1.0);\n}\n";
    let wgsl = translate(file, &header, &body, footer)?;
    let category = if interface.inputs.is_empty() { Category::Generator } else { Category::Processor };
    Ok(module(module_id("st", file), stem(file), category, "An imported Shadertoy shader.".into(), interface, wgsl))
}

fn module(id: String, name: &str, category: Category, description: String, interface: Interface, wgsl: String) -> ModuleDef {
    ModuleDef { id, name: name.to_owned(), category, description, inputs: interface.inputs, params: interface.params,
        outputs: vec![PortDef { name: "out".into(), kind: PortKind::Rgb, default: 0.0 }], history: None, settings: Vec::new(),
        body: Body::Translated(wgsl), revision: 0, audio: interface.audio, geometry: None, family: None, fader: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_rewrite_only_for_the_named_argument() {
        let src = "a = IMG_NORM_PIXEL( inputImage ,uv); b = IMG_NORM_PIXEL(inputImage2, uv); c = IMG_THIS_PIXEL(inputImage);";
        let out = rewrite_calls(&rewrite_calls(src, "IMG_NORM_PIXEL", "inputImage", "vb_img_inputImage"), "IMG_THIS_PIXEL", "inputImage", "vb_this_inputImage");
        assert_eq!(out, "a = vb_img_inputImage(uv); b = IMG_NORM_PIXEL(inputImage2, uv); c = vb_this_inputImage();");
    }

    const INVERT: &str = r#"/*{
    "DESCRIPTION": "Inverts the image",
    "CREDIT": "test",
    "CATEGORIES": ["Color Effect"],
    "INPUTS": [
        { "NAME": "inputImage", "TYPE": "image" },
        { "NAME": "amount", "TYPE": "float", "DEFAULT": 1.0, "MIN": 0.0, "MAX": 1.0 },
        { "NAME": "tint", "TYPE": "color", "DEFAULT": [1.0, 0.5, 0.25, 1.0] },
        { "NAME": "mode", "TYPE": "long", "VALUES": [0, 2], "LABELS": ["plain", "double"], "DEFAULT": 2 }
    ]
}*/
precision highp float;
void main() {
    vec4 c = IMG_THIS_PIXEL(inputImage);
    vec4 t = texture2D(inputImage, isf_FragNormCoord);
    gl_FragColor = mix(c, vec4(1.0) - t, amount) * tint * float(mode + 1);
}
"#;

    #[test]
    fn isf_inputs_become_jacks_and_params() {
        let def = isf("Invert It.fs", INVERT).unwrap();
        assert_eq!((def.id.as_str(), def.name.as_str(), def.category), ("isf_invert_it", "Invert It", Category::Color));
        assert_eq!(def.inputs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["in"]);
        let params: Vec<&str> = def.params.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(params, ["amount", "tint_r", "tint_g", "tint_b", "mode"]);
        assert_eq!((def.params[4].default, def.params[4].choices.clone()), (1.0, vec!["plain".to_owned(), "double".to_owned()]));
        assert_eq!(def.description, "Inverts the image. By test.");
        crate::shader::validate_named(&def, "Invert It.fs").unwrap();
    }

    #[test]
    fn isf_errors_name_the_line_in_the_file_and_unsupported_features() {
        let broken = INVERT.replace("float(mode + 1)", "undefined_thing");
        let error = isf("bad.fs", &broken).unwrap_err();
        let line = INVERT.lines().position(|l| l.contains("float(mode + 1)")).unwrap() + 1;
        assert!(error.starts_with(&format!("bad.fs:{line}: ")), "{error}");
        let two = INVERT.replace("\"INPUTS\"", "\"PASSES\": [{}, {}], \"INPUTS\"");
        assert_eq!(isf("two.fs", &two).unwrap_err(), "two.fs: multi-pass ISF is not supported yet");
        let imported = INVERT.replace("\"INPUTS\"", "\"IMPORTED\": { \"noise\": { \"PATH\": \"noise.png\" } }, \"INPUTS\"");
        assert_eq!(isf("img.fs", &imported).unwrap_err(), "img.fs: imported images are not supported yet");
        assert_eq!(import(Kind::Isf, "v.fs", INVERT, true).unwrap_err(), "v.fs: ISF with a vertex shader is not supported yet");
    }

    #[test]
    fn shadertoy_channels_and_mouse_become_jacks_and_params() {
        let src = "// vbash: audio iChannel1\nvoid mainImage(out vec4 fragColor, in vec2 fragCoord) {\n\
            vec2 uv = fragCoord / iResolution.xy;\n\
            vec3 c = texture(iChannel0, uv).rgb + texture(iChannel1, vec2(uv.x, 0.25)).rrr;\n\
            fragColor = vec4(c * (iMouse.z > 0.0 ? 1.0 : 0.5) + 0.1 * sin(iTime), 1.0);\n}\n";
        let def = shadertoy("Wobble.glsl", src).unwrap();
        assert_eq!(def.id, "st_wobble");
        assert_eq!(def.inputs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["ch0"]);
        assert!(def.audio);
        assert_eq!(def.params.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["mouse_x", "mouse_y", "mouse_down"]);
        crate::shader::validate_named(&def, "Wobble.glsl").unwrap();
    }

    /// An ISF file whose only input is `input`, a JSON object.
    fn isf_with(input: &str) -> String { format!("/*{{ \"INPUTS\": [ {input} ] }}*/\nvoid main() {{ gl_FragColor = vec4(1.0); }}\n") }

    #[test]
    fn a_comment_opening_with_slash_star_slash_is_an_error_not_a_panic() {
        let error = isf("t.fs", "/*/ {} */\nvoid main() {}\n").unwrap_err();
        assert!(error.starts_with("t.fs: ISF header: "), "{error}");
        assert_eq!(isf("u.fs", "/*/ {}\nvoid main() {}\n").unwrap_err(), "u.fs: the ISF header comment is not closed");
    }

    #[test]
    fn isf_float_bounds_are_ordered_and_must_be_finite_and_apart() {
        let float = |extra: &str| isf("f.fs", &isf_with(&format!("{{ \"NAME\": \"x\", \"TYPE\": \"float\", {extra} }}")));
        let def = float("\"MIN\": 1.0, \"MAX\": -1.0").unwrap();
        assert_eq!((def.params[0].min, def.params[0].max, def.params[0].default), (-1.0, 1.0, -1.0));
        assert_eq!(float("\"MIN\": 0.5, \"MAX\": 0.5").unwrap_err(), "f.fs: input 'x': MIN and MAX must differ");
        let infinite = "f.fs: input 'x': MIN, MAX and DEFAULT must be finite";
        assert_eq!(float("\"MIN\": 0.0, \"MAX\": 1e300").unwrap_err(), infinite);
        assert_eq!(float("\"MIN\": -1e300, \"MAX\": 1.0").unwrap_err(), infinite);
        assert_eq!(float("\"MIN\": 0.0, \"MAX\": 1.0, \"DEFAULT\": 1e300").unwrap_err(), infinite);
    }

    #[test]
    fn isf_point_bounds_are_ordered_per_component_and_must_be_finite_and_apart() {
        let point = |extra: &str| isf("p.fs", &isf_with(&format!("{{ \"NAME\": \"pt\", \"TYPE\": \"point2D\", {extra} }}")));
        let def = point("\"MIN\": [1, 0], \"MAX\": [0, 2]").unwrap();
        assert_eq!(def.params.iter().map(|p| (p.name.as_str(), p.min, p.max, p.default)).collect::<Vec<_>>(),
            [("pt_x", 0.0, 1.0, 0.5), ("pt_y", 0.0, 2.0, 1.0)]);
        assert_eq!(point("\"MIN\": [0, 1], \"MAX\": [1, 1]").unwrap_err(), "p.fs: input 'pt': MIN and MAX must differ");
        let infinite = "p.fs: input 'pt': MIN, MAX and DEFAULT must be finite";
        assert_eq!(point("\"MIN\": [0, 0], \"MAX\": [1e300, 1]").unwrap_err(), infinite);
        assert_eq!(point("\"MIN\": [0, 0], \"MAX\": [1, 1], \"DEFAULT\": [0.5, 1e300]").unwrap_err(), infinite);
    }

    #[test]
    fn isf_long_inputs_have_a_bounded_number_of_choices() {
        let long = |extra: &str| isf("l.fs", &isf_with(&format!("{{ \"NAME\": \"n\", \"TYPE\": \"long\", {extra} }}")));
        let too_many = "l.fs: input 'n' has more than 64 values";
        assert_eq!(long("\"MIN\": 0, \"MAX\": 1e10").unwrap_err(), too_many);
        assert_eq!(long("\"MIN\": -1e10, \"MAX\": 1e10").unwrap_err(), too_many);
        assert_eq!(long("\"MIN\": 0, \"MAX\": 64").unwrap_err(), too_many);
        let values: Vec<String> = (0..65).map(|v| v.to_string()).collect();
        assert_eq!(long(&format!("\"VALUES\": [{}]", values.join(", "))).unwrap_err(), too_many);
        let def = long("\"MIN\": 0, \"MAX\": 63").unwrap();
        assert_eq!(def.params[0].choices.len(), 64);
        crate::shader::validate_named(&def, "l.fs").unwrap();
    }

    #[test]
    fn shadertoy_with_two_audio_channels_defines_the_sound_helper_once() {
        let src = "// vbash: audio iChannel0\n// vbash: audio iChannel1\nvoid mainImage(out vec4 fragColor, in vec2 fragCoord) {\n\
            fragColor = texture(iChannel0, vec2(fragCoord.x / iResolution.x, 0.25)) + texture(iChannel1, vec2(0.5, 0.75));\n}\n";
        let def = shadertoy("Two.glsl", src).unwrap();
        assert!(def.audio && def.inputs.is_empty());
        crate::shader::validate_named(&def, "Two.glsl").unwrap();
    }
}
