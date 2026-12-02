// SPDX-License-Identifier: GPL-3.0-only
//! id = "gen_waves"
//! name = "Interference"
//! category = "generator"
//! description = "Ripples from moving sources crossing each other."
//! family = "gen"
//! labels = ["Sources", "Frequency", "Palette"]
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
    let n = i32(mix(2.0, 6.0, p_a(uv)) + 0.5);
    var v = 0.0;
    for (var k = 0; k < n; k++) {
        let fk = f32(k);
        let c = 0.35 * vec2f(cos(t * 0.3 + fk * 2.1), sin(t * 0.37 + fk * 1.7));
        v += sin(length(p - c) * mix(10.0, 80.0, p_b(uv)) - t * 3.0);
    }
    var o: Out;
    o.out = 0.5 + 0.5 * cos(TAU * (p_c(uv) + v / f32(n) * 0.5 + vec3f(0.0, 0.1, 0.2)));
    return o;
}
