// SPDX-License-Identifier: GPL-3.0-only
//! id = "gen_grid"
//! name = "Grid"
//! category = "generator"
//! description = "A neon grid floor scrolling to a sunset horizon."
//! family = "gen"
//! labels = ["Density", "Horizon", "Glow"]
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
fn render(uv: vec2f) -> Out {
    let t = vb_time() * p_speed(uv);
    let h = mix(0.3, 0.7, p_b(uv));
    let y = uv.y - h;
    let sky = mix(vec3f(0.05, 0.0, 0.1), vec3f(0.6, 0.1, 0.4), clamp(1.0 + y / h, 0.0, 1.0));
    let sp = (uv - vec2f(0.5, h - 0.12)) * vec2f(vb_aspect(), 1.0);
    let sun = smoothstep(0.13, 0.12, length(sp)) * max(step(0.5, fract(uv.y * 40.0)), step(sp.y, 0.0));
    let z = 1.0 / max(y, 1e-3);
    let d = mix(0.3, 2.0, p_a(uv));
    let x = (uv.x - 0.5) * vb_aspect() * z * d;
    let w = clamp(0.012 * z * d, 0.01, 0.5);
    let lx = 1.0 - smoothstep(0.0, w, abs(fract(x + 0.5) - 0.5));
    let lz = 1.0 - smoothstep(0.0, w, abs(fract(z * d * 0.5 + t) - 0.5));
    let floor_color = max(lx, lz) * vec3f(0.2, 0.8, 1.0) * mix(0.5, 3.0, p_c(uv)) * clamp(y * 4.0, 0.0, 1.0);
    var o: Out;
    o.out = select(floor_color, sky + sun * vec3f(1.0, 0.6, 0.2), y <= 0.0);
    return o;
}
