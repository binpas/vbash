// SPDX-License-Identifier: GPL-3.0-only
//! id = "gen_julia"
//! name = "Julia"
//! category = "generator"
//! description = "A morphing Julia fractal."
//! family = "gen"
//! labels = ["Zoom", "Morph", "Hue"]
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
    var z = (uv - 0.5) * vec2f(vb_aspect(), 1.0) * 3.0 / mix(0.6, 3.0, p_a(uv));
    let angle = t * 0.2 + p_b(uv) * TAU;
    let c = 0.7885 * vec2f(cos(angle), sin(angle));
    var i = 0;
    for (; i < 64; i++) {
        z = vec2f(z.x * z.x - z.y * z.y, 2.0 * z.x * z.y) + c;
        if (dot(z, z) > 16.0) { break; }
    }
    let v = (f32(i) - log2(log2(max(dot(z, z), 1.0001))) + 4.0) / 64.0;
    var o: Out;
    let color = 0.5 + 0.5 * cos(TAU * (p_c(uv) + v * 3.0 + vec3f(0.0, 0.33, 0.67)));
    o.out = select(color * smoothstep(0.0, 0.4, v), vec3f(0.0), i >= 64);
    return o;
}
