// SPDX-License-Identifier: GPL-3.0-only
//! id = "rutt_etra"
//! name = "Rutt-Etra"
//! category = "processor"
//! description = "The 1970s scan processor: the picture becomes horizontal lines lifted by its brightness, with a 3D tilt. Patch z to lift by another signal."
//! type = "geometry"
//! geometry = { primitive = "line_strip", vertices = "points", instances = "lines" }
//! [[inputs]]
//! name = "in"
//! kind = "rgb"
//! default = 0
//! [[inputs]]
//! name = "z"
//! kind = "mono"
//! default = 0
//! [[params]]
//! name = "lines"
//! label = "Lines"
//! min = 16
//! max = 360
//! default = 120
//! integer = true
//! [[params]]
//! name = "points"
//! label = "Points"
//! min = 32
//! max = 1024
//! default = 320
//! integer = true
//! [[params]]
//! name = "displace"
//! label = "Displace"
//! min = -0.5
//! max = 0.5
//! default = 0.15
//! cv = true
//! [[params]]
//! name = "tilt_x"
//! label = "Tilt X"
//! min = -0.5
//! max = 0.5
//! default = 0
//! cv = true
//! [[params]]
//! name = "tilt_y"
//! label = "Tilt Y"
//! min = -0.5
//! max = 0.5
//! default = 0
//! cv = true
//! [[params]]
//! name = "zoom"
//! label = "Zoom"
//! min = 0.25
//! max = 4
//! default = 1
//! scale = "log"
//! [[params]]
//! name = "width"
//! label = "Width"
//! min = 0.5
//! max = 8
//! default = 1.5
//! [[params]]
//! name = "color"
//! label = "Color"
//! choices = ["source", "mono", "height"]
//! [[params]]
//! name = "brightness"
//! label = "Brightness"
//! min = 0
//! max = 2
//! default = 1
//! cv = true
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

const TAU: f32 = 6.283185307179586;

fn render_point(uv: vec2f) -> vec3f {
    var z = in_z(uv);
    if (!patched_z()) { z = luma(in_in(uv)); }
    return vec3f(z, z * p_displace(uv), 0.0);
}

fn vertex(v: u32, i: u32) -> Point {
    let points = max(p_points(vec2f(0.5)), 2.0);
    let lines = max(p_lines(vec2f(0.5)), 1.0);
    let uv = vec2f(f32(v) / (points - 1.0), (f32(i) + 0.5) / lines);
    let zh = render_point(uv);
    // Lift the line up the screen, then tilt the whole plane in 3D and look at it in perspective.
    var p = vec3f((uv.x - 0.5) * vb_aspect(), uv.y - 0.5 - zh.y, 0.0);
    let a = p_tilt_y(uv) * TAU * 0.25;
    p = vec3f(p.x, p.y * cos(a) - p.z * sin(a), p.y * sin(a) + p.z * cos(a));
    let b = p_tilt_x(uv) * TAU * 0.25;
    p = vec3f(p.x * cos(b) + p.z * sin(b), p.y, -p.x * sin(b) + p.z * cos(b));
    let s = 1.5 / max(1.5 + p.z, 0.1) * p_zoom(uv);
    var color = in_in(uv);
    switch (i32(p_color(uv) + 0.5)) {
        case 1: { color = vec3f(1.0); }
        case 2: { color = 0.5 + 0.5 * cos(TAU * (zh.x + vec3f(0.0, 0.33, 0.67))); }
        default: {}
    }
    return Point(p.xy * s, color * p_brightness(uv), 1.0, p_width(uv));
}
