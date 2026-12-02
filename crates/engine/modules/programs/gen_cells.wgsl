// SPDX-License-Identifier: GPL-3.0-only
//! id = "gen_cells"
//! name = "Cells"
//! category = "generator"
//! description = "Drifting cells with glowing walls."
//! family = "gen"
//! labels = ["Scale", "Edges", "Hue"]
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
//! default = 1.0
//! cv = true
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

const TAU: f32 = 6.283185307179586;
fn hash2(p: vec2f) -> vec2f {
    return fract(sin(vec2f(dot(p, vec2f(127.1, 311.7)), dot(p, vec2f(269.5, 183.3)))) * 43758.5453);
}

fn render(uv: vec2f) -> Out {
    let t = vb_time() * p_speed(uv);
    let p = uv * vec2f(vb_aspect(), 1.0) * mix(3.0, 16.0, p_a(uv));
    let cell = floor(p);
    let f = fract(p);
    var d1 = 8.0;
    var d2 = 8.0;
    var id = vec2f(0.0);
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let g = vec2f(f32(x), f32(y));
            let off = 0.5 + 0.5 * sin(t + TAU * hash2(cell + g));
            let d = length(g + off - f);
            if (d < d1) { d2 = d1; d1 = d; id = cell + g; } else if (d < d2) { d2 = d; }
        }
    }
    var o: Out;
    o.out = smoothstep(0.0, mix(0.02, 0.3, p_b(uv)), d2 - d1) * (0.5 + 0.5 * cos(TAU * (p_c(uv) + hash2(id).x * 0.5 + vec3f(0.0, 0.33, 0.67))));
    return o;
}
