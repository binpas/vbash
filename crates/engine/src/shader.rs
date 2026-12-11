// SPDX-License-Identifier: GPL-3.0-only

//! WGSL codegen for shader modules. The author's file comes first, unchanged,
//! so compiler line numbers match the file; the generated bindings, helpers
//! and entry points follow.
//!
//! The author writes `fn render(uv: vec2f) -> Out` (`module` is a reserved
//! word in WGSL).

use std::fmt::Write as _;

use vbash_core::def::{Body, Family, HistorySource, ModuleDef, PortKind, Primitive};

/// Uniform slots: 0 frame, 1 history, 2.. jacks, 16.. params, 48..50 audio, 50..53 triggers, 53 tempo (beats, bpm).
pub const UNIFORM_SLOTS: usize = 64;
pub const JACK_SLOT: usize = 2;
pub const PARAM_SLOT: usize = 16;
/// `(level, low, mid, high)` and `(beat, beat count, seconds since the beat, 0)`.
pub const AUDIO_SLOT: usize = 48;
/// `(trigger count, 0, 0, 0)`, then the ages of the last eight triggers, newest first.
pub const TRIGGER_SLOT: usize = 50;
/// `(beats, bpm, 0, 0)`: beats since beat 1 of bar 1, wrapped every 4096 beats.
pub const TEMPO_SLOT: usize = 53;
/// The texture binding of the history ring in group 1.
pub const HISTORY_BINDING: u32 = 15;
/// The audio texture in group 0: row 0 the waveform (r left, g right), row 1 the log spectrum.
pub const AUDIO_BINDING: u32 = 2;

// The jack slots and the param slots hold everything a module may declare.
const _: () = assert!(JACK_SLOT + vbash_core::def::MAX_INPUT_JACKS <= PARAM_SLOT, "the jack slots overlap the param slots");
const _: () = assert!(PARAM_SLOT + vbash_core::def::MAX_PARAMS <= AUDIO_SLOT, "the param slots overlap the audio slots");

pub fn source(def: &ModuleDef) -> &str {
    match &def.body { Body::Shader(source) => source, Body::Translated(_) | Body::Native(_) => "" }
}

pub fn generate(def: &ModuleDef) -> String {
    if let Body::Translated(wgsl) = &def.body { return wgsl.clone(); }
    let mut s = String::from(source(def));
    if !s.ends_with('\n') { s.push('\n'); }
    s.push_str("\n// ---- vbash generated ----\n");
    s.push_str("@group(0) @binding(0) var<uniform> vb_u: array<vec4f, 64>;\n@group(0) @binding(1) var vb_samp: sampler;\n");
    let jacks: Vec<(&str, PortKind)> = def.input_jacks().collect();
    for j in 0..jacks.len() {
        let _ = writeln!(s, "@group(1) @binding({j}) var vb_tex_{j}: texture_2d<f32>;");
    }
    if def.history.is_some() {
        let _ = writeln!(s, "@group(1) @binding({HISTORY_BINDING}) var vb_hist: texture_2d_array<f32>;");
    }
    if def.audio {
        let _ = writeln!(s, "@group(0) @binding({AUDIO_BINDING}) var vb_audio: texture_2d<f32>;");
        let (a, b) = (AUDIO_SLOT, AUDIO_SLOT + 1);
        let _ = write!(s, "\
fn audio_wave(t: f32) -> vec2f {{ return textureSampleLevel(vb_audio, vb_samp, vec2f(t, 0.25), 0.0).rg; }}
fn audio_spectrum(f: f32) -> f32 {{ return textureSampleLevel(vb_audio, vb_samp, vec2f(f, 0.75), 0.0).r; }}
fn audio_level() -> f32 {{ return vb_u[{a}].x; }}
fn audio_low() -> f32 {{ return vb_u[{a}].y; }}
fn audio_mid() -> f32 {{ return vb_u[{a}].z; }}
fn audio_high() -> f32 {{ return vb_u[{a}].w; }}
fn audio_beat() -> bool {{ return vb_u[{b}].x > 0.5; }}
fn beat_count() -> u32 {{ return u32(vb_u[{b}].y); }}
fn since_beat() -> f32 {{ return vb_u[{b}].z; }}
");
    }
    if def.family == Some(Family::Trigger) {
        let (c, a) = (TRIGGER_SLOT, TRIGGER_SLOT + 1);
        let _ = write!(s, "\
fn trigger_count() -> u32 {{ return u32(vb_u[{c}].x); }}
fn trigger_age(k: u32) -> f32 {{ return vb_u[{a} + min(k, 7u) / 4u][min(k, 7u) % 4u]; }}
fn since_trigger() -> f32 {{ return trigger_age(0u); }}
fn trigger_seed(k: u32) -> f32 {{ return fract(sin(f32(k) * 78.233 + 1.7) * 43758.5453); }}
");
    }
    s.push_str(concat!(
        "fn vb_time() -> f32 { return vb_u[0].z; }\n",
        "fn vb_resolution() -> vec2f { return vb_u[0].xy; }\n",
        "fn vb_aspect() -> f32 { return vb_u[0].w; }\n",
        "fn vb_frame() -> u32 { return u32(vb_u[1].x); }\n",
        "fn luma(c: vec3f) -> f32 { return dot(c, vec3f(0.2126, 0.7152, 0.0722)); }\n",
    ));
    let _ = writeln!(s, "fn vb_beats() -> f32 {{ return vb_u[{TEMPO_SLOT}].x; }}\nfn vb_bpm() -> f32 {{ return vb_u[{TEMPO_SLOT}].y; }}");
    for j in 0..jacks.len() {
        let slot = JACK_SLOT + j;
        let _ = writeln!(s, "fn vb_jack_{j}(uv: vec2f) -> vec3f {{\n    let j = vb_u[{slot}];\n    \
            if (j.x == 1.0) {{ return textureSampleLevel(vb_tex_{j}, vb_samp, uv, 0.0).rgb; }}\n    \
            if (j.x == 2.0) {{ return vec3f(j.y); }}\n    return vec3f(j.z);\n}}");
    }
    for (j, port) in def.inputs.iter().enumerate() {
        let n = &port.name;
        match port.kind {
            PortKind::Rgb => { let _ = writeln!(s, "fn in_{n}(uv: vec2f) -> vec3f {{ return vb_jack_{j}(uv); }}"); }
            _ => { let _ = writeln!(s, "fn in_{n}(uv: vec2f) -> f32 {{ return luma(vb_jack_{j}(uv)); }}"); }
        }
        let _ = writeln!(s, "fn patched_{n}() -> bool {{ return vb_u[{}].x != 0.0; }}", JACK_SLOT + j);
    }
    let mut cv_jack = def.inputs.len();
    for (i, p) in def.params.iter().enumerate() {
        let slot = PARAM_SLOT + i;
        if p.cv {
            let _ = writeln!(s, "fn p_{}(uv: vec2f) -> f32 {{\n    let q = vb_u[{slot}];\n    \
                return clamp(q.x + q.y * luma(vb_jack_{cv_jack}(uv)) * (q.w - q.z), q.z, q.w);\n}}", p.name);
            cv_jack += 1;
        } else {
            let _ = writeln!(s, "fn p_{}(uv: vec2f) -> f32 {{ return vb_u[{slot}].x; }}", p.name);
        }
    }
    if def.history.is_some() {
        s.push_str(concat!(
            "fn history(k: i32, uv: vec2f) -> vec3f {\n",
            "    let len = max(i32(vb_u[1].z), 1);\n",
            "    let head = i32(vb_u[1].y);\n",
            "    let layer = ((head - 1 - clamp(k, 0, len - 1)) % len + len) % len;\n",
            "    return textureSampleLevel(vb_hist, vb_samp, uv, layer, 0.0).rgb;\n",
            "}\n",
        ));
    }
    if let Some(g) = def.geometry {
        s.push_str(&geometry_entry(g.primitive));
        return s;
    }
    s.push_str("struct Out {\n");
    for p in &def.outputs {
        let ty = if p.kind == PortKind::Rgb { "vec3f" } else { "f32" };
        let _ = writeln!(s, "    {}: {ty},", p.name);
    }
    s.push_str("}\nstruct VbTargets {\n");
    for k in 0..def.outputs.len() {
        let _ = writeln!(s, "    @location({k}) o{k}: vec4f,");
    }
    s.push_str(concat!(
        "}\n",
        "@vertex fn vb_vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {\n",
        "    let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));\n",
        "    return vec4f(p * 2.0 - 1.0, 0.0, 1.0);\n",
        "}\n",
        "@fragment fn vb_fs(@builtin(position) p: vec4f) -> VbTargets {\n",
        "    let uv = p.xy / vb_u[0].xy;\n",
        "    let o = render(uv);\n",
        "    var t: VbTargets;\n",
    ));
    for (k, p) in def.outputs.iter().enumerate() {
        let value = if p.kind == PortKind::Rgb { format!("o.{}", p.name) } else { format!("vec3f(o.{})", p.name) };
        let _ = writeln!(s, "    t.o{k} = vec4f({value}, 1.0);");
    }
    s.push_str("    return t;\n}\n");
    s
}

/// The entry points of a geometry module: each primitive becomes screen-aligned
/// quads around the author's `vertex(v, i)` points, with a one-pixel soft edge.
fn geometry_entry(primitive: Primitive) -> String {
    let mut s = String::from("\
struct Point { position: vec2f, color: vec3f, alpha: f32, width: f32 }
struct VbVary { @builtin(position) pos: vec4f, @location(0) color: vec4f, @location(1) local: vec2f, @location(2) half: f32 }
fn vb_px(p: vec2f) -> vec2f { return vec2f(p.x / vb_aspect() + 0.5, p.y + 0.5) * vb_u[0].xy; }
fn vb_clip(px: vec2f) -> vec4f { return vec4f(px.x / vb_u[0].x * 2.0 - 1.0, 1.0 - px.y / vb_u[0].y * 2.0, 0.0, 1.0); }
fn vb_half(width: f32) -> f32 { return max(width * vb_u[0].y / 1080.0, 1.0) * 0.5; }
@fragment fn vb_fs(v: VbVary) -> @location(0) vec4f {
    let a = v.color.a * clamp(v.half - length(v.local) + 0.5, 0.0, 1.0);
    return vec4f(v.color.rgb * a, a);
}
@vertex fn vb_vs(@builtin(vertex_index) idx: u32, @builtin(instance_index) inst: u32) -> VbVary {
    var v: VbVary;
");
    let body = match primitive {
        Primitive::Lines | Primitive::LineStrip => {
            let (va, vb) = if primitive == Primitive::Lines { ("seg * 2u", "seg * 2u + 1u") } else { ("seg", "seg + 1u") };
            format!("    let seg = idx / 6u;
    var corners = array<vec2f, 6>(vec2f(0.0, -1.0), vec2f(1.0, -1.0), vec2f(1.0, 1.0), vec2f(0.0, -1.0), vec2f(1.0, 1.0), vec2f(0.0, 1.0));
    let c = corners[idx % 6u];
    let a = vertex({va}, inst);
    let b = vertex({vb}, inst);
    let pa = vb_px(a.position);
    let pb = vb_px(b.position);
    let hw = vb_half(mix(a.width, b.width, c.x));
    let reach = hw + 1.0;
    let span = length(pb - pa);
    let d = select(vec2f(1.0, 0.0), (pb - pa) / span, span > 1e-4);
    let n = vec2f(-d.y, d.x);
    v.pos = vb_clip(mix(pa, pb, c.x) + d * (c.x * 2.0 - 1.0) * reach + n * c.y * reach);
    v.color = mix(vec4f(a.color, a.alpha), vec4f(b.color, b.alpha), c.x);
    v.local = vec2f(0.0, c.y * reach);
    v.half = hw;
")
        }
        Primitive::Points => "    var corners = array<vec2f, 6>(vec2f(-1.0, -1.0), vec2f(1.0, -1.0), vec2f(1.0, 1.0), vec2f(-1.0, -1.0), vec2f(1.0, 1.0), vec2f(-1.0, 1.0));
    let c = corners[idx % 6u];
    let p = vertex(idx / 6u, inst);
    let hw = vb_half(p.width);
    let reach = hw + 1.0;
    v.pos = vb_clip(vb_px(p.position) + c * reach);
    v.color = vec4f(p.color, p.alpha);
    v.local = c * reach;
    v.half = hw;
".to_owned(),
        Primitive::Triangles => "    let p = vertex(idx, inst);
    v.pos = vb_clip(vb_px(p.position));
    v.color = vec4f(p.color, p.alpha);
    v.local = vec2f(0.0);
    v.half = 1e6;
".to_owned(),
    };
    s.push_str(&body);
    s.push_str("    return v;\n}\n");
    s
}

/// How many vertices a geometry module draws for `vertices` author vertices.
pub fn draw_count(primitive: Primitive, vertices: u32) -> u32 {
    match primitive {
        Primitive::Lines => vertices / 2 * 6,
        Primitive::LineStrip => vertices.saturating_sub(1) * 6,
        Primitive::Points => vertices * 6,
        Primitive::Triangles => vertices - vertices % 3,
    }
}

/// Parses and validates the generated shader. Errors carry the author's line numbers.
pub fn validate(def: &ModuleDef) -> Result<(), String> { validate_named(def, &format!("{}.wgsl", def.id)) }

/// [`validate`], with errors naming `file`.
pub fn validate_named(def: &ModuleDef, file: &str) -> Result<(), String> {
    let source = generate(def);
    let module = naga::front::wgsl::parse_str(&source).map_err(|e| e.emit_to_string_with_path(&source, file))?;
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::default())
        .validate(&module)
        .map_err(|e| e.emit_to_string_with_path(&source, file))?;
    Ok(())
}

/// Which jack the history ring records, as an input jack or output index.
pub fn history_source(def: &ModuleDef) -> Option<(HistorySource, usize, u32)> {
    let h = def.history.as_ref()?;
    let index = match &h.source {
        HistorySource::Input(name) => def.input_jack_index(name)?,
        HistorySource::Output(name) => def.output_index(name)?,
    };
    Some((h.source.clone(), index, h.frames))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vbash_core::def::parse_shader;

    #[test]
    fn bad_shader_reports_line() {
        let text = "//! id = \"bad\"\n//! name = \"Bad\"\n//! category = \"processor\"\n//! description = \"Undeclared input.\"\n\
            //! [[outputs]]\n//! name = \"out\"\n//! kind = \"mono\"\n\n\
            fn render(uv: vec2f) -> Out { var o: Out; o.out = in_missing(uv); return o; }\n";
        assert!(text.lines().nth(8).unwrap().starts_with("fn render"));
        let def = parse_shader("bad.wgsl", text).unwrap();
        let error = validate(&def).unwrap_err();
        assert!(error.contains("bad.wgsl:9:"), "{error}");
    }

    fn scope(audio: bool) -> String {
        format!("//! id = \"wave\"\n//! name = \"Wave\"\n//! category = \"generator\"\n//! audio = {audio}\n\
            //! [[outputs]]\n//! name = \"out\"\n//! kind = \"mono\"\n\
            fn render(uv: vec2f) -> Out {{ var o: Out; o.out = audio_wave(uv.x).x + audio_spectrum(uv.x) + audio_level() \
            + select(0.0, 1.0, audio_beat()) + f32(beat_count()) + since_beat(); return o; }}\n")
    }

    #[test]
    fn audio_helpers_exist_only_with_audio() {
        validate(&parse_shader("wave.wgsl", &scope(true)).unwrap()).unwrap();
        let error = validate(&parse_shader("wave.wgsl", &scope(false)).unwrap()).unwrap_err();
        assert!(error.contains("audio_wave"), "{error}");
    }
}
