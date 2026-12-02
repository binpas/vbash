// SPDX-License-Identifier: GPL-3.0-only
//! id = "rast_dots"
//! name = "Halftone"
//! category = "processor"
//! description = "The picture as a grid of dots sized by brightness."
//! family = "rast"
//! labels = ["Size", "Jitter", "Color"]
//! type = "geometry"
//! geometry = { primitive = "points", vertices = 5184 }
//! [[inputs]]
//! name = "in"
//! kind = "rgb"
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
//! default = 0.0
//! cv = true
//! [[params]]
//! name = "c"
//! min = 0
//! max = 1
//! default = 1.0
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
fn vertex(v: u32, i: u32) -> Point {
    let c = vec2f(0.5);
    let cell = vec2f(f32(v % 96u), f32(v / 96u));
    let uv = (cell + 0.5) / vec2f(96.0, 54.0);
    let src = in_in(uv);
    let t = vb_time() * p_speed(c);
    let jitter = vec2f(sin(t + cell.y * 1.7 + cell.x * 0.3), cos(t * 1.3 + cell.x * 1.1)) * p_b(c) * 0.01;
    let p = vec2f((uv.x - 0.5) * vb_aspect(), uv.y - 0.5) + jitter;
    return Point(p, mix(vec3f(1.0), src, p_c(c)), 1.0, luma(src) * mix(4.0, 40.0, p_a(c)));
}
