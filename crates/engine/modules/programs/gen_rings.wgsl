// SPDX-License-Identifier: GPL-3.0-only
//! id = "gen_rings"
//! name = "Rings"
//! category = "generator"
//! description = "Concentric rings that wobble and flow outward."
//! family = "gen"
//! labels = ["Count", "Wobble", "Hue"]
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
    let p = (uv - 0.5) * vec2f(vb_aspect(), 1.0);
    let a = atan2(p.y, p.x);
    let r = length(p) * (1.0 + p_b(uv) * 0.3 * sin(a * 5.0 + t * 2.0));
    let v = 0.5 + 0.5 * sin(r * mix(4.0, 40.0, p_a(uv)) * TAU * 0.5 - t * 4.0);
    var o: Out;
    o.out = smoothstep(0.3, 0.7, v) * (0.5 + 0.5 * cos(TAU * (p_c(uv) + r * 0.5 + vec3f(0.0, 0.33, 0.67))));
    return o;
}
