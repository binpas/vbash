// SPDX-License-Identifier: GPL-3.0-only
//! id = "gen_tunnel"
//! name = "Tunnel"
//! category = "generator"
//! description = "A checkered tunnel rushing toward you."
//! family = "gen"
//! labels = ["Twist", "Stripes", "Hue"]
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
    let r = max(length(p), 1e-3);
    let z = 0.3 / r + t;
    let u = atan2(p.y, p.x) / TAU + p_a(uv) * z * 0.2;
    let check = step(0.5, fract(u * floor(mix(2.0, 16.0, p_b(uv)))));
    let ring = step(0.5, fract(z * 2.0));
    var o: Out;
    o.out = abs(check - ring) * smoothstep(0.0, 0.25, r) * (0.5 + 0.5 * cos(TAU * (p_c(uv) + z * 0.1 + vec3f(0.0, 0.33, 0.67))));
    return o;
}
