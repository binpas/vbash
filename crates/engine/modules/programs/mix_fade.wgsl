// SPDX-License-Identifier: GPL-3.0-only
//! id = "mix_fade"
//! name = "Crossfade"
//! category = "key"
//! description = "Fades from A to B; Speed above 0 fades back and forth by itself."
//! family = "mix"
//! labels = ["Fade", "Additive", "Gain"]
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
//! default = 0.0
//! cv = true
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

const TAU: f32 = 6.283185307179586;
fn render(uv: vec2f) -> Out {
    let a = in_a_in(uv);
    let b = in_b_in(uv);
    let f = select(p_a(uv), 0.5 + 0.5 * sin(vb_time() * p_speed(uv)), p_speed(uv) > 0.001);
    let additive = a * min(1.0, 2.0 * (1.0 - f)) + b * min(1.0, 2.0 * f);
    var o: Out;
    o.out = mix(mix(a, b, f), additive, p_b(uv)) * mix(0.5, 1.5, p_c(uv));
    return o;
}
