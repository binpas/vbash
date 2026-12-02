// SPDX-License-Identifier: GPL-3.0-only
//! id = "mix_displace"
//! name = "Displace"
//! category = "key"
//! description = "Pushes A around by the brightness of B."
//! family = "mix"
//! labels = ["Amount", "Angle", "Mix"]
//! [[inputs]]
//! name = "a_in"
//! kind = "rgb"
//! [[inputs]]
//! name = "b_in"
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
//! default = 0.25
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
//! default = 0.0
//! cv = true
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

const TAU: f32 = 6.283185307179586;
fn render(uv: vec2f) -> Out {
    let angle = p_b(uv) * TAU + vb_time() * p_speed(uv) * 0.3;
    let d = vec2f(cos(angle), sin(angle)) * (luma(in_b_in(uv)) - 0.5) * p_a(uv) * 0.2;
    var o: Out;
    o.out = mix(in_a_in(uv + d), in_b_in(uv), p_c(uv));
    return o;
}
