// SPDX-License-Identifier: GPL-3.0-only
//! id = "scope_line"
//! name = "Line"
//! category = "generator"
//! description = "The live waveform drawn across the screen."
//! family = "scope"
//! labels = ["Gain", "Width", "Hue"]
//! audio = true
//! type = "geometry"
//! geometry = { primitive = "line_strip", vertices = 1024 }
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
//! default = 0.2
//! cv = true
//! [[params]]
//! name = "c"
//! min = 0
//! max = 1
//! default = 0.5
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
    let t = f32(v) / 1023.0;
    let w = audio_wave(t).x * mix(0.5, 4.0, p_a(c));
    let hue = p_c(c) + vb_time() * p_speed(c) * 0.05 + t * 0.2;
    return Point(vec2f((t - 0.5) * vb_aspect() * 0.9, -w * 0.4), palette(hue), 1.0, mix(1.0, 10.0, p_b(c)));
}
