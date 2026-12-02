// SPDX-License-Identifier: GPL-3.0-only
//! id = "gen_kaleido"
//! name = "Kaleido"
//! category = "generator"
//! description = "A turning kaleidoscope of folded waves."
//! family = "gen"
//! labels = ["Segments", "Zoom", "Hue"]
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
    let seg = TAU / floor(mix(3.0, 12.0, p_a(uv)));
    let a = abs(fract((atan2(p.y, p.x) + t * 0.2) / seg + 0.5) - 0.5) * seg;
    let r = length(p) * mix(1.0, 6.0, p_b(uv));
    let q = vec2f(cos(a), sin(a)) * r;
    let v = sin(q.x * 6.0 + t) * cos(q.y * 7.0 - t * 1.3) + sin(r * 4.0 - t * 2.0);
    var o: Out;
    o.out = 0.5 + 0.5 * cos(TAU * (p_c(uv) + v * 0.3 + vec3f(0.0, 0.33, 0.67)));
    return o;
}
