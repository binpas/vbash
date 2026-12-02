// SPDX-License-Identifier: GPL-3.0-only
//! id = "colorize"
//! name = "Colorize"
//! category = "color"
//! description = "Maps a mono voltage through a cosine palette."
//! [[inputs]]
//! name = "in"
//! kind = "mono"
//! default = 0
//! [[params]]
//! name = "hue"
//! label = "Hue"
//! min = 0
//! max = 1
//! default = 0
//! cv = true
//! [[params]]
//! name = "spread"
//! label = "Spread"
//! min = 0
//! max = 2
//! default = 1
//! cv = true
//! [[params]]
//! name = "saturation"
//! label = "Saturation"
//! min = 0
//! max = 1
//! default = 1
//! cv = true
//! [[params]]
//! name = "brightness"
//! label = "Brightness"
//! min = 0
//! max = 2
//! default = 1
//! cv = true
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

const TAU: f32 = 6.283185307179586;

fn render(uv: vec2f) -> Out {
    let c = 0.5 + 0.5 * cos(TAU * (p_spread(uv) * in_in(uv) + p_hue(uv) + vec3f(0.0, 0.33, 0.67)));
    var o: Out;
    o.out = mix(vec3f(luma(c)), c, p_saturation(uv)) * p_brightness(uv);
    return o;
}
