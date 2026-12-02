// SPDX-License-Identifier: GPL-3.0-only
//! id = "scope_bloom"
//! name = "Circle Bloom"
//! category = "generator"
//! description = "Rings of the waveform blooming outward from the middle."
//! family = "scope"
//! labels = ["Radius", "Wobble", "Hue"]
//! audio = true
//! type = "geometry"
//! geometry = { primitive = "line_strip", vertices = 1025, instances = 6 }
//! [[params]]
//! name = "a"
//! min = 0
//! max = 1
//! default = 0.3
//! cv = true
//! [[params]]
//! name = "b"
//! min = 0
//! max = 1
//! default = 0.5
//! cv = true
//! [[params]]
//! name = "c"
//! min = 0
//! max = 1
//! default = 0.6
//! cv = true
//! [[params]]
//! name = "speed"
//! label = "Speed"
//! min = 0
//! max = 4
//! default = 1.0
//! cv = true
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

const TAU: f32 = 6.283185307179586;
fn palette(h: f32) -> vec3f { return 0.5 + 0.5 * cos(TAU * (h + vec3f(0.0, 0.33, 0.67))); }

fn vertex(v: u32, i: u32) -> Point {
    let c = vec2f(0.5);
    let t = f32(v % 1024u) / 1024.0;
    let w = audio_wave(t).x * mix(0.2, 2.0, p_b(c));
    let grow = fract(vb_time() * p_speed(c) * 0.25 + f32(i) / 6.0);
    let r = (mix(0.05, 0.35, p_a(c)) + grow * 0.3) * (1.0 + w * 0.5);
    let a = t * TAU;
    return Point(r * vec2f(cos(a), sin(a)), palette(p_c(c) + f32(i) * 0.08), 1.0 - grow, 2.0 + 4.0 * (1.0 - grow));
}
