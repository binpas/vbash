// SPDX-License-Identifier: GPL-3.0-only
//! id = "transform"
//! name = "Transform"
//! category = "processor"
//! description = "Zooms, rotates and moves the input, with mirror and kaleidoscope folds."
//! [[inputs]]
//! name = "in"
//! kind = "rgb"
//! default = 0
//! [[params]]
//! name = "zoom"
//! label = "Zoom"
//! min = 0.25
//! max = 4
//! default = 1
//! scale = "log"
//! cv = true
//! [[params]]
//! name = "rotate"
//! label = "Rotate"
//! min = -0.5
//! max = 0.5
//! default = 0
//! cv = true
//! [[params]]
//! name = "x"
//! label = "X"
//! min = -0.5
//! max = 0.5
//! default = 0
//! cv = true
//! [[params]]
//! name = "y"
//! label = "Y"
//! min = -0.5
//! max = 0.5
//! default = 0
//! cv = true
//! [[params]]
//! name = "mirror"
//! label = "Mirror"
//! choices = ["off", "horizontal", "vertical", "quad", "kaleido"]
//! [[params]]
//! name = "segments"
//! label = "Segments"
//! min = 2
//! max = 16
//! default = 6
//! integer = true
//! [[params]]
//! name = "edge"
//! label = "Edge"
//! choices = ["clamp", "repeat", "mirror"]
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

fn wrap(a: f32, period: f32) -> f32 { return a - period * floor(a / period); }

fn render(uv: vec2f) -> Out {
    var p = rotate2(centered(uv) - vec2f(p_x(uv), p_y(uv)), -p_rotate(uv)) / p_zoom(uv);
    switch (i32(p_mirror(uv) + 0.5)) {
        case 1: { p.x = abs(p.x); }
        case 2: { p.y = abs(p.y); }
        case 3: { p = abs(p); }
        case 4: {
            let seg = TAU / p_segments(uv);
            var a = wrap(atan2(p.y, p.x), seg);
            a = min(a, seg - a);
            p = length(p) * vec2f(cos(a), sin(a));
        }
        default: {}
    }
    var q = vec2f(p.x / vb_aspect() + 0.5, p.y + 0.5);
    switch (i32(p_edge(uv) + 0.5)) {
        case 0: { q = clamp(q, vec2f(0.0), vec2f(1.0)); }
        case 1: { q = fract(q); }
        default: { q = 1.0 - abs(fract(q * 0.5) * 2.0 - 1.0); }
    }
    var o: Out;
    o.out = in_in(q);
    return o;
}
