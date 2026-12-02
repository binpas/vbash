// SPDX-License-Identifier: GPL-3.0-only
//! id = "crt"
//! name = "CRT"
//! category = "output"
//! description = "A tube monitor: curved glass, a color mask, scanlines, glow and phosphor afterglow. Put it just before Output."
//! history = { output = "out", frames = 1 }
//! [[inputs]]
//! name = "in"
//! kind = "rgb"
//! [[params]]
//! name = "curvature"
//! label = "Curvature"
//! min = 0
//! max = 1
//! default = 0.3
//! cv = true
//! [[params]]
//! name = "mask"
//! label = "Mask"
//! choices = ["aperture", "slot", "shadow"]
//! [[params]]
//! name = "mask_strength"
//! label = "Mask amount"
//! min = 0
//! max = 1
//! default = 0.5
//! [[params]]
//! name = "scanlines"
//! label = "Scanlines"
//! min = 0
//! max = 1
//! default = 0.4
//! cv = true
//! [[params]]
//! name = "glow"
//! label = "Glow"
//! min = 0
//! max = 1
//! default = 0.3
//! cv = true
//! [[params]]
//! name = "persistence"
//! label = "Afterglow"
//! min = 0
//! max = 1
//! default = 0.2
//! [[params]]
//! name = "vignette"
//! label = "Vignette"
//! min = 0
//! max = 1
//! default = 0.4
//! [[params]]
//! name = "lines"
//! label = "Lines"
//! min = 240
//! max = 1080
//! default = 480
//! integer = true
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

const TAU: f32 = 6.283185307179586;

/// Bends the picture as if on curved glass: the corners pull outward.
fn barrel(uv: vec2f, k: f32) -> vec2f {
    let c = uv * 2.0 - 1.0;
    return (c * (1.0 + k * 0.3 * c.yx * c.yx)) * 0.5 + 0.5;
}

/// The phosphor pattern at a screen pixel, as a gain per channel.
fn phosphor(px: vec2f, kind: i32) -> vec3f {
    let column = i32(px.x) % 3;
    var m = vec3f(0.0);
    m[column] = 1.0;
    switch (kind) {
        case 1: {
            // Slot mask: stripes broken into cells, each triad column staggered.
            let row = (i32(px.y) + select(0, 2, (i32(px.x) / 3) % 2 == 1)) % 4;
            if (row == 0) { m = vec3f(0.0); }
        }
        case 2: {
            // Shadow mask: dot triads on staggered rows.
            let shift = select(0, 1, (i32(px.y) / 2) % 2 == 1);
            m = vec3f(0.0);
            m[(column + shift) % 3] = 1.0;
        }
        default: {}
    }
    return m;
}

fn render(uv: vec2f) -> Out {
    var o: Out;
    let w = barrel(uv, p_curvature(uv));
    if (any(w < vec2f(0.0)) || any(w > vec2f(1.0))) {
        o.out = vec3f(0.0);
        return o;
    }
    var color = in_in(w);
    let glow = p_glow(uv);
    if (glow > 0.0) {
        let r = 3.0 / vb_resolution();
        var bloom = vec3f(0.0);
        for (var k = 0; k < 8; k++) {
            let a = f32(k) * TAU / 8.0;
            bloom += in_in(w + vec2f(cos(a), sin(a)) * r * 2.0);
        }
        color += max(bloom / 8.0 - 0.3, vec3f(0.0)) * glow * 1.5;
    }
    let scan = 0.5 + 0.5 * cos(w.y * p_lines(uv) * TAU);
    color *= mix(1.0, mix(0.3, 1.25, scan), p_scanlines(uv));
    let px = floor(uv * vb_resolution() / max(vb_resolution().y / 1080.0, 1.0));
    color *= mix(vec3f(1.0), phosphor(px, i32(p_mask(uv) + 0.5)) * 2.2, p_mask_strength(uv));
    let edge = 16.0 * w.x * w.y * (1.0 - w.x) * (1.0 - w.y);
    color *= mix(1.0, pow(edge, 0.35), p_vignette(uv));
    o.out = max(color, history(0, uv) * p_persistence(uv) * 0.92);
    return o;
}
