// SPDX-License-Identifier: GPL-3.0-only
//! id = "efx_ripple"
//! name = "Ripple"
//! category = "processor"
//! description = "Rings of ripples spreading from the middle, lit like water."
//! family = "efx"
//! labels = ["Amount", "Frequency", "Shade"]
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
//! default = 0.4
//! cv = true
//! [[params]]
//! name = "c"
//! min = 0
//! max = 1
//! default = 0.3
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
    let r = length(p);
    let w = sin(r * mix(10.0, 80.0, p_b(uv)) - t * 4.0) * p_a(uv) * 0.03;
    let dir = select(vec2f(0.0), p / max(r, 1e-4), r > 1e-4);
    var o: Out;
    o.out = in_in(uv + dir * w / vec2f(vb_aspect(), 1.0)) * (1.0 + w * p_c(uv) * 20.0);
    return o;
}
