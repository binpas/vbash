// SPDX-License-Identifier: GPL-3.0-only
//! id = "efx_edges"
//! name = "Edges"
//! category = "processor"
//! description = "Only the outlines, glowing in shifting color."
//! family = "efx"
//! labels = ["Strength", "Threshold", "Hue"]
//! [[inputs]]
//! name = "in"
//! kind = "rgb"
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
//! default = 0.2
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
//! default = 0.5
//! cv = true
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

const TAU: f32 = 6.283185307179586;
fn lum(uv: vec2f, x: f32, y: f32) -> f32 { return luma(in_in(uv + vec2f(x, y) / vb_resolution())); }

fn render(uv: vec2f) -> Out {
    let gx = lum(uv, 1.0, -1.0) + 2.0 * lum(uv, 1.0, 0.0) + lum(uv, 1.0, 1.0) - lum(uv, -1.0, -1.0) - 2.0 * lum(uv, -1.0, 0.0) - lum(uv, -1.0, 1.0);
    let gy = lum(uv, -1.0, 1.0) + 2.0 * lum(uv, 0.0, 1.0) + lum(uv, 1.0, 1.0) - lum(uv, -1.0, -1.0) - 2.0 * lum(uv, 0.0, -1.0) - lum(uv, 1.0, -1.0);
    let g = length(vec2f(gx, gy)) * mix(1.0, 8.0, p_a(uv));
    var o: Out;
    o.out = smoothstep(p_b(uv), p_b(uv) + 0.1, g) * (0.5 + 0.5 * cos(TAU * (p_c(uv) + vb_time() * p_speed(uv) * 0.05 + uv.y * 0.3 + vec3f(0.0, 0.33, 0.67))));
    return o;
}
