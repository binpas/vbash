// SPDX-License-Identifier: GPL-3.0-only
//! id = "efx_rgbsplit"
//! name = "RGB Split"
//! category = "processor"
//! description = "Pulls red and blue apart, with a nervous jitter."
//! family = "efx"
//! labels = ["Amount", "Angle", "Jitter"]
//! [[inputs]]
//! name = "in"
//! kind = "rgb"
//! [[params]]
//! name = "a"
//! min = 0
//! max = 1
//! default = 0.3
//! cv = true
//! [[params]]
//! name = "b"
//! min = 0
//! max = 1
//! default = 0.0
//! cv = true
//! [[params]]
//! name = "c"
//! min = 0
//! max = 1
//! default = 0.0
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
    let a = p_b(uv) * TAU;
    let jitter = (fract(sin(floor(t * 12.0) * 91.3) * 437.5) - 0.5) * p_c(uv);
    let d = vec2f(cos(a), sin(a)) * (p_a(uv) + jitter) * 0.03;
    var o: Out;
    o.out = vec3f(in_in(uv + d).r, in_in(uv).g, in_in(uv - d).b);
    return o;
}
