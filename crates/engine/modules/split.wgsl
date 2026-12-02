// SPDX-License-Identifier: GPL-3.0-only
//! id = "split"
//! name = "RGB Split"
//! category = "color"
//! description = "Splits a color into its red, green, blue and luma voltages."
//! [[inputs]]
//! name = "in"
//! kind = "rgb"
//! default = 0
//! [[outputs]]
//! name = "r"
//! kind = "mono"
//! [[outputs]]
//! name = "g"
//! kind = "mono"
//! [[outputs]]
//! name = "b"
//! kind = "mono"
//! [[outputs]]
//! name = "luma"
//! kind = "mono"

fn render(uv: vec2f) -> Out {
    let c = in_in(uv);
    var o: Out;
    o.r = c.r;
    o.g = c.g;
    o.b = c.b;
    o.luma = luma(c);
    return o;
}
