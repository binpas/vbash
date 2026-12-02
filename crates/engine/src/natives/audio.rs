// SPDX-License-Identifier: GPL-3.0-only

//! The audio input: a cpal stream into a lock-free ring, analysed once per
//! frame, and the Audio module that turns the analysis into control values.

use std::sync::Arc;

use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};
use realfft::{RealFftPlanner, RealToComplex};

use super::{AudioLevels, ControlModule, FrameTime};

const RING: usize = 16384;
const WINDOW: usize = 2048;
pub const NO_DEVICE: &str = "No audio input device";
/// The device setting that listens to what the computer plays.
pub const SYSTEM_OUTPUT: &str = "System output";
const NO_MONITOR: &str = "Cannot listen to the system output here; choose an input";

fn device_name(device: &cpal::Device) -> String {
    device.description().map(|d| d.name().to_owned()).unwrap_or_default()
}

/// The device choices: the system output, then every input.
pub fn list_audio_inputs() -> Vec<String> {
    let host = cpal::default_host();
    let inputs = host.input_devices().map(|devices| devices.map(|d| device_name(&d)).collect::<Vec<_>>()).unwrap_or_default();
    std::iter::once(SYSTEM_OUTPUT.to_owned()).chain(inputs).collect()
}

pub struct AudioInput {
    pub device: String,
    _stream: cpal::Stream,
    samples: rtrb::Consumer<f32>,
    analyzer: Analyzer,
}

fn build<T: cpal::SizedSample + cpal::Sample>(device: &cpal::Device, config: cpal::StreamConfig, mut producer: rtrb::Producer<f32>)
    -> Result<cpal::Stream, String>
where f32: cpal::FromSample<T>
{
    let channels = usize::from(config.channels.max(1));
    device.build_input_stream(config, move |data: &[T], _: &_| {
        for frame in data.chunks(channels) {
            let sum: f32 = frame.iter().map(|s| f32::from_sample_(*s)).sum();
            let _ = producer.push(sum / channels as f32);
        }
    }, |error| eprintln!("vbash: audio input: {error}"), None).map_err(|e| e.to_string())
}

use cpal::FromSample as _;

impl AudioInput {
    /// Opens the named input device, the default one when `name` is empty, or the
    /// monitor of the default output for [`SYSTEM_OUTPUT`].
    pub fn open(name: &str) -> Result<Self, String> {
        let host = cpal::default_host();
        let find = |wanted: &str| host.input_devices().ok().and_then(|mut devices| devices.find(|d| device_name(d) == wanted));
        let device = match name {
            "" => host.default_input_device().ok_or(NO_DEVICE)?,
            // PulseAudio and PipeWire name the loopback of an output "Monitor of <output>".
            SYSTEM_OUTPUT => host.default_output_device().and_then(|sink| find(&format!("Monitor of {}", device_name(&sink))))
                .ok_or(NO_MONITOR)?,
            _ => find(name).ok_or(NO_DEVICE)?,
        };
        let supported = device.default_input_config().map_err(|e| e.to_string())?;
        let config = supported.config();
        let sample_rate = config.sample_rate as f32;
        let (producer, consumer) = rtrb::RingBuffer::new(RING);
        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => build::<f32>(&device, config, producer),
            cpal::SampleFormat::I16 => build::<i16>(&device, config, producer),
            cpal::SampleFormat::U16 => build::<u16>(&device, config, producer),
            cpal::SampleFormat::I32 => build::<i32>(&device, config, producer),
            other => Err(format!("Unsupported audio sample format {other}")),
        }?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(Self { device: name.to_owned(), _stream: stream, samples: consumer, analyzer: Analyzer::new(sample_rate) })
    }

    /// Drains the ring and analyses the newest 2048 samples.
    pub fn analyze(&mut self) -> AudioLevels {
        let available = self.samples.slots();
        if let Ok(chunk) = self.samples.read_chunk(available) {
            let (a, b) = chunk.as_slices();
            self.analyzer.push(a);
            self.analyzer.push(b);
            chunk.commit_all();
        }
        self.analyzer.analyze()
    }
}

/// The level and band analysis of the newest 2048 samples.
pub struct Analyzer {
    /// The newest samples, circular; `head` is the oldest.
    window: Vec<f32>,
    head: usize,
    fft: Arc<dyn RealToComplex<f32>>,
    input: Vec<f32>,
    spectrum: Vec<realfft::num_complex::Complex<f32>>,
    sample_rate: f32,
}

impl Analyzer {
    pub fn new(sample_rate: f32) -> Self {
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(WINDOW);
        let input = fft.make_input_vec();
        let spectrum = fft.make_output_vec();
        Self { window: vec![0.0; WINDOW], head: 0, fft, input, spectrum, sample_rate }
    }

    pub fn push(&mut self, samples: &[f32]) {
        for &s in samples {
            self.window[self.head] = s;
            self.head = (self.head + 1) % WINDOW;
        }
    }

    pub fn analyze(&mut self) -> AudioLevels {
        let rms = (self.window.iter().map(|s| s * s).sum::<f32>() / WINDOW as f32).sqrt();
        let ordered = self.window[self.head..].iter().chain(&self.window[..self.head]);
        for (k, (x, s)) in self.input.iter_mut().zip(ordered).enumerate() {
            let hann = 0.5 - 0.5 * (std::f32::consts::TAU * k as f32 / (WINDOW - 1) as f32).cos();
            *x = s * hann;
        }
        let _ = self.fft.process(&mut self.input, &mut self.spectrum);
        let bin_hz = self.sample_rate / WINDOW as f32;
        let band = |lo: f32, hi: f32| {
            let (a, b) = ((lo / bin_hz).ceil() as usize, ((hi / bin_hz).floor() as usize).min(self.spectrum.len() - 1));
            if b < a { return 0.0; }
            // A full-scale sine through the Hann window peaks at N/4.
            self.spectrum[a..=b].iter().map(|c| c.norm()).sum::<f32>() / (b - a + 1) as f32 * 4.0 / WINDOW as f32
        };
        AudioLevels { level: rms, low: band(20.0, 250.0), mid: band(250.0, 2000.0), high: band(2000.0, 8000.0) }
    }
}

/// How fast the auto-level peak falls back, in seconds.
const AUTO_LEVEL: f32 = 4.0;
/// The auto-level never scales up past this amplitude (−50 dBFS), so hiss stays low.
const FLOOR: f32 = 0.003;
/// The shortest time between beats: 240 BPM.
const BEAT_LOCKOUT: f64 = 0.25;
const BEAT_LENGTH: f64 = 0.1;

/// Slots: gain dB, release s. Outputs: level, low, mid, high, beat.
///
/// Each output is its amplitude over a peak that falls back over a few
/// seconds, so it swings 0..1 with the music at any playback volume.
#[derive(Default)]
pub struct AudioModule {
    peaks: [f32; 4],
    smooth: [f32; 4],
    /// The raw low band: its last value and its one-second mean.
    low_last: f32,
    low_mean: f32,
    last_beat: Option<f64>,
}

impl ControlModule for AudioModule {
    fn process(&mut self, t: &FrameTime, values: &[f32], _: &[Option<f32>], outputs: &mut [f32]) {
        let Some(levels) = t.audio else {
            outputs.fill(0.0);
            return;
        };
        let gain = 10_f32.powf(values[0] / 20.0);
        let fall = (-t.dt / values[1].max(0.01)).exp();
        let peak_fall = (-t.dt / AUTO_LEVEL).exp();
        let raw = [levels.level, levels.low, levels.mid, levels.high];
        for ((peak, smooth), amplitude) in self.peaks.iter_mut().zip(&mut self.smooth).zip(raw) {
            *peak = amplitude.max(*peak * peak_fall).max(FLOOR);
            let x = (amplitude / *peak * gain).clamp(0.0, 1.0);
            *smooth = if x >= *smooth { x } else { x + (*smooth - x) * fall };
        }
        // A beat is the low band rising well above its recent mean.
        let low = levels.low;
        let ready = self.last_beat.is_none_or(|beat| t.time - beat >= BEAT_LOCKOUT);
        if ready && low > self.low_last && low > 1.5 * self.low_mean && low > 0.3 * self.peaks[1] {
            self.last_beat = Some(t.time);
        }
        self.low_mean += (low - self.low_mean) * (1.0 - (-t.dt).exp());
        self.low_last = low;
        outputs[..4].copy_from_slice(&self.smooth);
        outputs[4] = if self.last_beat.is_some_and(|beat| t.time - beat < BEAT_LENGTH) { 1.0 } else { 0.0 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f32 = 48000.0;
    const FPS: f32 = 60.0;

    /// Four on the floor at 120 BPM: a 55 Hz kick every 0.5 s, hi-hats on the
    /// eighths, and a quiet 220 Hz bass note under them.
    fn music(seconds: f32) -> Vec<f32> {
        let mut noise = 0x1234_5678_u32;
        (0..(seconds * RATE) as usize).map(|n| {
            let t = n as f32 / RATE;
            let (kick_t, hat_t) = (t % 0.5, t % 0.25);
            let kick = 0.8 * (std::f32::consts::TAU * 55.0 * kick_t).sin() * (-kick_t / 0.12).exp();
            noise ^= noise << 13;
            noise ^= noise >> 17;
            noise ^= noise << 5;
            let hat = 0.15 * ((noise >> 8) as f32 / (1u32 << 23) as f32 - 1.0) * (-hat_t / 0.03).exp();
            kick + hat + 0.1 * (std::f32::consts::TAU * 220.0 * t).sin()
        }).collect()
    }

    /// The module's outputs, one row per frame.
    fn follow(samples: &[f32]) -> Vec<[f32; 5]> {
        let mut analyzer = Analyzer::new(RATE);
        let mut module = AudioModule::default();
        let values = [0.0, 0.2];
        samples.chunks((RATE / FPS) as usize).enumerate().map(|(frame, chunk)| {
            analyzer.push(chunk);
            let t = FrameTime { dt: 1.0 / FPS, time: f64::from(frame as f32 / FPS), audio: Some(analyzer.analyze()) };
            let mut out = [0.0; 5];
            module.process(&t, &values, &[], &mut out);
            out
        }).collect()
    }

    #[test]
    fn outputs_follow_the_kicks() {
        let rows = follow(&music(4.0));
        let onsets: Vec<f32> = rows.windows(2).enumerate().filter(|(_, w)| w[0][4] == 0.0 && w[1][4] == 1.0)
            .map(|(k, _)| (k + 1) as f32 / FPS).collect();
        // The kicks at 0.5 s .. 3.5 s each start one short pulse (the one at 0 starts on the first frame).
        assert_eq!(onsets.len(), 7, "{onsets:?}");
        assert!(onsets.iter().all(|t| t % 0.5 < 0.1), "{onsets:?}");
        let longest = rows.split(|r| r[4] == 0.0).map(<[_]>::len).max().unwrap();
        assert!(longest <= 7, "a beat lasted {longest} frames");
        // After the first second, low swings over most of 0..1 within every beat.
        for beat in rows[60..].chunks(30) {
            let (min, max) = beat.iter().fold((1.0f32, 0.0f32), |(lo, hi), r| (lo.min(r[1]), hi.max(r[1])));
            assert!(max > 0.9 && min < 0.4, "low only moved {min:.2}..{max:.2}");
        }
    }
}
