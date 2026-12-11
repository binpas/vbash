// SPDX-License-Identifier: GPL-3.0-only
//! id = "gen_kifs"
//! name = "KIFS"
//! category = "generator"
//! description = "A Sierpinski tetrahedron that folds and sways, raymarched as the camera circles it."
//! family = "gen"
//! labels = ["Fold", "Zoom", "Hue"]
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
/// How far Fold turns the shape between its halvings, in turns, and how far time sways it on top. Past about a
/// fifth of a turn every point escapes the folds and nothing is left to draw, so the two stay short of that.
const FOLD: f32 = 0.15;
const SWAY: f32 = 0.03;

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

fn sdf_de(p: vec3f, angle: f32) -> vec2f {
    var z = p;
    var trap = 1e9;
    let c = cos(angle);
    let s = sin(angle);
    for (var i = 0; i < 12; i++) {
        if (z.x + z.y < 0.0) { z = vec3f(-z.y, -z.x, z.z); }
        if (z.x + z.z < 0.0) { z = vec3f(-z.z, z.y, -z.x); }
        if (z.y + z.z < 0.0) { z = vec3f(z.x, -z.z, -z.y); }
        z = vec3f(c * z.x + s * z.z, z.y, c * z.z - s * z.x);
        z = z * 2.0 - vec3f(1.0);
        trap = min(trap, dot(z, z));
    }
    return vec2f(length(z) * pow(2.0, -12.0), trap);
}

fn render(uv: vec2f) -> Out {
    let ro = sdf_orbit(uv, mix(4.0, 1.8, p_b(uv)));
    let sway = 0.5 - 0.5 * cos(vb_time() * p_speed(uv) * 0.5);
    let angle = -(p_a(uv) * FOLD + sway * SWAY) * TAU;
    var o: Out;
    o.out = sdf_shade(uv, ro, sdf_ray(uv, ro, vec3f(0.0), 50.0), angle);
    return o;
}
