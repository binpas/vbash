// SPDX-License-Identifier: GPL-3.0-only
//! id = "gen_plasma"
//! name = "Plasma"
//! category = "generator"
//! description = "Layers of sine waves melting into each other."
//! family = "gen"
//! labels = ["Scale", "Warp", "Color"]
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
    let p = (uv - 0.5) * vec2f(vb_aspect(), 1.0) * mix(2.0, 14.0, p_a(uv));
    var v = sin(p.x + t) + sin(p.y * 1.3 - t * 0.7) + sin((p.x + p.y) * 0.7 + t * 1.1);
    v += sin(length(p + vec2f(sin(t * 0.3), cos(t * 0.4)) * 3.0) * (1.0 + p_b(uv) * 3.0) - t);
    var o: Out;
    o.out = 0.5 + 0.5 * cos(TAU * (v * 0.25 + p_c(uv) + vec3f(0.0, 0.33, 0.67)));
    return o;
}
