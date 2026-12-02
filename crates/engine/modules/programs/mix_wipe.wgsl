// SPDX-License-Identifier: GPL-3.0-only
//! id = "mix_wipe"
//! name = "Wipe"
//! category = "key"
//! description = "A hard or soft edge wipes from A to B; Speed sweeps it by itself."
//! family = "mix"
//! labels = ["Position", "Angle", "Softness"]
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
//! default = 0.0
//! cv = true
//! [[params]]
//! name = "c"
//! min = 0
//! max = 1
//! default = 0.1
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
    let angle = p_b(uv) * TAU;
    let n = vec2f(cos(angle), sin(angle));
    let p = (uv - 0.5) * vec2f(vb_aspect(), 1.0);
    let span = 0.5 * (abs(n.x) * vb_aspect() + abs(n.y)) + 0.2;
    let pos = mix(-span, span, fract(p_a(uv) + vb_time() * p_speed(uv) * 0.1));
    let s = mix(0.001, 0.2, p_c(uv));
    var o: Out;
    o.out = mix(in_b_in(uv), in_a_in(uv), smoothstep(pos - s, pos + s, dot(p, n)));
    return o;
}
