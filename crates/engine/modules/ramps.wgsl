// SPDX-License-Identifier: GPL-3.0-only
//! id = "ramps"
//! name = "Ramps"
//! category = "generator"
//! description = "Horizontal, vertical, radial and angular ramps: the coordinate voltages of the frame. Not clamped."
//! [[params]]
//! name = "rotate"
//! label = "Rotate"
//! min = -0.5
//! max = 0.5
//! default = 0
//! cv = true
//! [[params]]
//! name = "zoom"
//! label = "Zoom"
//! min = 0.25
//! max = 4
//! default = 1
//! scale = "log"
//! cv = true
//! [[params]]
//! name = "center_x"
//! label = "Center X"
//! min = -0.5
//! max = 0.5
//! default = 0
//! cv = true
//! [[params]]
//! name = "center_y"
//! label = "Center Y"
//! min = -0.5
//! max = 0.5
//! default = 0
//! cv = true
//! [[outputs]]
//! name = "h"
//! kind = "mono"
//! [[outputs]]
//! name = "v"
//! kind = "mono"
//! [[outputs]]
//! name = "radial"
//! kind = "mono"
//! [[outputs]]
//! name = "angle"
//! kind = "mono"

const TAU: f32 = 6.283185307179586;

// The frame position, centred, in units of the frame height.
fn centered(uv: vec2f) -> vec2f {
    var p = uv - 0.5;
    p.x *= vb_aspect();
    return p;
}

fn rotate2(p: vec2f, turns: f32) -> vec2f {
    let c = cos(turns * TAU);
    let s = sin(turns * TAU);
    return vec2f(c * p.x - s * p.y, s * p.x + c * p.y);
}

fn render(uv: vec2f) -> Out {
    var p = centered(uv) - vec2f(p_center_x(uv), p_center_y(uv));
    p = rotate2(p, p_rotate(uv)) / p_zoom(uv);
    var o: Out;
    o.h = p.x / vb_aspect() + 0.5;
    o.v = p.y + 0.5;
    o.radial = 2.0 * length(p);
    o.angle = atan2(p.y, p.x) / TAU + 0.5;
    return o;
}
