// SPDX-License-Identifier: GPL-3.0-only

use super::{ControlModule, FrameTime};

/// Slots: rate, shape, phase, rate amount. Outputs: out, cycle (a one-frame trigger as each cycle begins).
pub struct Lfo {
    phase: f64,
    held: f32,
    rng: u32,
}

impl Default for Lfo {
    fn default() -> Self { Self { phase: 0.0, held: 0.5, rng: 0x9e37_79b9 } }
}

impl Lfo {
    fn next_random(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        (x >> 8) as f32 / (1u32 << 24) as f32
    }
}

impl ControlModule for Lfo {
    fn process(&mut self, t: &FrameTime, values: &[f32], inputs: &[Option<f32>], outputs: &mut [f32]) {
        let (min, max) = (0.01, 20.0);
        let cv = inputs.first().copied().flatten().unwrap_or(0.0);
        let rate = (values[0] + values[3] * cv * (max - min)).clamp(min, max);
        let next = self.phase + f64::from(rate * t.dt);
        if next.floor() != self.phase.floor() { self.held = self.next_random(); }
        // A cycle begins where the shown wave (phase plus the Phase knob) wraps.
        let offset = f64::from(values[2]);
        outputs[1] = if (next + offset).floor() != (self.phase + offset).floor() { 1.0 } else { 0.0 };
        self.phase = next.rem_euclid(1.0);
        let x = (self.phase as f32 + values[2]).fract();
        outputs[0] = match values[1].round() as i32 {
            0 => 0.5 - 0.5 * (std::f32::consts::TAU * x).cos(),
            1 => 1.0 - (2.0 * x - 1.0).abs(),
            2 => x,
            3 => if x < 0.5 { 1.0 } else { 0.0 },
            _ => self.held,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycle_fires_once_per_cycle() {
        let mut lfo = Lfo::default();
        let t = FrameTime { dt: 1.0 / 60.0, time: 0.0, audio: None, midi: Vec::new(), osc: Vec::new(), beats: 0.0, bpm: 120.0 };
        let mut outputs = [0.0; 2];
        // 2 Hz, saw, phase 0.25: four seconds hold eight cycles.
        let triggers = (0..240).filter(|_| {
            lfo.process(&t, &[2.0, 2.0, 0.25, 0.0], &[None], &mut outputs);
            outputs[1] == 1.0
        }).count();
        assert_eq!(triggers, 8);
    }
}
