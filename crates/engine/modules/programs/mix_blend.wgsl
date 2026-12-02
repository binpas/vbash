// SPDX-License-Identifier: GPL-3.0-only
//! id = "mix_blend"
//! name = "Blend Modes"
//! category = "key"
//! description = "Sweeps through multiply, screen, overlay, add and lighten."
//! family = "mix"
//! labels = ["Mode", "Amount", "Gain"]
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
//! default = 0.0
//! cv = true
//! [[params]]
//! name = "b"
//! min = 0
//! max = 1
//! default = 1.0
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
fn blend(a: vec3f, b: vec3f, k: i32) -> vec3f {
    switch (k) {
        case 0: { return a * b; }
        case 1: { return 1.0 - (1.0 - a) * (1.0 - b); }
        case 2: { return select(1.0 - 2.0 * (1.0 - a) * (1.0 - b), 2.0 * a * b, a < vec3f(0.5)); }
        case 3: { return a + b; }
        default: { return max(a, b); }
    }
}

fn render(uv: vec2f) -> Out {
    let a = in_a_in(uv);
    let b = in_b_in(uv);
    let m = fract(p_a(uv) + vb_time() * p_speed(uv) * 0.05) * 4.0;
    let k = i32(floor(m));
    let mixed = mix(blend(a, b, k), blend(a, b, min(k + 1, 4)), fract(m));
    var o: Out;
    o.out = mix(a, mixed, p_b(uv)) * mix(0.5, 1.5, p_c(uv));
    return o;
}
