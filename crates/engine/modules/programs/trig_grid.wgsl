// SPDX-License-Identifier: GPL-3.0-only
//! id = "trig_grid"
//! name = "Grid Pulse"
//! category = "generator"
//! description = "A grid of dots that ripples out from each trigger."
//! family = "trigger"
//! labels = ["Size", "Sharpness", "Hue"]
//! type = "geometry"
//! geometry = { primitive = "points", vertices = 576 }
//! [[inputs]]
//! name = "trigger"
//! kind = "mono"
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
    let uv = (vec2f(f32(v % 32u), f32(v / 32u)) + 0.5) / vec2f(32.0, 18.0);
    let p = (uv - 0.5) * vec2f(vb_aspect(), 1.0);
    var glow = 0.0;
    for (var j = 0u; j < 8u; j++) {
        let age = trigger_age(j);
        let k = trigger_count() - j;
        let origin = (vec2f(trigger_seed(k + 11u), trigger_seed(k + 23u)) - 0.5) * vec2f(vb_aspect(), 1.0);
        glow += exp(-abs(length(p - origin) - age * p_speed(c) * 0.6) * mix(8.0, 40.0, p_b(c))) * exp(-age * 1.5);
    }
    return Point(p, palette(p_c(c) + glow * 0.2), clamp(glow + 0.08, 0.0, 1.0), 2.0 + mix(2.0, 30.0, p_a(c)) * min(glow, 1.5));
}
