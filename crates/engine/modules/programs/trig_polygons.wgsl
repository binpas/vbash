// SPDX-License-Identifier: GPL-3.0-only
//! id = "trig_polygons"
//! name = "Polygon Spray"
//! category = "generator"
//! description = "Each trigger throws a spinning polygon that grows and fades."
//! family = "trigger"
//! labels = ["Size", "Decay", "Hue"]
//! type = "geometry"
//! geometry = { primitive = "line_strip", vertices = 9, instances = 8 }
//! [[inputs]]
//! name = "trigger"
//! kind = "mono"
//! [[params]]
//! name = "a"
//! min = 0
//! max = 1
//! default = 0.4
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
//! default = 0.3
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
    let sides = 3u + u32(trigger_seed(k + 7u) * 5.0);
    let a = f32(min(v, sides) % sides) / f32(sides) * TAU + age * p_speed(c) * 2.0 + trigger_seed(k) * TAU;
    let size = mix(0.05, 0.3, p_a(c)) * (1.0 + age * 2.0);
    let center = (vec2f(trigger_seed(k + 31u), trigger_seed(k + 47u)) - 0.5) * vec2f(vb_aspect(), 1.0) * 0.6;
    return Point(center + size * vec2f(cos(a), sin(a)), palette(p_c(c) + trigger_seed(k + 3u) * 0.5),
        exp(-age * mix(0.3, 3.0, p_b(c))), 3.0);
}
