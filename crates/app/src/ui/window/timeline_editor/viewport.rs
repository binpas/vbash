// SPDX-License-Identifier: GPL-3.0-only

//! Timeline coordinates, ruler spacing and snapping, in seconds and logical pixels.

pub(super) const DEFAULT_SCALE: f64 = 80.0;
const MAX_SCALE: f64 = 2400.0;
const SNAP_PIXELS: f64 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct View {
    pub left: f64,
    pub scale: f64,
}

impl Default for View {
    fn default() -> Self { Self { left: 0.0, scale: DEFAULT_SCALE } }
}

impl View {
    pub fn time(self, x: f64) -> f64 { self.left + x / self.scale }
    pub fn x(self, time: f64) -> f64 { (time - self.left) * self.scale }

    pub fn fit(self, width: f64, extent: f64) -> Self {
        let scale = self.scale.clamp((width / extent).min(MAX_SCALE), MAX_SCALE);
        Self { left: self.left.clamp(0.0, (extent - width / scale).max(0.0)), scale }
    }

    pub fn range(left: f64, right: f64, width: f64, extent: f64) -> Self {
        Self { left, scale: width / (right - left).max(width / MAX_SCALE) }.fit(width, extent)
    }

    pub fn min_span(width: f64) -> f64 { width / MAX_SCALE }
}

#[derive(Clone, Copy)]
pub(super) struct Zoom {
    from: f64,
    to: f64,
    anchor: f64,
    pixel: f64,
}

impl Zoom {
    pub fn new(view: View, target: f64, x: f64, width: f64, extent: f64) -> Self {
        Self { from: view.scale, to: View { left: view.left, scale: target }.fit(width, extent).scale,
            anchor: view.time(x), pixel: x }
    }

    pub fn target(self) -> f64 { self.to }

    pub fn at(self, progress: f64, width: f64, extent: f64) -> View {
        let eased = 1.0 - (1.0 - progress.clamp(0.0, 1.0)).powi(3);
        let scale = self.from * (self.to / self.from).powf(eased);
        View { left: self.anchor - self.pixel / scale, scale }.fit(width, extent)
    }
}

pub(super) fn beat_seconds(bpm: f32) -> f64 { 60.0 / f64::from(bpm) }

/// The nearest target wins in screen space. Exact ties favor the supplied marks over the grid.
/// Moving a clip can align either edge; the target shift must keep its start on the timeline.
pub(super) fn snap(start: f64, length: Option<f64>, shift: bool, scale: f64, beat: f64,
    marks: impl IntoIterator<Item = f64>) -> f64
{
    let start = start.max(0.0);
    if shift { return start; }
    let mut best = start;
    let mut limit = SNAP_PIXELS / scale;
    let mut align = |offset: f64, mark: f64| {
        let proposed = mark - offset;
        let distance = (proposed - start).abs();
        if proposed >= 0.0 && distance < limit {
            best = proposed;
            limit = distance;
        }
    };
    for mark in marks {
        align(0.0, mark);
        if let Some(length) = length { align(length, mark); }
    }
    for offset in [Some(0.0), length].into_iter().flatten() {
        for grid in [beat * 4.0, beat] {
            align(offset, ((start + offset) / grid).round() * grid);
        }
    }
    best
}

/// Pick major labels and minor marks independently, so zooming never crowds the ruler.
pub(super) fn ticks(scale: f64, bpm: f32, bars: bool) -> (f64, f64) {
    if bars {
        let beat = beat_seconds(bpm);
        let bar = beat * 4.0;
        let major = if beat * scale >= 68.0 { beat } else {
            bar * 2.0_f64.powf((68.0 / (bar * scale)).log2().ceil().max(0.0))
        };
        let minor = if major == beat && beat * scale >= 48.0 { beat / 4.0 } else if beat * scale >= 8.0 { beat }
            else if bar * scale >= 8.0 { bar } else { major / 4.0 };
        (major, minor)
    } else {
        let spacing = 68.0 / scale;
        let decade = 10.0_f64.powf(spacing.log10().floor());
        let (major, subdivisions) = [(1.0, 5.0), (2.0, 4.0), (5.0, 5.0), (10.0, 5.0)].into_iter()
            .find(|(factor, _)| factor * decade >= spacing).unwrap_or((10.0, 5.0));
        (major * decade, major * decade / subdivisions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snap_aligns_the_trailing_edge_and_shift_keeps_the_raw_position() {
        assert_eq!(snap(2.25, Some(1.23), false, 100.0, 1.0, [3.5]), 3.5 - 1.23);
        assert_eq!(snap(2.25, Some(1.23), true, 100.0, 1.0, [3.5]), 2.25);
    }

    #[test]
    fn snapping_uses_pixels_and_cannot_move_a_clip_before_zero() {
        assert_eq!(snap(2.06, None, false, 100.0, 1.0, []), 2.0);
        assert_eq!(snap(2.06, None, false, 200.0, 1.0, []), 2.06);
        assert_eq!(snap(0.20, Some(0.85), false, 30.0, 4.0, [0.95]), 0.95 - 0.85);
        assert_eq!(snap(0.20, Some(1.10), false, 30.0, 4.0, [1.05]), 0.0);
    }

    #[test]
    fn zoom_keeps_the_pointer_time_during_easing_and_clamps_at_both_ends() {
        let old = View { left: 6.0, scale: 80.0 };
        let x = 239.0;
        let zoom = Zoom::new(old, 320.0, x, 600.0, 30.0);
        for fraction in [0.0, 0.1, 0.5, 1.0] {
            assert!((zoom.at(fraction, 600.0, 30.0).time(x) - old.time(x)).abs() < 1e-12);
        }
        assert!(zoom.at(0.5, 600.0, 30.0).scale > 160.0);
        let all = Zoom::new(old, 0.01, x, 600.0, 30.0).at(1.0, 600.0, 30.0);
        assert_eq!(all, View { left: 0.0, scale: 20.0 });
        let right = View { left: 30.0, scale: 80.0 }.fit(600.0, 30.0);
        assert_eq!(right.time(600.0), 30.0);
    }

    #[test]
    fn range_grips_have_a_minimum_visible_time_span() {
        let min_span = View::min_span(600.0);
        let view = View::range(8.0, 8.0, 600.0, 100.0);
        assert_eq!(view.time(600.0) - view.left, min_span);
    }
}
