// SPDX-License-Identifier: GPL-3.0-only
//! id = "starfield"
//! name = "Starfield"
//! category = "generator"
//! description = "Stars fly out of the centre; every beat pushes them forward."
//! audio = true
//! type = "geometry"
//! geometry = { primitive = "points", vertices = "stars" }
//! [[params]]
//! name = "stars"
//! label = "Stars"
//! min = 64
//! max = 4096
//! default = 800
//! integer = true
//! [[params]]
//! name = "speed"
//! label = "Speed"
//! min = 0
//! max = 4
//! default = 1
//! cv = true
//! [[params]]
//! name = "kick"
//! label = "Beat kick"
//! min = 0
//! max = 2
//! default = 1
//! [[params]]
//! name = "size"
//! label = "Size"
//! min = 1
//! max = 12
//! default = 5
//! [[params]]
//! name = "hue"
//! label = "Hue"
//! min = 0
//! max = 1
//! default = 0.6
//! cv = true
//! [[params]]
//! name = "color"
//! label = "Color"
//! min = 0
//! max = 1
//! default = 0.3
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

const TAU: f32 = 6.283185307179586;

fn hash(n: f32) -> f32 { return fract(sin(n * 12.9898) * 43758.5453); }

fn vertex(v: u32, i: u32) -> Point {
    let c = vec2f(0.5);
    let n = f32(v);
    let angle = hash(n) * TAU;
    let radius = 0.1 + 0.9 * hash(n + 17.0);
    // Each beat moves every star a step forward, eased in over a few frames.
    let beats = f32(beat_count()) - exp(-since_beat() * 8.0);
    let travel = vb_time() * p_speed(c) * 0.15 + p_kick(c) * 0.05 * beats;
    let z = fract(hash(n + 31.0) - travel);
    let p = radius * vec2f(cos(angle), sin(angle)) * 0.08 / (z + 0.04);
    let tint = 0.5 + 0.5 * cos(TAU * (p_hue(c) + vec3f(0.0, 0.33, 0.67)));
    let color = mix(vec3f(1.0), tint, p_color(c));
    let alpha = smoothstep(1.0, 0.7, z);
    return Point(p, color, alpha, mix(1.0, p_size(c), 1.0 - z));
}
