// SPDX-License-Identifier: GPL-3.0-only
//! id = "trig_bars"
//! name = "Falling Bars"
//! category = "generator"
//! description = "Each trigger drops a bar from the top."
//! family = "trigger"
//! labels = ["Length", "Width", "Hue"]
//! type = "geometry"
//! geometry = { primitive = "lines", vertices = 2, instances = 8 }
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
//! default = 0.3
//! cv = true
//! [[params]]
//! name = "c"
//! min = 0
//! max = 1
//! default = 0.1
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
    let x = (trigger_seed(k) - 0.5) * vb_aspect() * 0.9;
    let len = mix(0.05, 0.5, p_a(c));
    let y = -0.5 + age * p_speed(c) * 0.5;
    return Point(vec2f(x, select(y, y - len, v == 1u)), palette(p_c(c) + trigger_seed(k) * 0.4),
        exp(-age * 0.3), mix(4.0, 60.0, p_b(c)));
}
