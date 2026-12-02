// SPDX-License-Identifier: GPL-3.0-only
//! id = "mixer"
//! name = "Mixer"
//! category = "processor"
//! description = "Adds three inputs with gains, then clips, folds or wraps the sum into 0 to 1."
//! [[inputs]]
//! name = "a"
//! kind = "rgb"
//! default = 0
//! [[inputs]]
//! name = "b"
//! kind = "rgb"
//! default = 0
//! [[inputs]]
//! name = "c"
//! kind = "rgb"
//! default = 0
//! [[params]]
//! name = "gain_a"
//! label = "Gain A"
//! min = -1
//! max = 2
//! default = 1
//! cv = true
//! [[params]]
//! name = "gain_b"
//! label = "Gain B"
//! min = -1
//! max = 2
//! default = 0
//! cv = true
//! [[params]]
//! name = "gain_c"
//! label = "Gain C"
//! min = -1
//! max = 2
//! default = 0
//! cv = true
//! [[params]]
//! name = "mode"
//! label = "Mode"
//! choices = ["clip", "fold", "wrap"]
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

fn render(uv: vec2f) -> Out {
    let s = p_gain_a(uv) * in_a(uv) + p_gain_b(uv) * in_b(uv) + p_gain_c(uv) * in_c(uv);
    var o: Out;
    switch (i32(p_mode(uv) + 0.5)) {
        case 0: { o.out = clamp(s, vec3f(0.0), vec3f(1.0)); }
        case 1: { o.out = abs(s - 2.0 * floor((s + 1.0) / 2.0)); }
        default: { o.out = fract(s); }
    }
    return o;
}
