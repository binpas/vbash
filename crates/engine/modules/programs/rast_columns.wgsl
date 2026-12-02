// SPDX-License-Identifier: GPL-3.0-only
//! id = "rast_columns"
//! name = "Columns"
//! category = "processor"
//! description = "The picture as vertical lines pushed sideways by brightness."
//! family = "rast"
//! labels = ["Push", "Width", "Color"]
//! type = "geometry"
//! geometry = { primitive = "line_strip", vertices = 256, instances = 128 }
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
//! default = 0.2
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
//! default = 0.0
//! cv = true
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

const TAU: f32 = 6.283185307179586;
fn vertex(v: u32, i: u32) -> Point {
    let c = vec2f(0.5);
    let uv = vec2f((f32(i) + 0.5) / 128.0, f32(v) / 255.0);
    let src = in_in(uv);
    let sway = sin(uv.y * 9.0 + vb_time() * p_speed(c) * 2.0 + f32(i) * 0.2) * 0.01 * p_speed(c);
    let x = (uv.x - 0.5) * vb_aspect() + (luma(src) - 0.5) * p_a(c) * 0.2 + sway;
    return Point(vec2f(x, uv.y - 0.5), mix(vec3f(1.0), src, p_c(c)), 1.0, mix(0.5, 6.0, p_b(c)));
}
