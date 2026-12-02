// SPDX-License-Identifier: GPL-3.0-only
//! id = "scope"
//! name = "Scope"
//! category = "generator"
//! description = "The live audio waveform as a line, a ring, or a left/right Lissajous figure."
//! audio = true
//! type = "geometry"
//! geometry = { primitive = "line_strip", vertices = 1025 }
//! [[params]]
//! name = "mode"
//! label = "Mode"
//! choices = ["line", "circle", "xy"]
//! [[params]]
//! name = "gain"
//! label = "Gain"
//! min = 0
//! max = 4
//! default = 1
//! cv = true
//! [[params]]
//! name = "size"
//! label = "Size"
//! min = 0.1
//! max = 1
//! default = 0.6
//! cv = true
//! [[params]]
//! name = "width"
//! label = "Width"
//! min = 0.5
//! max = 8
//! default = 2
//! [[params]]
//! name = "hue"
//! label = "Hue"
//! min = 0
//! max = 1
//! default = 0.5
//! cv = true
//! [[params]]
//! name = "rotate"
//! label = "Rotate"
//! min = -0.5
//! max = 0.5
//! default = 0
//! cv = true
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

const TAU: f32 = 6.283185307179586;

fn vertex(v: u32, i: u32) -> Point {
    let c = vec2f(0.5);
    let mode = i32(p_mode(c) + 0.5);
    // Rings close back on their first sample; lines stop at the last one.
    let k = select(min(v, 1023u), v % 1024u, mode == 1);
    let t = f32(k) / 1023.0;
    let w = audio_wave(t) * p_gain(c);
    let size = p_size(c);
    var p: vec2f;
    switch (mode) {
        case 1: {
            let r = size * 0.5 * (0.6 + 0.4 * clamp(w.x, -1.0, 1.0));
            p = r * vec2f(cos(t * TAU), sin(t * TAU));
        }
        case 2: { p = vec2f(w.x, -w.y) * size * 0.5; }
        default: { p = vec2f((t - 0.5) * size * vb_aspect(), -w.x * size * 0.5); }
    }
    let a = p_rotate(c) * TAU;
    p = vec2f(p.x * cos(a) - p.y * sin(a), p.x * sin(a) + p.y * cos(a));
    let color = 0.5 + 0.5 * cos(TAU * (p_hue(c) + vec3f(0.0, 0.33, 0.67)));
    return Point(p, color, 1.0, p_width(c));
}
