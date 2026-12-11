// SPDX-License-Identifier: GPL-3.0-only

use super::{ControlModule, FrameTime};

/// The Division choices, longest first.
pub(crate) const DIVISIONS: [&str; 7] = ["4 bars", "2 bars", "1 bar", "1/2", "1/4", "1/8", "1/16"];
/// Each division's step in beats.
const STEPS: [f64; 7] = [16.0, 8.0, 4.0, 2.0, 1.0, 0.5, 0.25];

/// Slots: division, gate width. Outputs: trigger, gate, ramp, bar; all follow the tempo clock.
#[derive(Default)]
pub struct Clock {
    last_step: Option<f64>,
    last_bar: Option<f64>,
}

impl ControlModule for Clock {
    fn process(&mut self, t: &FrameTime, values: &[f32], _inputs: &[Option<f32>], outputs: &mut [f32]) {
        let len = STEPS[values[0].round().clamp(0.0, 6.0) as usize];
        let pos = t.beats / len;
        let step = pos.floor();
        let bar = (t.beats / 4.0).floor();
        let fired = |last: Option<f64>, now: f64| if last.is_some_and(|l| l != now) { 1.0 } else { 0.0 };
        outputs[0] = fired(self.last_step, step);
        outputs[1] = if pos.fract() < f64::from(values[1]) { 1.0 } else { 0.0 };
        outputs[2] = pos.fract() as f32;
        outputs[3] = fired(self.last_bar, bar);
        self.last_step = Some(step);
        self.last_bar = Some(bar);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quarter_notes_at_120_bpm_fire_twice_a_second() {
        let mut clock = Clock::default();
        let mut t = FrameTime { dt: 1.0 / 60.0, time: 0.0, audio: None, midi: Vec::new(), osc: Vec::new(), beats: 0.0, bpm: 120.0 };
        let mut outputs = [0.0; 4];
        let (mut triggers, mut bars, mut gate) = (0, 0, 0);
        for k in 1..=240 {
            t.beats = f64::from(k) * 2.0 / 60.0;
            clock.process(&t, &[4.0, 0.5], &[], &mut outputs);
            triggers += usize::from(outputs[0] == 1.0);
            bars += usize::from(outputs[3] == 1.0);
            gate += usize::from(outputs[1] == 1.0);
        }
        assert_eq!((triggers, bars), (8, 2));
        assert!((118..=122).contains(&gate), "{gate}");
    }

    /// A division's length in beats, from its label alone: "2 bars", "1 bar", or a note value like "1/8" of a 4-beat bar.
    fn beats_of(label: &str) -> f64 {
        if let Some(bars) = label.strip_suffix(" bars").or_else(|| label.strip_suffix(" bar")) { return 4.0 * bars.parse::<f64>().unwrap(); }
        let (numerator, denominator) = label.split_once('/').unwrap();
        4.0 * numerator.parse::<f64>().unwrap() / denominator.parse::<f64>().unwrap()
    }

    #[test]
    fn every_division_fires_on_its_label_and_ramps_across_its_step() {
        for (division, label) in DIVISIONS.iter().enumerate() {
            let len = beats_of(label);
            let mut clock = Clock::default();
            let mut t = FrameTime { dt: 1.0 / 60.0, time: 0.0, audio: None, midi: Vec::new(), osc: Vec::new(), beats: 0.0, bpm: 120.0 };
            let mut outputs = [0.0; 4];
            let values = [division as f32, 0.5];
            clock.process(&t, &values, &[], &mut outputs);
            let (mut triggers, mut bars, mut gate) = (0, 0, 0);
            // 32 beats in sixteenths of a beat.
            for k in 1..=512 {
                t.beats = f64::from(k) / 16.0;
                clock.process(&t, &values, &[], &mut outputs);
                triggers += usize::from(outputs[0] == 1.0);
                bars += usize::from(outputs[3] == 1.0);
                gate += usize::from(outputs[1] == 1.0);
                assert_eq!(f64::from(outputs[2]), (t.beats / len).fract(), "{label}: ramp at beat {}", t.beats);
            }
            assert_eq!(triggers, (32.0 / len) as usize, "{label}");
            assert_eq!(bars, 8, "{label}");
            assert_eq!(gate, 256, "{label}: the gate is high for the first half of each step");
        }
    }
}
