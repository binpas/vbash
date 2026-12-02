// SPDX-License-Identifier: GPL-3.0-only
//! id = "efx_swirl"
//! name = "Swirl"
//! category = "processor"
//! description = "Twists the middle of the picture like a whirlpool."
//! family = "efx"
//! labels = ["Amount", "Radius", "Mix"]
//! [[inputs]]
//! name = "in"
//! kind = "rgb"
//! [[params]]
//! name = "a"
//! min = 0
//! max = 1
//! default = 0.7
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
//! default = 1.0
//! cv = true
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

const TAU: f32 = 6.283185307179586;
fn render(uv: vec2f) -> Out {
    let p = (uv - 0.5) * vec2f(vb_aspect(), 1.0);
    let k = max(0.0, 1.0 - length(p) / mix(0.1, 0.8, p_b(uv)));
    let a = (p_a(uv) - 0.5) * 12.0 * k * k * (1.0 + 0.3 * sin(vb_time() * p_speed(uv)));
    let q = vec2f(p.x * cos(a) - p.y * sin(a), p.x * sin(a) + p.y * cos(a));
    var o: Out;
    o.out = mix(in_in(uv), in_in(q / vec2f(vb_aspect(), 1.0) + 0.5), p_c(uv));
    return o;
}
