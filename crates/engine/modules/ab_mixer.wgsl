// SPDX-License-Identifier: GPL-3.0-only
//! id = "ab_mixer"
//! name = "A/B Mixer"
//! category = "processor"
//! description = "Two buses of two layers: A1 and A2 stack on bus A, B1 and B2 on bus B, each with its own opacity and blend mode. The crossfader fades from bus A to bus B."
//! fader = "crossfade"
//! [[inputs]]
//! name = "a1"
//! kind = "rgb"
//! default = 0
//! [[inputs]]
//! name = "b1"
//! kind = "rgb"
//! default = 0
//! [[inputs]]
//! name = "a2"
//! kind = "rgb"
//! default = 0
//! [[inputs]]
//! name = "b2"
//! kind = "rgb"
//! default = 0
//! [[params]]
//! name = "opacity_a1"
//! label = "Opacity A1"
//! min = 0
//! max = 1
//! default = 1
//! [[params]]
//! name = "blend_a1"
//! label = "Blend A1"
//! choices = ["normal", "add", "screen", "multiply", "difference", "overlay"]
//! [[params]]
//! name = "opacity_b1"
//! label = "Opacity B1"
//! min = 0
//! max = 1
//! default = 1
//! [[params]]
//! name = "blend_b1"
//! label = "Blend B1"
//! choices = ["normal", "add", "screen", "multiply", "difference", "overlay"]
//! [[params]]
//! name = "opacity_a2"
//! label = "Opacity A2"
//! min = 0
//! max = 1
//! default = 1
//! [[params]]
//! name = "blend_a2"
//! label = "Blend A2"
//! choices = ["normal", "add", "screen", "multiply", "difference", "overlay"]
//! [[params]]
//! name = "opacity_b2"
//! label = "Opacity B2"
//! min = 0
//! max = 1
//! default = 1
//! [[params]]
//! name = "blend_b2"
//! label = "Blend B2"
//! choices = ["normal", "add", "screen", "multiply", "difference", "overlay"]
//! [[params]]
//! name = "crossfade"
//! label = "A/B"
//! min = 0
//! max = 1
//! default = 0
//! cv = true
//! [[params]]
//! name = "curve"
//! label = "Curve"
//! choices = ["linear", "power"]
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

const HALF_PI: f32 = 1.5707963267948966;

fn ab_blend(base: vec3f, layer: vec3f, mode: f32) -> vec3f {
    switch (i32(mode + 0.5)) {
        case 1: { return base + layer; }
        case 2: { return 1.0 - (1.0 - base) * (1.0 - layer); }
        case 3: { return base * layer; }
        case 4: { return abs(base - layer); }
        case 5: { return select(1.0 - 2.0 * (1.0 - base) * (1.0 - layer), 2.0 * base * layer, base < vec3f(0.5)); }
        default: { return layer; }
    }
}

/// Black, then the lower layer, then the upper one, each where it is patched.
fn stack(lo: vec3f, lo_on: bool, lo_op: f32, lo_mode: f32, hi: vec3f, hi_on: bool, hi_op: f32, hi_mode: f32) -> vec3f {
    var c = vec3f(0.0);
    if (lo_on) { c = mix(c, ab_blend(c, lo, lo_mode), lo_op); }
    if (hi_on) { c = mix(c, ab_blend(c, hi, hi_mode), hi_op); }
    return c;
}

fn render(uv: vec2f) -> Out {
    let bus_a = stack(in_a1(uv), patched_a1(), p_opacity_a1(uv), p_blend_a1(uv),
        in_a2(uv), patched_a2(), p_opacity_a2(uv), p_blend_a2(uv));
    let bus_b = stack(in_b1(uv), patched_b1(), p_opacity_b1(uv), p_blend_b1(uv),
        in_b2(uv), patched_b2(), p_opacity_b2(uv), p_blend_b2(uv));
    let x = p_crossfade(uv);
    var o: Out;
    if (p_curve(uv) < 0.5) {
        o.out = bus_a * (1.0 - x) + bus_b * x;
    } else {
        o.out = bus_a * cos(x * HALF_PI) + bus_b * sin(x * HALF_PI);
    }
    return o;
}
