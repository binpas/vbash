// SPDX-License-Identifier: GPL-3.0-only
//! id = "rgb"
//! name = "RGB Combine"
//! category = "color"
//! description = "Combines three mono voltages into red, green and blue."
//! [[inputs]]
//! name = "r"
//! kind = "mono"
//! default = 0
//! [[inputs]]
//! name = "g"
//! kind = "mono"
//! default = 0
//! [[inputs]]
//! name = "b"
//! kind = "mono"
//! default = 0
//! [[outputs]]
//! name = "out"
//! kind = "rgb"

fn render(uv: vec2f) -> Out {
    var o: Out;
    o.out = vec3f(in_r(uv), in_g(uv), in_b(uv));
    return o;
}
