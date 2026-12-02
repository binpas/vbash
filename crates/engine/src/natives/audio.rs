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

fn device_name(device: &cpal::Device) -> String {
    device.description().map(|d| d.name().to_owned()).unwrap_or_default()
}

pub fn list_audio_inputs() -> Vec<String> {
    let host = cpal::default_host();
    host.input_devices().map(|devices| devices.map(|d| device_name(&d)).collect()).unwrap_or_default()
}

pub struct AudioInput {
    pub device: String,
    _stream: cpal::Stream,
    samples: rtrb::Consumer<f32>,
    /// The newest samples, circular; `head` is the oldest.
    window: Vec<f32>,
    head: usize,
    fft: Arc<dyn RealToComplex<f32>>,
    input: Vec<f32>,
    spectrum: Vec<realfft::num_complex::Complex<f32>>,
    sample_rate: f32,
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
    /// Opens the named input device, or the default one when `name` is empty.
    pub fn open(name: &str) -> Result<Self, String> {
        let host = cpal::default_host();
        let device = if name.is_empty() {
            host.default_input_device()
        } else {
            host.input_devices().ok().and_then(|mut devices| devices.find(|d| device_name(d) == name))
        }.ok_or(NO_DEVICE)?;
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
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(WINDOW);
        let input = fft.make_input_vec();
        let spectrum = fft.make_output_vec();
        Ok(Self { device: name.to_owned(), _stream: stream, samples: consumer, window: vec![0.0; WINDOW], head: 0, fft, input,
            spectrum, sample_rate })
    }

    /// Drains the ring and analyses the newest 2048 samples.
    pub fn analyze(&mut self) -> AudioLevels {
        let available = self.samples.slots();
        if let Ok(chunk) = self.samples.read_chunk(available) {
            let (a, b) = chunk.as_slices();
            for &s in a.iter().chain(b) {
                self.window[self.head] = s;
                self.head = (self.head + 1) % WINDOW;
            }
            chunk.commit_all();
        }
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
        let db = |x: f32| 20.0 * x.max(1e-6).log10();
        AudioLevels { level: db(rms), low: db(band(20.0, 250.0)), mid: db(band(250.0, 2000.0)), high: db(band(2000.0, 8000.0)) }
    }
}

/// Slots: gain dB, release s. Outputs: level, low, mid, high, beat.
#[derive(Default)]
pub struct AudioModule {
    smooth: [f32; 4],
    low_mean: f32,
    beat_until: f64,
}

impl ControlModule for AudioModule {
    fn process(&mut self, t: &FrameTime, values: &[f32], _: &[Option<f32>], outputs: &mut [f32]) {
        let Some(levels) = t.audio else {
            outputs.fill(0.0);
            return;
        };
        let (gain, release) = (values[0], values[1].max(0.01));
        let fall = (-t.dt / release).exp();
        for (smooth, db) in self.smooth.iter_mut().zip([levels.level, levels.low, levels.mid, levels.high]) {
            let x = ((db + gain + 60.0) / 60.0).clamp(0.0, 1.0);
            *smooth = if x >= *smooth { x } else { x + (*smooth - x) * fall };
        }
        let low = self.smooth[1];
        if low > 1.5 * self.low_mean && low > 0.1 { self.beat_until = t.time + 0.1; }
        self.low_mean += (low - self.low_mean) * (1.0 - (-t.dt).exp());
        outputs[..4].copy_from_slice(&self.smooth);
        outputs[4] = if t.time < self.beat_until { 1.0 } else { 0.0 };
    }
}
