// SPDX-License-Identifier: GPL-3.0-only
//! id = "gen_mandelbox"
//! name = "Mandelbox"
//! category = "generator"
//! description = "A Mandelbox, raymarched as the camera circles it."
//! family = "gen"
//! labels = ["Scale", "Zoom", "Hue"]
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

fn sdf_de(p: vec3f, scale: f32) -> vec2f {
    var z = p;
    var dr = 1.0;
    var trap = 1e9;
    for (var i = 0; i < 10; i++) {
        // Box fold at 1, then a sphere fold with min r² 0.25 and fixed r² 1.
        z = clamp(z, vec3f(-1.0), vec3f(1.0)) * 2.0 - z;
        let r2 = dot(z, z);
        if (r2 < 0.25) {
            z *= 4.0;
            dr *= 4.0;
        } else if (r2 < 1.0) {
            z /= r2;
            dr /= r2;
        }
        z = z * scale + p;
        dr = dr * abs(scale) + 1.0;
        trap = min(trap, length(z));
    }
    return vec2f(length(z) / abs(dr), trap);
}

fn render(uv: vec2f) -> Out {
    let ro = sdf_orbit(uv, mix(7.0, 3.0, p_b(uv)));
    var o: Out;
    o.out = sdf_shade(uv, ro, sdf_ray(uv, ro, vec3f(0.0), 50.0), -mix(1.5, 2.8, p_a(uv)));
    return o;
}
