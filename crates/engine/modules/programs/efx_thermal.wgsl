// SPDX-License-Identifier: GPL-3.0-only
//! id = "efx_thermal"
//! name = "Thermal"
//! category = "processor"
//! description = "False color like a heat camera."
//! family = "efx"
//! labels = ["Offset", "Contrast", "Palette"]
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
    let l = luma(in_in(uv));
    let v = clamp((l - 0.5) * mix(0.5, 3.0, p_b(uv)) + 0.5 + p_a(uv) - 0.5, 0.0, 1.0);
    var o: Out;
    o.out = (0.5 + 0.5 * cos(TAU * (v * 0.8 + vec3f(0.0, 0.1, 0.2) + p_c(uv) + vb_time() * p_speed(uv) * 0.1)))
        * smoothstep(0.0, 0.15, v);
    return o;
}
