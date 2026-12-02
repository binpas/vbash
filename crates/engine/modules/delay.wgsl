// SPDX-License-Identifier: GPL-3.0-only
//! id = "delay"
//! name = "Frame Delay"
//! category = "feedback"
//! description = "Shows the input as it was 1 to 30 frames ago."
//! history = { input = "in", frames = 30 }
//! [[inputs]]
//! name = "in"
//! kind = "rgb"
//! default = 0
//! [[params]]
//! name = "frames"
//! label = "Frames"
//! min = 1
//! max = 30
//! default = 10
//! integer = true
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

fn render(uv: vec2f) -> Out {
    var o: Out;
    o.out = history(i32(p_frames(uv)) - 1, uv);
    return o;
}
