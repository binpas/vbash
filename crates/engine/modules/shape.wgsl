// SPDX-License-Identifier: GPL-3.0-only
//! id = "shape"
//! name = "Shape"
//! category = "generator"
//! description = "A soft-edged shape: circle, square, diamond, polygon, star or ring, with its distance field."
//! [[params]]
//! name = "shape"
//! label = "Shape"
//! choices = ["circle", "square", "diamond", "polygon", "star", "ring"]
//! [[params]]
//! name = "size"
//! label = "Size"
//! min = 0
//! max = 1
//! default = 0.3
//! cv = true
//! [[params]]
//! name = "softness"
//! label = "Softness"
//! min = 0
//! max = 0.5
//! default = 0.01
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
//! name = "rotate"
//! label = "Rotate"
//! min = -0.5
//! max = 0.5
//! default = 0
//! cv = true
//! [[params]]
//! name = "sides"
//! label = "Sides"
//! min = 3
//! max = 12
//! default = 5
//! integer = true
//! [[outputs]]
//! name = "out"
//! kind = "mono"
//! [[outputs]]
//! name = "distance"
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

fn wrap(a: f32, period: f32) -> f32 { return a - period * floor(a / period); }

fn sd_box(p: vec2f, b: vec2f) -> f32 {
    let q = abs(p) - b;
    return length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0);
}

// A regular polygon with its corners at radius r.
fn sd_polygon(p0: vec2f, r: f32, n: f32) -> f32 {
    let an = 3.14159265 / n;
    let bn = wrap(atan2(p0.x, p0.y), 2.0 * an) - an;
    var p = length(p0) * vec2f(cos(bn), abs(sin(bn)));
    p -= r * vec2f(cos(an), sin(an));
    p.y += clamp(-p.y, 0.0, r * sin(an));
    return length(p) * sign(p.x);
}

fn sd_star(p0: vec2f, r: f32, n: f32, m: f32) -> f32 {
    let an = 3.14159265 / n;
    let en = 3.14159265 / m;
    let acs = vec2f(cos(an), sin(an));
    let ecs = vec2f(cos(en), sin(en));
    let bn = wrap(atan2(p0.x, p0.y), 2.0 * an) - an;
    var p = length(p0) * vec2f(cos(bn), abs(sin(bn)));
    p -= r * acs;
    p += ecs * clamp(-dot(p, ecs), 0.0, r * acs.y / ecs.y);
    return length(p) * sign(p.x);
}

fn render(uv: vec2f) -> Out {
    let p = rotate2(centered(uv) - vec2f(p_x(uv), p_y(uv)), -p_rotate(uv));
    let r = p_size(uv);
    let n = p_sides(uv);
    var d: f32;
    switch (i32(p_shape(uv) + 0.5)) {
        case 0: { d = length(p) - r; }
        case 1: { d = sd_box(p, vec2f(r)); }
        case 2: { d = (abs(p.x) + abs(p.y) - r) * 0.70710678; }
        case 3: { d = sd_polygon(p, r, n); }
        case 4: { d = sd_star(p, r, n, max(2.0, 2.0 + 0.25 * (n - 2.0))); }
        default: { d = abs(length(p) - r) - 0.02; }
    }
    let soft = max(p_softness(uv), 1e-4);
    var o: Out;
    o.out = 1.0 - smoothstep(-soft, soft, d);
    o.distance = 0.5 + d;
    return o;
}
