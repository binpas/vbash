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

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Snap {
    pub time: f64,
    pub guide: Option<f64>,
}

/// Magnetic marks win over the ruler grid. Either edge of a moving clip can align to a mark.
/// `allowed` rules out candidates that would overlap a clip in the destination lane.
pub(super) fn snap(
    start: f64, length: Option<f64>, scale: f64, grid: Option<f64>,
    marks: impl IntoIterator<Item = f64>, allowed: impl Fn(f64) -> bool,
) -> Snap {
    let start = start.max(0.0);
    let mut best = Snap { time: start, guide: None };
    let mut limit = SNAP_PIXELS / scale;
    let offsets = [Some(0.0), length];
    let mut align = |offset: f64, mark: f64| {
        let proposed = mark - offset;
        let distance = (proposed - start).abs();
        if proposed >= 0.0 && distance < limit && allowed(proposed) {
            best = Snap { time: proposed, guide: Some(mark) };
            limit = distance;
        }
    };
    for mark in marks {
        for offset in offsets.into_iter().flatten() { align(offset, mark); }
    }
    if best.guide.is_some() { return best; }
    if let Some(grid) = grid {
        let mut limit = SNAP_PIXELS / scale;
        for offset in offsets.into_iter().flatten() {
            let mark = ((start + offset) / grid).round() * grid;
            let proposed = mark - offset;
            let distance = (proposed - start).abs();
            if proposed >= 0.0 && distance < limit && allowed(proposed) {
                best = Snap { time: proposed, guide: Some(mark) };
                limit = distance;
            }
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

/// Shift and the Snap toggle keep a dragged position as it is.
pub(super) fn snap_bypassed(magnetic: bool, shift: bool) -> bool { !magnetic || shift }

/// The first and last ruler mark and how many minor marks make a major one. A degenerate view (scale 0, so infinite
/// spacings) has one mark and a period of one.
pub(super) fn ruler_steps(left: f64, right: f64, major: f64, minor: f64) -> (u64, u64, u64) {
    ((left / minor).ceil() as u64, (right / minor).floor() as u64, ((major / minor).round() as u64).max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snap_aligns_the_trailing_edge_of_a_clip_to_a_mark() {
        let active = snap(2.25, Some(1.23), 100.0, Some(1.0), [3.5], |_| true);
        assert_eq!(active, Snap { time: 3.5 - 1.23, guide: Some(3.5) });
    }

    #[test]
    fn snapping_uses_pixels_and_cannot_move_a_clip_before_zero() {
        assert_eq!(snap(2.06, None, 100.0, Some(1.0), [], |_| true).time, 2.0);
        assert_eq!(snap(2.06, None, 200.0, Some(1.0), [], |_| true).time, 2.06);
        assert_eq!(snap(0.20, Some(0.85), 30.0, Some(4.0), [0.95], |_| true).time, 0.95 - 0.85);
        assert_eq!(snap(0.20, Some(1.10), 30.0, Some(4.0), [1.05], |_| true).time, 0.0);
    }

    #[test]
    fn magnetic_marks_beat_grid_and_skip_an_occupied_drop() {
        // 4.0 is closer, but landing the left edge there would overlap the preceding clip.
        let place = snap(4.01, Some(1.0), 100.0, Some(0.5), [4.0, 5.06], |start| start >= 4.05);
        assert_eq!(place, Snap { time: 5.06 - 1.0, guide: Some(5.06) });
        assert_eq!(snap(4.01, None, 100.0, Some(0.5), [4.06], |_| true).time, 4.06);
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
    fn a_zero_width_range_still_spans_the_minimum_visible_time() {
        let min_span = View::min_span(600.0);
        let view = View::range(8.0, 8.0, 600.0, 100.0);
        assert_eq!(view.time(600.0) - view.left, min_span);
    }

    #[test]
    fn the_snap_toggle_and_shift_bypass_snapping() {
        assert!(!snap_bypassed(true, false));
        assert!(snap_bypassed(true, true));
        assert!(snap_bypassed(false, false));
        assert!(snap_bypassed(false, true));
    }

    #[test]
    fn the_ruler_has_marks_and_a_nonzero_period_even_when_the_view_is_degenerate() {
        let (first, last, period) = ruler_steps(0.0, 10.0, 2.0, 0.5);
        assert_eq!((first, last, period), (0, 20, 4));
        // Scale 0 puts the right edge at infinity and both tick spacings too.
        let view = View { left: 0.0, scale: 0.0 };
        let (major, minor) = ticks(view.scale, 120.0, false);
        let (first, last, period) = ruler_steps(view.left, view.time(600.0), major, minor);
        assert!(period >= 1 && last - first <= 1, "{first} {last} {period}");
        let (major, minor) = ticks(0.0, 120.0, true);
        assert!(ruler_steps(0.0, f64::INFINITY, major, minor).2 >= 1);
    }
}
