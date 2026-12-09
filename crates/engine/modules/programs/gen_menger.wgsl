// SPDX-License-Identifier: GPL-3.0-only
//! id = "gen_menger"
//! name = "Menger"
//! category = "generator"
//! description = "A flight down the middle of an endless, twisting Menger sponge."
//! family = "gen"
//! labels = ["Twist", "Zoom", "Hue"]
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
const STEPS: i32 = 80;

fn sdf_normal(p: vec3f, k: f32, eps: f32) -> vec3f {
    let e = vec2f(1.0, -1.0);
    return normalize(e.xyy * sdf_de(p + e.xyy * eps, k).x + e.yyx * sdf_de(p + e.yyx * eps, k).x
        + e.yxy * sdf_de(p + e.yxy * eps, k).x + e.xxx * sdf_de(p + e.xxx * eps, k).x);
}

/// Sphere-traces from `ro` along `rd`; black where the ray misses.
fn sdf_shade(uv: vec2f, ro: vec3f, rd: vec3f, k: f32) -> vec3f {
    var t = 0.0;
    var steps = 0;
    var hit = false;
    var trap = 0.0;
    for (; steps < STEPS; steps++) {
        let r = sdf_de(ro + rd * t, k);
        if (r.x < 0.0008 * t) {
            hit = true;
            trap = r.y;
            break;
        }
        t += r.x;
        if (t > 12.0) { break; }
    }
    if (!hit) { return vec3f(0.0); }
    let n = sdf_normal(ro + rd * t, k, max(0.0008 * t, 0.0002));
    let color = 0.5 + 0.5 * cos(TAU * (p_c(uv) + trap * 1.5 + vec3f(0.0, 0.33, 0.67)));
    let light = 0.25 + 0.75 * max(dot(n, normalize(vec3f(0.6, 0.8, -0.4))), 0.0);
    return color * light * (1.0 - f32(steps) / f32(STEPS));
}

/// A camera at `ro` looking at `look_at`, with a vertical field of view of `fov` degrees.
fn sdf_ray(uv: vec2f, ro: vec3f, look_at: vec3f, fov: f32) -> vec3f {
    let fw = normalize(look_at - ro);
    let rt = normalize(cross(fw, vec3f(0.0, 1.0, 0.0)));
    let up = cross(rt, fw);
    let q = (uv - 0.5) * vec2f(vb_aspect(), -1.0);
    return normalize(q.x * rt + q.y * up + 0.5 / tan(radians(fov) * 0.5) * fw);
}

fn sdf_orbit(uv: vec2f, distance: f32) -> vec3f {
    let angle = vb_time() * p_speed(uv) * 0.2;
    return vec3f(sin(angle), 0.35, cos(angle)) * distance;
}

fn sdf_box(p: vec3f, b: vec3f) -> f32 {
    let q = abs(p) - b;
    return length(max(q, vec3f(0.0))) + min(max(q.x, max(q.y, q.z)), 0.0);
}

fn sdf_de(p0: vec3f, twist: f32) -> vec2f {
    // One sponge cube every 2 units along z.
    var p = vec3f(p0.xy, p0.z - 2.0 * floor(p0.z * 0.5 + 0.5));
    var d = sdf_box(p, vec3f(1.0));
    var s = 1.0;
    var trap = 1e9;
    let c = cos(twist);
    let sn = sin(twist);
    for (var i = 0; i < 4; i++) {
        p = vec3f(c * p.x - sn * p.y, sn * p.x + c * p.y, p.z);
        let a = p * s - 2.0 * floor(p * s * 0.5) - 1.0;
        s *= 3.0;
        let r = abs(1.0 - 3.0 * abs(a));
        let cross_d = (min(max(r.x, r.y), min(max(r.y, r.z), max(r.z, r.x))) - 1.0) / s;
        d = max(d, cross_d);
        trap = min(trap, length(a));
    }
    return vec2f(d, trap);
}

fn render(uv: vec2f) -> Out {
    let ro = vec3f(0.0, 0.0, vb_time() * p_speed(uv) * 0.3);
    let rd = sdf_ray(uv, ro, ro + vec3f(0.0, 0.0, 1.0), mix(80.0, 40.0, p_b(uv)));
    var o: Out;
    o.out = sdf_shade(uv, ro, rd, p_a(uv) * 0.6);
    return o;
}
