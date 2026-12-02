// SPDX-License-Identifier: GPL-3.0-only
//! id = "efx_posterize"
//! name = "Posterize"
//! category = "processor"
//! description = "Flat bands of color with dark outlines."
//! family = "efx"
//! labels = ["Levels", "Hue", "Edges"]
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
fn hue_turn(c: vec3f, turn: f32) -> vec3f {
    let y = dot(c, vec3f(0.299, 0.587, 0.114));
    let iq = vec2f(dot(c, vec3f(0.596, -0.274, -0.322)), dot(c, vec3f(0.211, -0.523, 0.312)));
    let a = turn * TAU;
    let t = vec2f(iq.x * cos(a) - iq.y * sin(a), iq.x * sin(a) + iq.y * cos(a));
    return max(vec3f(y + 0.956 * t.x + 0.621 * t.y, y - 0.272 * t.x - 0.647 * t.y, y - 1.106 * t.x + 1.703 * t.y), vec3f(0.0));
}

fn edge(uv: vec2f) -> f32 {
    let px = 1.0 / vb_resolution();
    return abs(luma(in_in(uv + vec2f(px.x, 0.0))) - luma(in_in(uv - vec2f(px.x, 0.0))))
        + abs(luma(in_in(uv + vec2f(0.0, px.y))) - luma(in_in(uv - vec2f(0.0, px.y))));
}

fn render(uv: vec2f) -> Out {
    let n = floor(mix(2.0, 12.0, p_a(uv)));
    let q = floor(in_in(uv) * n + 0.5) / n;
    var o: Out;
    o.out = hue_turn(q, p_b(uv) + vb_time() * p_speed(uv) * 0.05) * (1.0 - smoothstep(0.05, 0.2, edge(uv) * p_c(uv) * 4.0));
    return o;
}
