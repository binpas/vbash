// SPDX-License-Identifier: GPL-3.0-only
//! id = "oscillator"
//! name = "Oscillator"
//! category = "generator"
//! description = "A periodic waveform across the frame, or along a patched phase ramp."
//! [[inputs]]
//! name = "phase"
//! kind = "mono"
//! default = 0
//! [[params]]
//! name = "freq"
//! label = "Frequency"
//! min = 0
//! max = 64
//! default = 4
//! cv = true
//! [[params]]
//! name = "speed"
//! label = "Speed Hz"
//! min = -4
//! max = 4
//! default = 0
//! cv = true
//! [[params]]
//! name = "shape"
//! label = "Shape"
//! choices = ["sine", "triangle", "saw", "square"]
//! [[params]]
//! name = "width"
//! label = "Width"
//! min = 0.01
//! max = 0.99
//! default = 0.5
//! cv = true
//! [[params]]
//! name = "direction"
//! label = "Direction"
//! choices = ["horizontal", "vertical"]
//! [[outputs]]
//! name = "out"
//! kind = "mono"

const TAU: f32 = 6.283185307179586;

fn render(uv: vec2f) -> Out {
    var ph = select(uv.y, uv.x, p_direction(uv) < 0.5);
    if (patched_phase()) { ph = in_phase(uv); }
    let t = ph * p_freq(uv) + vb_time() * p_speed(uv);
    let x = fract(t);
    var v: f32;
    switch (i32(p_shape(uv) + 0.5)) {
        case 0: { v = 0.5 + 0.5 * sin(TAU * t); }
        case 1: { v = 1.0 - abs(2.0 * x - 1.0); }
        case 2: { v = x; }
        default: { v = select(0.0, 1.0, x < p_width(uv)); }
    }
    var o: Out;
    o.out = v;
    return o;
}
