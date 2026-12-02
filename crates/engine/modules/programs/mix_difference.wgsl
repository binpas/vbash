// SPDX-License-Identifier: GPL-3.0-only
//! id = "mix_difference"
//! name = "Difference"
//! category = "key"
//! description = "Where A and B differ lights up."
//! family = "mix"
//! labels = ["Amount", "Invert", "Gain"]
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
//! default = 1.0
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
//! default = 0.33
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
    let a = in_a_in(uv);
    let b = in_b_in(uv);
    var v = mix(a, abs(a - b), p_a(uv));
    v = mix(v, 1.0 - v, p_b(uv) * (0.5 + 0.5 * cos(vb_time() * p_speed(uv))));
    var o: Out;
    o.out = v * mix(0.5, 2.0, p_c(uv));
    return o;
}
