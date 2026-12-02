// SPDX-License-Identifier: GPL-3.0-only

use super::{ControlModule, FrameTime};

/// Slots: rate, shape, phase, rate amount.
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
