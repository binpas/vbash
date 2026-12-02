// SPDX-License-Identifier: GPL-3.0-only
//! id = "mix_lumakey"
//! name = "Luma Key"
//! category = "key"
//! description = "Shows B where it is bright, A elsewhere."
//! family = "mix"
//! labels = ["Threshold", "Softness", "Invert"]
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
//! default = 0.2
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
    let soft = mix(0.001, 0.3, p_b(uv));
    let threshold = p_a(uv) + 0.1 * sin(vb_time() * p_speed(uv));
    var k = smoothstep(threshold - soft, threshold + soft, luma(in_b_in(uv)));
    k = mix(k, 1.0 - k, step(0.5, p_c(uv)));
    var o: Out;
    o.out = mix(in_a_in(uv), in_b_in(uv), k);
    return o;
}
