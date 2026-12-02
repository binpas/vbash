// SPDX-License-Identifier: GPL-3.0-only
//! id = "vhs"
//! name = "VHS"
//! category = "processor"
//! description = "One pass through a worn VCR: soft luma, smeared and late chroma, line jitter, a rolling tracking bar, snow and scanlines. Patch it inside a feedback loop to stack tape generations."
//! [[inputs]]
//! name = "in"
//! kind = "rgb"
//! default = 0
//! [[params]]
//! name = "smear"
//! label = "Luma smear"
//! min = 0
//! max = 1
//! default = 0.3
//! cv = true
//! [[params]]
//! name = "chroma"
//! label = "Chroma smear"
//! min = 0
//! max = 1
//! default = 0.5
//! cv = true
//! [[params]]
//! name = "shift"
//! label = "Chroma shift"
//! min = -0.02
//! max = 0.02
//! default = 0.004
//! cv = true
//! [[params]]
//! name = "saturation"
//! label = "Saturation"
//! min = 0
//! max = 2
//! default = 0.8
//! cv = true
//! [[params]]
//! name = "wobble"
//! label = "Wobble"
//! min = 0
//! max = 1
//! default = 0.2
//! cv = true
//! [[params]]
//! name = "tracking"
//! label = "Tracking"
//! min = 0
//! max = 1
//! default = 0.3
//! cv = true
//! [[params]]
//! name = "noise"
//! label = "Snow"
//! min = 0
//! max = 1
//! default = 0.15
//! cv = true
//! [[params]]
//! name = "scanlines"
//! label = "Scanlines"
//! min = 0
//! max = 1
//! default = 0.25
//! [[params]]
//! name = "lines"
//! label = "Lines"
//! min = 120
//! max = 576
//! default = 240
//! integer = true
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

const TAU: f32 = 6.283185307179586;

fn hash(p: vec2f) -> f32 {
    return fract(sin(dot(p, vec2f(12.9898, 78.233))) * 43758.5453);
}

fn to_yiq(c: vec3f) -> vec3f {
    return vec3f(dot(c, vec3f(0.299, 0.587, 0.114)), dot(c, vec3f(0.596, -0.274, -0.322)), dot(c, vec3f(0.211, -0.523, 0.312)));
}

fn to_rgb(c: vec3f) -> vec3f {
    return vec3f(c.x + 0.956 * c.y + 0.621 * c.z, c.x - 0.272 * c.y - 0.647 * c.z, c.x - 1.106 * c.y + 1.703 * c.z);
}

fn render(uv: vec2f) -> Out {
    let t = vb_time();
    let lines = p_lines(uv);
    let line = floor(uv.y * lines);
    let frame = floor(t * 30.0);
    // Sync wobble: a slow bend down the frame, and jitter that changes every line and frame.
    let wobble = p_wobble(uv);
    var x = uv.x + wobble * (0.004 * sin(uv.y * 6.0 + t * 1.7) + 0.003 * (hash(vec2f(line, frame)) - 0.5));
    // The tracking bar rolls up the frame and tears the lines it crosses.
    let tracking = p_tracking(uv);
    let bar = fract(t * 0.07);
    let dy = min(abs(uv.y - bar), 1.0 - abs(uv.y - bar));
    let tear = tracking * smoothstep(0.06, 0.0, dy);
    x += tear * 0.04 * (hash(vec2f(line, frame + 7.0)) - 0.5);
    // Head-switching noise in the bottom lines.
    let head = tracking * smoothstep(0.95, 1.0, uv.y);
    x += head * 0.03 * hash(vec2f(line, frame + 3.0));
    // Low bandwidth: luma blurs a little, chroma a lot, and lags to the right.
    let luma_width = p_smear(uv) * 0.003;
    let chroma_width = p_chroma(uv) * 0.012;
    let late = x - p_shift(uv);
    var y = 0.0;
    var iq = vec2f(0.0);
    var total = 0.0;
    for (var k = -3; k <= 3; k++) {
        let f = f32(k);
        let w = exp(-f * f / 4.5);
        y += w * to_yiq(in_in(vec2f(x + f * luma_width, uv.y))).x;
        iq += w * to_yiq(in_in(vec2f(late + f * chroma_width, uv.y))).yz;
        total += w;
    }
    var c = to_rgb(vec3f(y / total, iq / total * p_saturation(uv)));
    // Snow, heavier where the tape tears.
    let snow = hash(floor(uv * vb_resolution()) + vec2f(fract(t * 0.37) * 97.0, fract(t * 0.71) * 13.0)) - 0.5;
    c += snow * p_noise(uv) * (0.3 + 2.0 * (tear + head));
    // Dark gaps between the scanlines.
    c *= 1.0 - p_scanlines(uv) * 0.5 * (0.5 + 0.5 * cos(TAU * uv.y * lines));
    var o: Out;
    o.out = c;
    return o;
}
