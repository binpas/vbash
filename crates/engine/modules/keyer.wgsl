// SPDX-License-Identifier: GPL-3.0-only
//! id = "keyer"
//! name = "Keyer"
//! category = "key"
//! description = "Switches between a foreground and a background where the key crosses the threshold."
//! [[inputs]]
//! name = "key"
//! kind = "mono"
//! default = 0
//! [[inputs]]
//! name = "fg"
//! kind = "rgb"
//! default = 1
//! [[inputs]]
//! name = "bg"
//! kind = "rgb"
//! default = 0
//! [[params]]
//! name = "threshold"
//! label = "Threshold"
//! min = 0
//! max = 1
//! default = 0.5
//! cv = true
//! [[params]]
//! name = "softness"
//! label = "Softness"
//! min = 0
//! max = 1
//! default = 0.05
//! cv = true
//! [[params]]
//! name = "invert"
//! label = "Invert"
//! choices = ["off", "on"]
//! [[outputs]]
//! name = "out"
//! kind = "rgb"
//! [[outputs]]
//! name = "matte"
//! kind = "mono"

fn render(uv: vec2f) -> Out {
    let thr = p_threshold(uv);
    let soft = p_softness(uv);
    var m = smoothstep(thr - soft / 2.0, thr + soft / 2.0 + 1e-5, in_key(uv));
    if (p_invert(uv) > 0.5) { m = 1.0 - m; }
    var o: Out;
    o.out = mix(in_bg(uv), in_fg(uv), m);
    o.matte = m;
    return o;
}
