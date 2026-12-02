// SPDX-License-Identifier: GPL-3.0-only
//! id = "efx_mirror"
//! name = "Mirror"
//! category = "processor"
//! description = "Folds the picture over a turning line."
//! family = "efx"
//! labels = ["Angle", "Offset", "Mix"]
//! [[inputs]]
//! name = "in"
//! kind = "rgb"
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
//! default = 1.0
//! cv = true
//! [[params]]
//! name = "speed"
//! label = "Speed"
//! min = 0
//! max = 4
//! default = 0.0
//! cv = true
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

const TAU: f32 = 6.283185307179586;
fn render(uv: vec2f) -> Out {
    let a = p_a(uv) * 3.14159265 + vb_time() * p_speed(uv) * 0.2;
    let n = vec2f(cos(a), sin(a));
    let p = (uv - 0.5) * vec2f(vb_aspect(), 1.0);
    let d = dot(p, n) - (p_b(uv) - 0.5) * 0.5;
    let q = select(p, p - 2.0 * d * n, d < 0.0);
    var o: Out;
    o.out = mix(in_in(uv), in_in(q / vec2f(vb_aspect(), 1.0) + 0.5), p_c(uv));
    return o;
}
