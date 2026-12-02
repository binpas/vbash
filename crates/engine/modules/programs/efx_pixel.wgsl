// SPDX-License-Identifier: GPL-3.0-only
//! id = "efx_pixel"
//! name = "Pixelate"
//! category = "processor"
//! description = "Big pixels, square or round, with gaps between them."
//! family = "efx"
//! labels = ["Size", "Round", "Gap"]
//! [[inputs]]
//! name = "in"
//! kind = "rgb"
//! [[params]]
//! name = "a"
//! min = 0
//! max = 1
//! default = 0.75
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
    let cells = mix(160.0, 8.0, p_a(uv)) * (1.0 + 0.2 * sin(vb_time() * p_speed(uv)));
    let grid = vec2f(cells * vb_aspect(), cells);
    let f = fract(uv * grid) - 0.5;
    let d = mix(max(abs(f.x), abs(f.y)), length(f), p_b(uv));
    let size = 0.5 - p_c(uv) * 0.45;
    var o: Out;
    o.out = in_in((floor(uv * grid) + 0.5) / grid) * (1.0 - smoothstep(size - 0.05, size, d));
    return o;
}
