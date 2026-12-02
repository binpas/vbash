// SPDX-License-Identifier: GPL-3.0-only
//! id = "gen_blobs"
//! name = "Metaballs"
//! category = "generator"
//! description = "Glowing blobs that merge as they pass."
//! family = "gen"
//! labels = ["Balls", "Size", "Hue"]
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
    let n = i32(mix(2.0, 12.0, p_a(uv)) + 0.5);
    let s = mix(0.04, 0.2, p_b(uv));
    var f = 0.0;
    for (var k = 0; k < n; k++) {
        let fk = f32(k);
        let c = vec2f(0.4 * vb_aspect() * sin(t * (0.3 + 0.07 * fk) + fk * 2.3), 0.35 * cos(t * (0.4 + 0.05 * fk) + fk * 1.1));
        f += s * s / max(dot(p - c, p - c), 1e-4);
    }
    var o: Out;
    o.out = (0.5 + 0.5 * cos(TAU * (p_c(uv) + f * 0.1 + vec3f(0.0, 0.33, 0.67)))) * max(smoothstep(0.9, 1.1, f), clamp(f * 0.2, 0.0, 0.4));
    return o;
}
