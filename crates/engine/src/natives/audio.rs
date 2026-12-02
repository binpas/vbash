// SPDX-License-Identifier: GPL-3.0-only

//! The audio input: a cpal stream into a lock-free ring, or the sound of a
//! playing Movie module, analysed once per frame, and the Audio module that
//! turns the analysis into control values.
//!
//! Each stream lives on its own thread: starting a PulseAudio capture blocks
//! for about two seconds, which must not stall the picture.

use std::{
    sync::{atomic::{AtomicU64, Ordering}, mpsc, Arc, Mutex},
    time::{Duration, Instant},
};

use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};
use realfft::{RealFftPlanner, RealToComplex};

use super::{AudioLevels, ControlModule, FrameTime};

/// Stereo frames the ring holds: about a third of a second.
const RING: usize = 16384;
const WINDOW: usize = 2048;
pub const NO_DEVICE: &str = "No audio input device";
/// The device setting that listens to what the computer plays.
pub const SYSTEM_OUTPUT: &str = "System output";
const NO_MONITOR: &str = "Cannot listen to the system output here; choose an input";
/// The device setting that listens to the sound of a playing Movie module.
pub const MOVIE: &str = "Movie";
/// The rate Movie modules deliver their sound at.
pub const MOVIE_RATE: u32 = 48000;
/// Without movie sound for this long, the input hears silence, so levels fall instead of freezing.
const MOVIE_GAP: Duration = Duration::from_millis(100);

fn device_name(device: &cpal::Device) -> String {
    device.description().map(|d| d.name().to_owned()).unwrap_or_default()
}

/// The device choices: the system output, a movie's sound, then every input.
pub fn list_audio_inputs() -> Vec<String> {
    let host = cpal::default_host();
    let inputs = host.input_devices().map(|devices| devices.map(|d| device_name(&d)).collect::<Vec<_>>()).unwrap_or_default();
    [SYSTEM_OUTPUT.to_owned(), MOVIE.to_owned()].into_iter().chain(inputs).collect()
}

/// Where Movie modules send their sound while the audio input is [`MOVIE`]. The first movie to send
/// owns it until it is released, so two soundtracks never mix.
#[derive(Clone, Default)]
pub struct MovieAudio(Arc<Mutex<MovieTap>>);

#[derive(Default)]
struct MovieTap {
    producer: Option<rtrb::Producer<[f32; 2]>>,
    owner: Option<u64>,
}

impl MovieAudio {
    /// A new id for a movie that sends sound.
    pub fn next_id() -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    /// Sends interleaved stereo samples at [`MOVIE_RATE`] from movie `id`; another movie's sound is dropped
    /// until that one is released. Without a [`MOVIE`] input listening, nothing happens.
    pub fn send(&self, id: u64, mut samples: impl Iterator<Item = f32>) {
        let Ok(mut tap) = self.0.lock() else { return };
        if *tap.owner.get_or_insert(id) != id { return; }
        let Some(producer) = &mut tap.producer else { return };
        while let (Some(left), Some(right)) = (samples.next(), samples.next()) { let _ = producer.push([left, right]); }
    }

    /// The movie stopped sending: another one may take over.
    pub fn release(&self, id: u64) {
        if let Ok(mut tap) = self.0.lock() { if tap.owner == Some(id) { tap.owner = None; } }
    }

    fn connect(&self) -> rtrb::Consumer<[f32; 2]> {
        let (producer, consumer) = rtrb::RingBuffer::new(RING);
        if let Ok(mut tap) = self.0.lock() { tap.producer = Some(producer); }
        consumer
    }
}

/// Keeps a [`MOVIE`] input connected; dropping it stops the movies' sound from queueing.
struct MovieListener(MovieAudio);

impl Drop for MovieListener {
    fn drop(&mut self) {
        if let Ok(mut tap) = self.0.0.lock() { tap.producer = None; }
    }
}

/// A started audio input. Dropping it stops its stream.
pub struct AudioInput {
    pub device: String,
    pub sample_rate: u32,
    /// Left and right of each frame; mono inputs repeat the one channel.
    frames: rtrb::Consumer<[f32; 2]>,
    analyzer: Analyzer,
    /// The newest stereo frames for shaders, circular; `wave_head` is the oldest.
    wave: Vec<[f32; 2]>,
    wave_head: usize,
    /// For movie sound: when samples last arrived, so pauses read as silence.
    last_data: Option<Instant>,
    /// Keeps the stream (or the movie connection) alive.
    _keep: Box<dyn Send>,
}

/// What the stream thread hands over once the stream runs.
pub struct Started {
    sample_rate: u32,
    frames: rtrb::Consumer<[f32; 2]>,
    stop: mpsc::Sender<()>,
}

/// The input of the Audio modules: starting, running, or failed.
pub enum AudioSource {
    Opening { device: String, started: mpsc::Receiver<Result<Started, String>> },
    Open(AudioInput),
    Failed { device: String, error: String },
}

fn build<T: cpal::SizedSample + cpal::Sample>(device: &cpal::Device, config: cpal::StreamConfig, mut producer: rtrb::Producer<[f32; 2]>)
    -> Result<cpal::Stream, String>
where f32: cpal::FromSample<T>
{
    let channels = usize::from(config.channels.max(1));
    device.build_input_stream(config, move |data: &[T], _: &_| {
        for frame in data.chunks(channels) {
            let left = f32::from_sample_(frame[0]);
            let right = frame.get(1).map_or(left, |s| f32::from_sample_(*s));
            let _ = producer.push([left, right]);
        }
    }, |error| eprintln!("vbash: audio input: {error}"), None).map_err(|e| e.to_string())
}

use cpal::FromSample as _;

/// Opens the named input device, the default one when `name` is empty, or the
/// monitor of the default output for [`SYSTEM_OUTPUT`], and starts it.
fn start(name: &str) -> Result<(cpal::Stream, u32, rtrb::Consumer<[f32; 2]>), String> {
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
    let sample_rate = config.sample_rate;
    let (producer, consumer) = rtrb::RingBuffer::new(RING);
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => build::<f32>(&device, config, producer),
        cpal::SampleFormat::I16 => build::<i16>(&device, config, producer),
        cpal::SampleFormat::U16 => build::<u16>(&device, config, producer),
        cpal::SampleFormat::I32 => build::<i32>(&device, config, producer),
        other => Err(format!("Unsupported audio sample format {other}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, sample_rate, consumer))
}

impl AudioSource {
    /// Starts opening `device` on its own thread; [`MOVIE`] listens to `movie` at once.
    pub fn open(device: &str, movie: &MovieAudio) -> Self {
        if device == MOVIE {
            return Self::Open(AudioInput::new(device.to_owned(), MOVIE_RATE, movie.connect(), Some(Instant::now()),
                Box::new(MovieListener(movie.clone()))));
        }
        let (sender, started) = mpsc::channel();
        let name = device.to_owned();
        let spawned = std::thread::Builder::new().name("vbash-audio".into()).spawn(move || {
            let (stop, stopped) = mpsc::channel::<()>();
            match start(&name) {
                Ok((stream, sample_rate, frames)) => {
                    // Keep the stream until the input drops its end of `stop`.
                    if sender.send(Ok(Started { sample_rate, frames, stop })).is_ok() { let _ = stopped.recv(); }
                    drop(stream);
                }
                Err(error) => { let _ = sender.send(Err(error)); }
            }
        });
        match spawned {
            Ok(_) => Self::Opening { device: device.to_owned(), started },
            Err(error) => Self::Failed { device: device.to_owned(), error: error.to_string() },
        }
    }

    pub fn device(&self) -> &str {
        match self { Self::Opening { device, .. } | Self::Failed { device, .. } => device, Self::Open(input) => &input.device }
    }

    /// Takes the stream once it has started.
    pub fn poll(&mut self) {
        let Self::Opening { device, started } = self else { return };
        let result = match started.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("The audio thread stopped".into()),
        };
        let device = std::mem::take(device);
        *self = match result {
            Ok(Started { sample_rate, frames, stop }) => Self::Open(AudioInput::new(device, sample_rate, frames, None, Box::new(stop))),
            Err(error) => Self::Failed { device, error },
        };
    }

    /// Blocks until the input has started or failed.
    pub fn wait(mut self) -> Result<AudioInput, String> {
        while matches!(self, Self::Opening { .. }) {
            std::thread::sleep(std::time::Duration::from_millis(10));
            self.poll();
        }
        match self {
            Self::Open(input) => Ok(input),
            Self::Failed { error, .. } => Err(error),
            Self::Opening { .. } => Err("The audio input is still starting".into()),
        }
    }

    pub fn input(&mut self) -> Option<&mut AudioInput> {
        match self { Self::Open(input) => Some(input), _ => None }
    }

    pub fn error(&self) -> Option<&str> {
        match self { Self::Failed { error, .. } => Some(error), _ => None }
    }
}

/// How many stereo frames the waveform keeps for shaders.
pub const WAVE: usize = 1024;
/// Log-spaced spectrum bins for shaders, 20 Hz to 20 kHz.
pub const SPECTRUM: usize = 1024;

impl AudioInput {
    fn new(device: String, sample_rate: u32, frames: rtrb::Consumer<[f32; 2]>, last_data: Option<Instant>, keep: Box<dyn Send>) -> Self {
        Self { device, sample_rate, frames, analyzer: Analyzer::new(sample_rate as f32), wave: vec![[0.0; 2]; WAVE], wave_head: 0,
            last_data, _keep: keep }
    }

    /// Drains the ring and analyses the newest 2048 samples. With `record`,
    /// the drained frames are appended to it as interleaved stereo.
    pub fn analyze(&mut self, mut record: Option<&mut Vec<f32>>) -> AudioLevels {
        let available = self.frames.slots();
        let mut take = |left: f32, right: f32| {
            self.analyzer.push_sample(0.5 * (left + right));
            self.wave[self.wave_head] = [left, right];
            self.wave_head = (self.wave_head + 1) % WAVE;
            if let Some(record) = record.as_deref_mut() { record.extend([left, right]); }
        };
        if let Ok(chunk) = self.frames.read_chunk(available) {
            let (a, b) = chunk.as_slices();
            for &[left, right] in a.iter().chain(b) { take(left, right); }
            chunk.commit_all();
        }
        // A paused, ended or removed movie sends nothing: after a short gap, hear a frame of silence.
        if let Some(last) = &mut self.last_data {
            let now = Instant::now();
            if available > 0 {
                *last = now;
            } else if now.duration_since(*last) > MOVIE_GAP {
                for _ in 0..self.sample_rate / 60 { take(0.0, 0.0); }
            }
        }
        self.analyzer.analyze()
    }

    /// The newest stereo frames, oldest first, and the log spectrum of the last analysis.
    pub fn shader_data(&self, wave: &mut [[f32; 2]], spectrum: &mut [f32]) {
        for (out, frame) in wave.iter_mut().zip(self.wave[self.wave_head..].iter().chain(&self.wave[..self.wave_head])) { *out = *frame; }
        self.analyzer.log_spectrum(spectrum);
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

    pub fn push_sample(&mut self, sample: f32) {
        self.window[self.head] = sample;
        self.head = (self.head + 1) % WINDOW;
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
        let edge = |k: usize| BAND_LOW * (BAND_HIGH / BAND_LOW).powf(k as f32 / BANDS as f32);
        let bands = std::array::from_fn(|k| band(edge(k), edge(k + 1)));
        AudioLevels { level: rms, low: band(20.0, 250.0), mid: band(250.0, 2000.0), high: band(2000.0, 8000.0), bands }
    }

    /// The magnitude of the last analysis at log-spaced frequencies from 20 Hz to 20 kHz.
    pub fn log_spectrum(&self, out: &mut [f32]) {
        let bin_hz = self.sample_rate / WINDOW as f32;
        let last = (self.spectrum.len() - 1) as f32;
        let steps = (out.len().max(2) - 1) as f32;
        for (i, value) in out.iter_mut().enumerate() {
            let k = (20.0 * 1000_f32.powf(i as f32 / steps) / bin_hz).min(last);
            let (a, t) = (k.floor() as usize, k.fract());
            let b = (a + 1).min(self.spectrum.len() - 1);
            *value = (self.spectrum[a].norm() * (1.0 - t) + self.spectrum[b].norm() * t) * 4.0 / WINDOW as f32;
        }
    }
}

/// The Spectrum module's bands: nine log-spaced bands from 40 Hz to 16 kHz.
pub const BANDS: usize = 9;
const BAND_LOW: f32 = 40.0;
const BAND_HIGH: f32 = 16000.0;

/// Below this (−70 dBFS) the followers read 0 and keep their range.
const GATE_DB: f32 = -70.0;
/// The narrowest range the followers stretch over 0..1: narrow enough that kicks over a sustained
/// bass still swing, wide enough that steady sound does not flicker.
const MIN_RANGE_DB: f32 = 9.0;
/// How fast the top of a follower's range falls and its bottom rises: after a loud passage, quieter
/// music swings 0..1 again within a couple of seconds, and sustained sound still pulses.
const ADAPT_DB_PER_S: f32 = 9.0;
/// The shortest time between beats: 240 BPM.
const BEAT_LOCKOUT: f64 = 0.25;
const BEAT_LENGTH: f64 = 0.1;
/// Frames a beat's rise may take: the 43 ms analysis window spreads a kick over about three.
const RISE_FRAMES: usize = 3;

/// Auto-ranging envelope followers. Each channel is measured in dB against a range whose top
/// follows the loudest recent sound and whose bottom follows the quietest, so it swings 0..1
/// with the music at any playback volume, like a visualizer.
#[derive(Clone, Copy)]
pub struct Follower<const N: usize> {
    ceiling: [f32; N],
    floor: [f32; N],
    /// This frame's position in the range, before smoothing.
    raw: [f32; N],
    smooth: [f32; N],
}

impl<const N: usize> Default for Follower<N> {
    fn default() -> Self { Self { ceiling: [f32::NEG_INFINITY; N], floor: [f32::NEG_INFINITY; N], raw: [0.0; N], smooth: [0.0; N] } }
}

impl<const N: usize> Follower<N> {
    /// One frame of amplitudes: `gains_db` lift each channel within its range; instant attack, release over `release` seconds.
    pub fn step(&mut self, amplitudes: [f32; N], gains_db: [f32; N], release: f32, dt: f32) -> [f32; N] {
        let fall = (-dt / release.max(0.01)).exp();
        let adapt = ADAPT_DB_PER_S * dt;
        for k in 0..N {
            let db = 20.0 * amplitudes[k].max(1e-9).log10();
            let x = if db < GATE_DB {
                0.0
            } else {
                // The range spans the loudest and quietest recent sound; when they are close, it widens
                // around their middle, so steady sound sits near 0.5 and moves both ways.
                let ceiling = if self.ceiling[k].is_finite() { db.max(self.ceiling[k] - adapt) } else { db };
                let floor = if self.floor[k].is_finite() { db.min(self.floor[k] + adapt) } else { db };
                (self.ceiling[k], self.floor[k]) = (ceiling, floor);
                let middle = (ceiling + floor) / 2.0;
                let (top, bottom) = (ceiling.max(middle + MIN_RANGE_DB / 2.0), floor.min(middle - MIN_RANGE_DB / 2.0));
                ((db + gains_db[k] - bottom) / (top - bottom)).clamp(0.0, 1.0)
            };
            self.raw[k] = x;
            self.smooth[k] = if x >= self.smooth[k] { x } else { x + (self.smooth[k] - x) * fall };
        }
        self.smooth
    }

    /// A channel's position in its range this frame, before smoothing.
    pub fn raw(&self, channel: usize) -> f32 { self.raw[channel] }
}

/// Beats: the auto-ranged low band jumping up within a few frames.
#[derive(Default)]
pub struct Beat {
    /// The low band over the last frames, newest last.
    recent: [f32; RISE_FRAMES],
    last: Option<f64>,
    count: u32,
}

impl Beat {
    /// `low` is the low band's position in its range (0..1); `sensitivity` 0..1 lowers the jump a beat needs.
    pub fn step(&mut self, low: f32, sensitivity: f32, time: f64) {
        let ready = self.last.is_none_or(|beat| time - beat >= BEAT_LOCKOUT);
        let rise = low - self.recent.iter().copied().fold(f32::INFINITY, f32::min);
        let needed = 0.55 - 0.4 * sensitivity.clamp(0.0, 1.0);
        if ready && low > 0.5 && rise > needed {
            self.last = Some(time);
            self.count = self.count.wrapping_add(1);
        }
        self.recent.rotate_left(1);
        self.recent[RISE_FRAMES - 1] = low;
    }

    pub fn on(&self, time: f64) -> bool { self.last.is_some_and(|beat| time - beat < BEAT_LENGTH) }

    pub fn count(&self) -> u32 { self.count }

    /// Seconds since the last beat; large before the first.
    pub fn since(&self, time: f64) -> f32 { self.last.map_or(1e6, |beat| (time - beat) as f32) }
}

/// Slots: gain dB, release s, level/low/mid/high trims in dB, beat sensitivity, pulse fade s.
/// Outputs: level, low, mid, high, beat, pulse.
#[derive(Default)]
pub struct AudioModule {
    follower: Follower<4>,
    beat: Beat,
}

impl ControlModule for AudioModule {
    fn process(&mut self, t: &FrameTime, values: &[f32], _: &[Option<f32>], outputs: &mut [f32]) {
        let Some(levels) = t.audio else {
            outputs.fill(0.0);
            return;
        };
        let gain = values[0];
        let gains = [values[2], values[3], values[4], values[5]].map(|trim| gain + trim);
        let smooth = self.follower.step([levels.level, levels.low, levels.mid, levels.high], gains, values[1], t.dt);
        self.beat.step(self.follower.raw(1), values[6], t.time);
        outputs[..4].copy_from_slice(&smooth);
        outputs[4] = if self.beat.on(t.time) { 1.0 } else { 0.0 };
        // A punch on every beat that fades over its own time.
        outputs[5] = (-self.beat.since(t.time) / values[7].max(0.01)).exp();
    }
}

/// Slots: gain dB, release s. Outputs: nine bands from 40 Hz to 16 kHz.
#[derive(Default)]
pub struct SpectrumModule {
    follower: Follower<BANDS>,
}

impl ControlModule for SpectrumModule {
    fn process(&mut self, t: &FrameTime, values: &[f32], _: &[Option<f32>], outputs: &mut [f32]) {
        let Some(levels) = t.audio else {
            outputs.fill(0.0);
            return;
        };
        let bands = self.follower.step(levels.bands, [values[0]; BANDS], values[1], t.dt);
        outputs[..BANDS].copy_from_slice(&bands);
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

    /// The defaults: gain, release, the four trims, sensitivity, pulse fade.
    const DEFAULTS: [f32; 8] = [0.0, 0.2, 0.0, 0.0, 0.0, 0.0, 0.5, 0.2];

    /// The module's outputs with its defaults, one row per frame.
    fn follow(samples: &[f32]) -> Vec<[f32; 6]> { follow_with(samples, DEFAULTS) }

    fn follow_with(samples: &[f32], values: [f32; 8]) -> Vec<[f32; 6]> {
        let mut analyzer = Analyzer::new(RATE);
        let mut module = AudioModule::default();
        samples.chunks((RATE / FPS) as usize).enumerate().map(|(frame, chunk)| {
            for &sample in chunk { analyzer.push_sample(sample); }
            let t = FrameTime { dt: 1.0 / FPS, time: f64::from(frame as f32 / FPS), audio: Some(analyzer.analyze()), midi: Vec::new(),
                osc: Vec::new() };
            let mut out = [0.0; 6];
            module.process(&t, &values, &[], &mut out);
            out
        }).collect()
    }

    #[test]
    fn trims_tune_only_their_own_output() {
        let samples = music(3.0);
        let mean = |rows: &[[f32; 6]], k: usize| rows[60..].iter().map(|r| r[k]).sum::<f32>() / (rows.len() - 60) as f32;
        let plain = follow(&samples);
        let mut values = DEFAULTS;
        values[5] = -12.0;
        values[7] = 0.05;
        let tuned = follow_with(&samples, values);
        assert!(mean(&tuned, 3) < mean(&plain, 3) - 0.2, "high {} vs {}", mean(&tuned, 3), mean(&plain, 3));
        assert!(mean(&tuned, 5) < mean(&plain, 5) / 2.0, "pulse {} vs {}", mean(&tuned, 5), mean(&plain, 5));
        for k in [0, 1, 2, 4] { assert_eq!(mean(&tuned, k), mean(&plain, k), "output {k} moved"); }
    }

    /// Beat onsets in seconds.
    fn onsets(rows: &[[f32; 6]]) -> Vec<f32> {
        rows.windows(2).enumerate().filter(|(_, w)| w[0][4] == 0.0 && w[1][4] == 1.0).map(|(k, _)| (k + 1) as f32 / FPS).collect()
    }

    /// Asserts that low swings over most of 0..1 within every half-second beat of `rows`.
    fn low_swings(rows: &[[f32; 6]]) {
        for beat in rows.chunks(30) {
            let (min, max) = beat.iter().fold((1.0f32, 0.0f32), |(lo, hi), r| (lo.min(r[1]), hi.max(r[1])));
            assert!(max > 0.9 && min < 0.4, "low only moved {min:.2}..{max:.2}");
        }
    }

    #[test]
    fn outputs_follow_the_kicks() {
        let rows = follow(&music(4.0));
        let onsets = onsets(&rows);
        // The kicks at 0 s .. 3.5 s each start one short pulse.
        assert_eq!(onsets.len(), 8, "{onsets:?}");
        assert!(onsets.iter().all(|t| t % 0.5 < 0.1), "{onsets:?}");
        let longest = rows.split(|r| r[4] == 0.0).map(<[_]>::len).max().unwrap();
        assert!(longest <= 7, "a beat lasted {longest} frames");
        low_swings(&rows[60..]);
        // The pulse jumps to 1 on each beat and has mostly faded before the next.
        for (k, row) in rows.iter().enumerate().skip(30) {
            if row[4] == 1.0 && rows[k - 1][4] == 0.0 { assert!(row[5] > 0.95, "pulse {}", row[5]); }
        }
        assert!(rows[60..].iter().any(|r| r[5] < 0.2));
    }

    #[test]
    fn quiet_music_after_a_loud_passage_still_swings_and_beats() {
        let mut samples = music(3.0);
        samples.extend(music(4.0).iter().map(|s| s * 0.2));
        let rows = follow(&samples);
        // Two seconds into the passage 14 dB quieter, low swings fully and every kick beats again.
        low_swings(&rows[(5.0 * FPS) as usize..]);
        // The kicks from 4.5 s on (1.5 s after the drop) each beat, on time.
        let late: Vec<f32> = onsets(&rows).into_iter().filter(|t| *t > 4.4).collect();
        assert!(late.len() == 5 && late.iter().all(|t| (t - 3.0) % 0.5 < 0.1), "{late:?}");
    }

    #[test]
    fn kicks_over_a_sustained_sub_bass_still_beat() {
        let samples: Vec<f32> = music(4.0).iter().enumerate()
            .map(|(n, s)| 0.7 * s + 0.35 * (std::f32::consts::TAU * 40.0 * n as f32 / RATE).sin()).collect();
        let onsets = onsets(&follow(&samples));
        assert!(onsets.len() >= 6 && onsets.iter().all(|t| t % 0.5 < 0.1), "{onsets:?}");
    }

    fn sine(hz: f32, samples: usize) -> Analyzer {
        let mut analyzer = Analyzer::new(RATE);
        for n in 0..samples { analyzer.push_sample(0.8 * (std::f32::consts::TAU * hz * n as f32 / RATE).sin()); }
        analyzer
    }

    #[test]
    fn bands_and_log_spectrum_find_the_tone() {
        let levels = sine(100.0, 4096).analyze();
        let loudest = (0..BANDS).max_by(|&a, &b| levels.bands[a].total_cmp(&levels.bands[b])).unwrap();
        assert_eq!(loudest, 1, "{:?}", levels.bands);
        let mut analyzer = sine(1000.0, 4096);
        analyzer.analyze();
        let mut spectrum = vec![0.0; SPECTRUM];
        analyzer.log_spectrum(&mut spectrum);
        let peak = (0..SPECTRUM).max_by(|&a, &b| spectrum[a].total_cmp(&spectrum[b])).unwrap();
        let hz = 20.0 * 1000_f32.powf(peak as f32 / (SPECTRUM - 1) as f32);
        assert!((hz - 1000.0).abs() < 50.0, "peak at {hz} Hz");
    }

    /// The loudest of the nine bands.
    fn loudest(levels: &AudioLevels) -> usize { (0..BANDS).max_by(|&a, &b| levels.bands[a].total_cmp(&levels.bands[b])).unwrap() }

    #[test]
    fn movie_sound_comes_from_one_movie_at_a_time_and_falls_silent() {
        let hub = MovieAudio::default();
        let tone = |hz: f32| (0..4096).flat_map(move |n| {
            let s = 0.8 * (std::f32::consts::TAU * hz * n as f32 / MOVIE_RATE as f32).sin();
            [s, s]
        });
        let (first, second) = (MovieAudio::next_id(), MovieAudio::next_id());
        // Sound sent before anyone listens is dropped, but the first movie already owns the input.
        hub.send(first, tone(1000.0));
        let mut input = AudioSource::open(MOVIE, &hub).wait().unwrap();
        hub.send(first, tone(100.0));
        hub.send(second, tone(1000.0));
        assert_eq!(loudest(&input.analyze(None)), 1);
        // Once the first movie is gone, the second one is heard.
        hub.release(first);
        hub.send(second, tone(1000.0));
        assert_eq!(loudest(&input.analyze(None)), 4);
        // Without sound for a moment (a paused movie), the input hears silence.
        std::thread::sleep(MOVIE_GAP + Duration::from_millis(20));
        let mut levels = input.analyze(None);
        for _ in 0..3 { levels = input.analyze(None); }
        assert!(levels.level < 1e-4, "{levels:?}");
    }
}
