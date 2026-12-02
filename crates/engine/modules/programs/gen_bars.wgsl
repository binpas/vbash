// SPDX-License-Identifier: GPL-3.0-only
//! id = "gen_bars"
//! name = "Color Bars"
//! category = "generator"
//! description = "Scrolling bands of color at any angle."
//! family = "gen"
//! labels = ["Count", "Angle", "Saturation"]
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
fn render(uv: vec2f) -> Out {
    let t = vb_time() * p_speed(uv);
    let a = (p_b(uv) - 0.5) * 3.14159265;
    let p = (uv - 0.5) * vec2f(vb_aspect(), 1.0);
    let k = floor((p.x * cos(a) + p.y * sin(a)) * mix(2.0, 24.0, p_a(uv)) + t);
    let color = 0.5 + 0.5 * cos(TAU * (fract(k / 7.0 + 0.1) + vec3f(0.0, 0.33, 0.67)));
    var o: Out;
    o.out = clamp(mix(vec3f(luma(color)), color, p_c(uv) * 2.0), vec3f(0.0), vec3f(1.0));
    return o;
}
