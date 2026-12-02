// SPDX-License-Identifier: GPL-3.0-only
//! id = "scope_bars"
//! name = "Mirror Bars"
//! category = "generator"
//! description = "Spectrum bars growing up and down from the middle line."
//! family = "scope"
//! labels = ["Gain", "Width", "Hue"]
//! audio = true
//! type = "geometry"
//! geometry = { primitive = "lines", vertices = 2, instances = 64 }
//! [[params]]
//! name = "a"
//! min = 0
//! max = 1
//! default = 0.5
//! cv = true
//! [[params]]
//! name = "b"
//! min = 0
//! max = 1
//! default = 0.6
//! cv = true
//! [[params]]
//! name = "c"
//! min = 0
//! max = 1
//! default = 0.0
//! cv = true
//! [[params]]
//! name = "speed"
//! label = "Speed"
//! min = 0
//! max = 4
//! default = 0.5
//! cv = true
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

const TAU: f32 = 6.283185307179586;
fn palette(h: f32) -> vec3f { return 0.5 + 0.5 * cos(TAU * (h + vec3f(0.0, 0.33, 0.67))); }

fn vertex(v: u32, i: u32) -> Point {
    let c = vec2f(0.5);
    let f = (f32(i) + 0.5) / 64.0;
    let level = clamp(audio_spectrum(f) * mix(0.3, 2.0, p_a(c)), 0.0, 1.0) * 0.45;
    let x = (f - 0.5) * vb_aspect() * 0.95;
    let width = 1080.0 * vb_aspect() / 64.0 * mix(0.2, 0.9, p_b(c));
    return Point(vec2f(x, select(level, -level, v == 1u)), palette(p_c(c) + f * 0.5 + vb_time() * p_speed(c) * 0.05), 1.0, width);
}
