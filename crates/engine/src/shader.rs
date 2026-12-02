// SPDX-License-Identifier: GPL-3.0-only

//! WGSL codegen for shader modules. The author's file comes first, unchanged,
//! so compiler line numbers match the file; the generated bindings, helpers
//! and entry points follow.
//!
//! The author writes `fn render(uv: vec2f) -> Out` (`module` is a reserved
//! word in WGSL).

use std::fmt::Write as _;

use vbash_core::def::{Body, HistorySource, ModuleDef, PortKind};

/// Uniform slots: 0 frame, 1 history, 2.. jacks, 16.. params.
pub const UNIFORM_SLOTS: usize = 64;
pub const JACK_SLOT: usize = 2;
pub const PARAM_SLOT: usize = 16;
/// The texture binding of the history ring in group 1.
pub const HISTORY_BINDING: u32 = 15;

pub fn source(def: &ModuleDef) -> &str {
    match &def.body { Body::Shader(source) => source, Body::Native(_) => "" }
}

pub fn generate(def: &ModuleDef) -> String {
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
    s.push_str(concat!(
        "fn vb_time() -> f32 { return vb_u[0].z; }\n",
        "fn vb_resolution() -> vec2f { return vb_u[0].xy; }\n",
        "fn vb_aspect() -> f32 { return vb_u[0].w; }\n",
        "fn vb_frame() -> u32 { return u32(vb_u[1].x); }\n",
        "fn luma(c: vec3f) -> f32 { return dot(c, vec3f(0.2126, 0.7152, 0.0722)); }\n",
    ));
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
}
