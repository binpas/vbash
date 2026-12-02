// SPDX-License-Identifier: GPL-3.0-only
//! id = "noise"
//! name = "Noise"
//! category = "generator"
//! description = "Moving 3D value noise with octaves of finer detail, 0 to 1."
//! [[params]]
//! name = "scale"
//! label = "Scale"
//! min = 1
//! max = 64
//! default = 8
//! scale = "log"
//! cv = true
//! [[params]]
//! name = "speed"
//! label = "Speed"
//! min = 0
//! max = 4
//! default = 0.5
//! cv = true
//! [[params]]
//! name = "octaves"
//! label = "Octaves"
//! min = 1
//! max = 6
//! default = 3
//! integer = true
//! [[outputs]]
//! name = "out"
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

fn hash3(p: vec3f) -> f32 {
    var q = fract(p * 0.1031);
    q += dot(q, q.zyx + 31.32);
    return fract((q.x + q.y) * q.z);
}

fn value_noise(p: vec3f) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = mix(mix(hash3(i), hash3(i + vec3f(1.0, 0.0, 0.0)), u.x),
                mix(hash3(i + vec3f(0.0, 1.0, 0.0)), hash3(i + vec3f(1.0, 1.0, 0.0)), u.x), u.y);
    let b = mix(mix(hash3(i + vec3f(0.0, 0.0, 1.0)), hash3(i + vec3f(1.0, 0.0, 1.0)), u.x),
                mix(hash3(i + vec3f(0.0, 1.0, 1.0)), hash3(i + vec3f(1.0, 1.0, 1.0)), u.x), u.y);
    return mix(a, b, u.z);
}

fn render(uv: vec2f) -> Out {
    var x = vec3f(centered(uv) * p_scale(uv), vb_time() * p_speed(uv));
    let octaves = i32(p_octaves(uv) + 0.5);
    var sum = 0.0;
    var amp = 0.5;
    var norm = 0.0;
    for (var k = 0; k < octaves; k++) {
        sum += amp * value_noise(x);
        norm += amp;
        amp *= 0.5;
        x = x * 2.0 + vec3f(17.1, 3.7, 9.2);
    }
    var o: Out;
    o.out = sum / norm;
    return o;
}
