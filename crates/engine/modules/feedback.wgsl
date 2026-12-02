// SPDX-License-Identifier: GPL-3.0-only
//! id = "feedback"
//! name = "Feedback"
//! category = "feedback"
//! description = "Mixes the input with its own last frame, zoomed, rotated, shifted and hue-turned."
//! history = { output = "out", frames = 1 }
//! [[inputs]]
//! name = "in"
//! kind = "rgb"
//! default = 0
//! [[params]]
//! name = "amount"
//! label = "Amount"
//! min = 0
//! max = 1
//! default = 0.9
//! cv = true
//! [[params]]
//! name = "zoom"
//! label = "Zoom"
//! min = 0.9
//! max = 1.1
//! default = 1.01
//! cv = true
//! [[params]]
//! name = "rotate"
//! label = "Rotate"
//! min = -0.05
//! max = 0.05
//! default = 0
//! cv = true
//! [[params]]
//! name = "shift_x"
//! label = "Shift X"
//! min = -0.05
//! max = 0.05
//! default = 0
//! cv = true
//! [[params]]
//! name = "shift_y"
//! label = "Shift Y"
//! min = -0.05
//! max = 0.05
//! default = 0
//! cv = true
//! [[params]]
//! name = "hue"
//! label = "Hue"
//! min = -0.1
//! max = 0.1
//! default = 0
//! cv = true
//! [[params]]
//! name = "mode"
//! label = "Mode"
//! choices = ["add", "max", "key"]
//! [[params]]
//! name = "threshold"
//! label = "Threshold"
//! min = 0
//! max = 1
//! default = 0.1
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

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

// Turns the hue by rotating the chroma plane of YIQ.
fn hue_turn(c: vec3f, turns: f32) -> vec3f {
    let y = dot(c, vec3f(0.299, 0.587, 0.114));
    let i = dot(c, vec3f(0.596, -0.274, -0.322));
    let q = dot(c, vec3f(0.211, -0.523, 0.312));
    let r = rotate2(vec2f(i, q), turns);
    return vec3f(y + 0.956 * r.x + 0.621 * r.y, y - 0.272 * r.x - 0.647 * r.y, y - 1.106 * r.x + 1.703 * r.y);
}

fn render(uv: vec2f) -> Out {
    var p = rotate2(centered(uv) / p_zoom(uv), -p_rotate(uv)) - vec2f(p_shift_x(uv), p_shift_y(uv));
    let q = vec2f(p.x / vb_aspect() + 0.5, p.y + 0.5);
    var prev = vec3f(0.0);
    if (all(q >= vec2f(0.0)) && all(q <= vec2f(1.0))) { prev = history(0, q); }
    prev = hue_turn(prev, p_hue(uv)) * p_amount(uv);
    let x = in_in(uv);
    var o: Out;
    switch (i32(p_mode(uv) + 0.5)) {
        case 0: { o.out = clamp(x + prev, vec3f(0.0), vec3f(1.0)); }
        case 1: { o.out = max(x, prev); }
        default: { o.out = select(prev, x, luma(x) > p_threshold(uv)); }
    }
    return o;
}
