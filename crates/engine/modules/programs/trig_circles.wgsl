// SPDX-License-Identifier: GPL-3.0-only
//! id = "trig_circles"
//! name = "Bursting Circles"
//! category = "generator"
//! description = "Each trigger bursts a ring somewhere on screen."
//! family = "trigger"
//! labels = ["Spread", "Decay", "Hue"]
//! type = "geometry"
//! geometry = { primitive = "line_strip", vertices = 65, instances = 8 }
//! [[inputs]]
//! name = "trigger"
//! kind = "mono"
//! [[params]]
//! name = "a"
//! min = 0
//! max = 1
//! default = 0.8
//! cv = true
//! [[params]]
//! name = "b"
//! min = 0
//! max = 1
//! default = 0.4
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
//! default = 1.0
//! cv = true
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

const TAU: f32 = 6.283185307179586;
fn palette(h: f32) -> vec3f { return 0.5 + 0.5 * cos(TAU * (h + vec3f(0.0, 0.33, 0.67))); }

fn vertex(v: u32, i: u32) -> Point {
    let c = vec2f(0.5);
    let age = trigger_age(i);
    let k = trigger_count() - i;
    let center = (vec2f(trigger_seed(k + 101u), trigger_seed(k + 202u)) - 0.5) * vec2f(vb_aspect(), 1.0) * p_a(c);
    let r = age * 0.4 * p_speed(c);
    let a = f32(v) / 64.0 * TAU;
    let alpha = exp(-age * mix(0.5, 4.0, p_b(c)));
    return Point(center + r * vec2f(cos(a), sin(a)), palette(p_c(c) + trigger_seed(k) * 0.3), alpha, 4.0);
}
