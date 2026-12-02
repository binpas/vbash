// SPDX-License-Identifier: GPL-3.0-only
//! id = "scope_lissajous"
//! name = "Lissajous Trails"
//! category = "generator"
//! description = "Left against right as a figure, with turning copies trailing behind."
//! family = "scope"
//! labels = ["Size", "Spread", "Hue"]
//! audio = true
//! type = "geometry"
//! geometry = { primitive = "line_strip", vertices = 1024, instances = 4 }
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
//! default = 0.3
//! cv = true
//! [[params]]
//! name = "c"
//! min = 0
//! max = 1
//! default = 0.3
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
    let w = audio_wave(f32(v) / 1023.0) * mix(0.3, 2.0, p_a(c));
    let fi = f32(i);
    let a = fi * p_b(c) * 0.8 + vb_time() * p_speed(c) * 0.3;
    let p = vec2f(w.x, -w.y) * 0.35;
    return Point(vec2f(p.x * cos(a) - p.y * sin(a), p.x * sin(a) + p.y * cos(a)), palette(p_c(c) + fi * 0.1), 1.0 / (1.0 + fi), 2.0);
}
