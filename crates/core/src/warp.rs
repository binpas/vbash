// SPDX-License-Identifier: GPL-3.0-only

//! Four-corner projection warp of an output: where the image's corners land
//! in the output window, and the projective map back from there.

/// The Output setting that holds the corners.
pub const WARP_KEY: &str = "warp";

/// Top-left, top-right, bottom-right, bottom-left, in output-image UV (0..1, y down).
pub type Corners = [[f32; 2]; 4];

pub const IDENTITY: Corners = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];

/// Reads eight space-separated numbers; `None` for an empty or malformed setting.
pub fn parse(text: &str) -> Option<Corners> {
    let mut values = text.split_whitespace().map(|s| s.parse::<f32>().ok().filter(|v| v.is_finite()));
    let mut corners = IDENTITY;
    for corner in &mut corners {
        for v in corner.iter_mut() { *v = values.next()??.clamp(-1.0, 2.0); }
    }
    values.next().is_none().then_some(corners)
}

pub fn format(c: &Corners) -> String {
    c.iter().flatten().map(|v| format!("{v:.4}")).collect::<Vec<_>>().join(" ")
}

/// The row-major map from a point in the output to the image UV it shows: the inverse of the
/// projective map from the unit square onto the quad (Heckbert). `None` for a degenerate quad.
pub fn quad_to_square(c: &Corners) -> Option<[[f32; 3]; 3]> {
    let [[x0, y0], [x1, y1], [x2, y2], [x3, y3]] = c.map(|p| p.map(f64::from));
    let (dx1, dx2, dx3) = (x1 - x2, x3 - x2, x0 - x1 + x2 - x3);
    let (dy1, dy2, dy3) = (y1 - y2, y3 - y2, y0 - y1 + y2 - y3);
    let den = dx1 * dy2 - dx2 * dy1;
    if den.abs() < 1e-9 { return None; }
    let g = (dx3 * dy2 - dx2 * dy3) / den;
    let h = (dx1 * dy3 - dx3 * dy1) / den;
    let (a, b, c0) = (x1 - x0 + g * x1, x3 - x0 + h * x3, x0);
    let (d, e, f) = (y1 - y0 + g * y1, y3 - y0 + h * y3, y0);
    let m = [[a, b, c0], [d, e, f], [g, h, 1.0]];
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    if det.abs() < 1e-12 { return None; }
    let cof = |r0: usize, r1: usize, c0: usize, c1: usize| m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0];
    let adj = [
        [cof(1, 2, 1, 2), -cof(0, 2, 1, 2), cof(0, 1, 1, 2)],
        [-cof(1, 2, 0, 2), cof(0, 2, 0, 2), -cof(0, 1, 0, 2)],
        [cof(1, 2, 0, 1), -cof(0, 2, 0, 1), cof(0, 1, 0, 1)],
    ];
    Some(adj.map(|row| row.map(|v| (v / det) as f32)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(m: &[[f32; 3]; 3], [x, y]: [f32; 2]) -> [f32; 2] {
        let q = m.map(|row| row[0] * x + row[1] * y + row[2]);
        [q[0] / q[2], q[1] / q[2]]
    }

    #[test]
    fn corners_round_trip_and_bad_text_reads_as_none() {
        let c = [[0.1, 0.05], [0.9, 0.0], [1.0, 1.0], [0.0, 0.9]];
        let back = parse(&format(&c)).unwrap();
        assert!(back.iter().flatten().zip(c.iter().flatten()).all(|(a, b)| (a - b).abs() < 1e-4));
        assert_eq!(parse(""), None);
        assert_eq!(parse("0 0 1 0 1 1 0"), None);
        assert_eq!(parse("0 0 1 0 1 1 0 1 5"), None);
        assert_eq!(parse("0 0 1 0 1 1 0 x"), None);
        assert_eq!(parse("9 0 1 0 1 1 0 1").unwrap()[0][0], 2.0);
    }

    #[test]
    fn non_finite_numbers_are_rejected_and_out_of_range_ones_clamp() {
        for bad in ["nan 0 1 0 1 1 0 1", "0 0 inf 0 1 1 0 1", "0 0 1 0 1 1 0 -inf", "0 0 1 0 1 1 0 NaN"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        let c = parse("-9 0 1 0 1 1 0 9").unwrap();
        assert_eq!((c[0][0], c[3][1]), (-1.0, 2.0));
        assert_eq!(parse("1e30 0 1 0 1 1 0 1").unwrap()[0][0], 2.0);
    }

    #[test]
    fn the_inverse_maps_the_quad_onto_the_square() {
        let m = quad_to_square(&IDENTITY).unwrap();
        let id = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        assert!(m.iter().flatten().zip(id.iter().flatten()).all(|(a, b)| (a - b).abs() < 1e-6), "{m:?}");
        let quad = [[0.1, 0.05], [0.9, 0.0], [1.0, 1.0], [0.0, 0.9]];
        let m = quad_to_square(&quad).unwrap();
        for (corner, square) in quad.iter().zip(IDENTITY) {
            let uv = apply(&m, *corner);
            assert!((uv[0] - square[0]).abs() < 1e-4 && (uv[1] - square[1]).abs() < 1e-4, "{uv:?} != {square:?}");
        }
        assert_eq!(quad_to_square(&[[0.5, 0.5]; 4]), None);
    }
}
