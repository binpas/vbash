// SPDX-License-Identifier: GPL-3.0-only
//! id = "spectrum_bars"
//! name = "Spectrum Bars"
//! category = "generator"
//! description = "Bars of the audio spectrum, low to high, from the bottom or mirrored from the middle."
//! audio = true
//! type = "geometry"
//! geometry = { primitive = "lines", vertices = 2, instances = "bars" }
//! [[params]]
//! name = "bars"
//! label = "Bars"
//! min = 8
//! max = 128
//! default = 48
//! integer = true
//! [[params]]
//! name = "gain"
//! label = "Gain"
//! min = 0
//! max = 2
//! default = 1
//! cv = true
//! [[params]]
//! name = "fill"
//! label = "Fill"
//! min = 0.1
//! max = 1
//! default = 0.7
//! [[params]]
//! name = "hue"
//! label = "Hue"
//! min = 0
//! max = 1
//! default = 0
//! cv = true
//! [[params]]
//! name = "mirror"
//! label = "Mirror"
//! choices = ["off", "on"]
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

const TAU: f32 = 6.283185307179586;

fn vertex(v: u32, i: u32) -> Point {
    let c = vec2f(0.5);
    let bars = max(p_bars(c), 1.0);
    let f = (f32(i) + 0.5) / bars;
    let level = clamp(audio_spectrum(f) * p_gain(c), 0.0, 1.0);
    let x = (f - 0.5) * vb_aspect();
    var y = select(0.5, 0.5 - level, v == 1u);
    if (p_mirror(c) > 0.5) { y = select(level * 0.5, -level * 0.5, v == 1u); }
    let color = 0.5 + 0.5 * cos(TAU * (p_hue(c) + f * 0.6 + vec3f(0.0, 0.33, 0.67)));
    return Point(vec2f(x, y), color, 1.0, 1080.0 * vb_aspect() / bars * p_fill(c));
}
