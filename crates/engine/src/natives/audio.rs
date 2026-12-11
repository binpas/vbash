// SPDX-License-Identifier: GPL-3.0-only

//! The audio input: a cpal stream into a lock-free ring, or the patch's own
//! sound (the main Output module's audio jack), analysed once per frame; the
//! speakers that play the patch's sound; and the Audio and Spectrum modules
//! that turn the analysis into control values.
//!
//! Each stream lives on its own thread: starting a PulseAudio stream blocks
//! for about two seconds, which must not stall the picture.

use std::sync::{atomic::{AtomicBool, AtomicU8, Ordering}, mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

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
/// The device setting that hears the patch itself: the main Output module's audio jack, which then also plays
/// through the speakers.
pub const OUTPUT: &str = "Output";
/// The rate of the patch's sound: file playback, the Audio Mixer and the Output's audio jack.
pub const RATE: u32 = 48000;
/// Queue enough to bridge a render frame, but don't accumulate old patch audio.
const SPEAKER_PRIME: usize = RATE as usize * 30 / 1000;
const SPEAKER_MAX_QUEUED: usize = RATE as usize / 20;
/// How long a lost or failed audio stream waits before it is opened again.
const RETRY_BACKOFF: Duration = Duration::from_secs(2);
const INPUT_LOST: &str = "The audio input stopped";

fn device_name(device: &cpal::Device) -> String {
    device.description().map(|d| d.name().to_owned()).unwrap_or_default()
}

/// The device choices: the system output, the patch's own sound, then every input.
pub fn list_audio_inputs() -> Vec<String> {
    let host = cpal::default_host();
    let inputs = host.input_devices().map(|devices| devices.map(|d| device_name(&d)).collect::<Vec<_>>()).unwrap_or_default();
    [SYSTEM_OUTPUT.to_owned(), OUTPUT.to_owned()].into_iter().chain(inputs).collect()
}

/// What the [`OUTPUT`] input and the engine share: the connected listener's producer, and which listener it is.
#[derive(Default)]
struct Link {
    generation: u64,
    producer: Option<rtrb::Producer<[f32; 2]>>,
}

/// The patch's sound for the [`OUTPUT`] input: the engine sends the main Output module's audio each frame.
#[derive(Clone, Default)]
pub struct OutputSound(Arc<Mutex<Link>>);

impl OutputSound {
    /// Sends a block of the patch's sound at [`RATE`]; without an [`OUTPUT`] input listening, nothing happens.
    pub fn send(&self, frames: &[[f32; 2]]) {
        let mut link = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let Some(producer) = link.producer.as_mut() else { return };
        for frame in frames { if producer.push(*frame).is_err() { break; } }
    }

    /// Connects a listener in place of any earlier one; the generation tells its [`OutputListener`] which one it is.
    fn connect(&self) -> (rtrb::Consumer<[f32; 2]>, u64) {
        let (producer, consumer) = rtrb::RingBuffer::new(RING);
        let mut link = self.0.lock().unwrap_or_else(|e| e.into_inner());
        link.generation += 1;
        link.producer = Some(producer);
        (consumer, link.generation)
    }
}

/// Keeps an [`OUTPUT`] input connected; dropping it stops the patch's sound from queueing, unless a newer listener has connected.
struct OutputListener {
    sound: OutputSound,
    generation: u64,
}

impl Drop for OutputListener {
    fn drop(&mut self) {
        let mut link = self.sound.0.lock().unwrap_or_else(|e| e.into_inner());
        if link.generation == self.generation { link.producer = None; }
    }
}

/// The speaker's phases: opening, playing, never opened, or broken after it started.
const STARTING: u8 = 0;
const RUNNING: u8 = 1;
const FAILED: u8 = 2;
const LOST: u8 = 3;

/// The speaker's phase and, once it has stopped, why; shared with its thread and its stream's callbacks.
#[derive(Default)]
struct SpeakerState {
    phase: AtomicU8,
    error: Mutex<String>,
}

impl SpeakerState {
    /// Records why the speaker stopped, then moves it to `phase`, [`FAILED`] or [`LOST`].
    fn stop(&self, phase: u8, error: String) {
        if let Ok(mut slot) = self.error.lock() { *slot = error; }
        self.phase.store(phase, Ordering::Release);
    }
}

/// Whether a stream error ends the stream; an underrun, a followed default device or a refused real-time priority do not.
fn is_fatal(error: &cpal::Error) -> bool {
    !matches!(error.kind(), cpal::ErrorKind::Xrun | cpal::ErrorKind::DeviceChanged | cpal::ErrorKind::RealtimeDenied)
}

/// The patch's sound on the default output device, while the audio input is [`OUTPUT`].
pub struct Speaker {
    frames: rtrb::Producer<[f32; 2]>,
    state: Arc<SpeakerState>,
    /// Why the stream this one replaces stopped, shown until the new one runs.
    previous_error: Option<String>,
    /// When [`Speaker::play`] first found the speaker stopped.
    stopped_at: Option<Instant>,
    _stop: mpsc::Sender<()>,
}

impl Speaker {
    /// Starts the default output device on its own thread; until it runs, or if it fails, the sound is dropped.
    pub fn start() -> Self {
        let (producer, consumer) = rtrb::RingBuffer::new(RATE as usize / 4);
        let state = Arc::new(SpeakerState::default());
        let thread_state = state.clone();
        let (stop, stopped) = mpsc::channel::<()>();
        let spawned = std::thread::Builder::new().name("vbash-speaker".into()).spawn(move || match play(consumer, thread_state.clone()) {
            // Keep the stream until the speaker drops its end of `stop`.
            Ok(stream) => { let _ = stopped.recv(); drop(stream); }
            Err(error) => thread_state.stop(FAILED, error),
        });
        if let Err(error) = spawned { state.stop(FAILED, error.to_string()); }
        Self { frames: producer, state, previous_error: None, stopped_at: None, _stop: stop }
    }

    /// Queues a block of the patch's sound at [`RATE`]. A speaker that failed or was lost drops the sound and opens the
    /// device again after [`RETRY_BACKOFF`].
    pub fn play(&mut self, frames: &[[f32; 2]]) {
        match self.state.phase.load(Ordering::Acquire) {
            // Stream creation can take seconds. Start buffering only when the device starts pulling.
            STARTING => {}
            RUNNING => for frame in frames { if self.frames.push(*frame).is_err() { break; } },
            _ => self.retry(),
        }
    }

    /// Why the speaker is not playing: it could not open, or it was lost; kept while the next attempt starts.
    pub fn error(&self) -> Option<String> {
        match self.state.phase.load(Ordering::Acquire) {
            FAILED | LOST => self.state.error.lock().ok().map(|error| error.clone()),
            STARTING => self.previous_error.clone(),
            _ => None,
        }
    }

    fn retry(&mut self) {
        let stopped_at = *self.stopped_at.get_or_insert_with(Instant::now);
        if stopped_at.elapsed() < RETRY_BACKOFF { return; }
        let error = self.error();
        *self = Self::start();
        self.previous_error = error;
    }
}

/// Opens the default output device, or like any PulseAudio client the sink `PULSE_SINK` names, at [`RATE`] when it
/// can, and plays `frames` on it.
fn play(frames: rtrb::Consumer<[f32; 2]>, state: Arc<SpeakerState>) -> Result<cpal::Stream, String> {
    let host = cpal::default_host();
    let device = match std::env::var("PULSE_SINK") {
        // Never fall back to the default: a named sink that is missing must not reach the speakers.
        Ok(sink) => host.output_devices().ok().and_then(|mut devices| devices.find(|d| d.id().is_ok_and(|id| id.id() == sink)))
            .ok_or_else(|| format!("No audio output named {sink}"))?,
        Err(_) => host.default_output_device().ok_or("No audio output device")?,
    };
    let wanted = device.supported_output_configs().map_err(|e| e.to_string())?
        .find(|c| c.sample_format() == cpal::SampleFormat::F32 && c.channels() >= 2 && c.min_sample_rate() <= RATE && RATE <= c.max_sample_rate())
        .map(|c| c.with_sample_rate(RATE));
    let supported = match wanted { Some(config) => config, None => device.default_output_config().map_err(|e| e.to_string())? };
    let config = supported.config();
    #[cfg(target_os = "linux")]
    let config = {
        // PulseAudio's default playback buffer can hold close to a second. CPAL requests
        // two periods from the server; 10 ms periods target 20 ms of device buffering.
        let mut config = config;
        if let &cpal::SupportedBufferSize::Range { min, max } = supported.buffer_size() {
            config.buffer_size = cpal::BufferSize::Fixed((config.sample_rate / 100).clamp(min, max));
        }
        config
    };
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => build_output::<f32>(&device, config, frames, state),
        cpal::SampleFormat::I16 => build_output::<i16>(&device, config, frames, state),
        cpal::SampleFormat::U16 => build_output::<u16>(&device, config, frames, state),
        cpal::SampleFormat::I32 => build_output::<i32>(&device, config, frames, state),
        other => Err(format!("Unsupported audio sample format {other}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

/// Drop stale frames after a delayed callback; a slow device shouldn't replay a backlog.
fn trim_speaker_queue(frames: &mut rtrb::Consumer<[f32; 2]>, request: usize) -> usize {
    let queued = frames.slots();
    let excess = queued.saturating_sub(SPEAKER_MAX_QUEUED.max(request));
    if excess == 0 { return 0; }
    // Only the consumer removes frames, so the counted frames are still available.
    frames.read_chunk(excess).expect("queued speaker frames").commit_all();
    excess
}

fn build_output<T: cpal::SizedSample + cpal::FromSample<f32>>(device: &cpal::Device, config: cpal::StreamConfig,
    mut frames: rtrb::Consumer<[f32; 2]>, state: Arc<SpeakerState>) -> Result<cpal::Stream, String>
{
    let channels = usize::from(config.channels.max(1));
    // Source frames per device frame: linear interpolation bridges another device rate.
    let step = f64::from(RATE) / f64::from(config.sample_rate);
    let (mut primed, mut position, mut previous, mut next) = (false, 0.0f64, [0.0f32; 2], [0.0f32; 2]);
    let callback_state = state.clone();
    device.build_output_stream(config, move |data: &mut [T], _: &_| {
        // The first callback means the device pulls; a stream already lost stays lost.
        let _ = callback_state.phase.compare_exchange(STARTING, RUNNING, Ordering::AcqRel, Ordering::Acquire);
        let request = ((data.len() / channels) as f64 * step).ceil() as usize;
        if trim_speaker_queue(&mut frames, request) > 0 {
            position = 0.0;
            previous = [0.0; 2];
            next = [0.0; 2];
        }
        // Wait for a little sound before starting, and again after running dry.
        if !primed && frames.slots() >= SPEAKER_PRIME { primed = true; }
        for out in data.chunks_mut(channels) {
            let frame = if primed {
                position += step;
                while position >= 1.0 {
                    previous = next;
                    next = frames.pop().unwrap_or_else(|_| { primed = false; [0.0; 2] });
                    position -= 1.0;
                }
                let t = position as f32;
                [previous[0] + (next[0] - previous[0]) * t, previous[1] + (next[1] - previous[1]) * t]
            } else {
                [0.0; 2]
            };
            for (k, sample) in out.iter_mut().enumerate() {
                let value = if channels == 1 { 0.5 * (frame[0] + frame[1]) } else { frame.get(k).copied().unwrap_or(0.0) };
                *sample = <T as cpal::FromSample<f32>>::from_sample_(value);
            }
        }
    }, move |error| if is_fatal(&error) { state.stop(LOST, error.to_string()) }, None).map_err(|e| e.to_string())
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
    /// Set by the stream's error callback once the device is gone; `None` for the patch's own sound.
    lost: Option<Arc<AtomicBool>>,
    /// Keeps the stream (or the patch-sound connection) alive.
    _keep: Box<dyn Send>,
}

/// What the stream thread hands over once the stream runs.
pub struct Started {
    sample_rate: u32,
    frames: rtrb::Consumer<[f32; 2]>,
    lost: Arc<AtomicBool>,
    stop: mpsc::Sender<()>,
}

/// The input of the Audio modules: starting, running, or failed. A failed input opens again after [`RETRY_BACKOFF`].
pub enum AudioSource {
    /// `error` is why the attempt before this one failed, if this one is a retry.
    Opening { device: String, started: mpsc::Receiver<Result<Started, String>>, error: Option<String> },
    Open(AudioInput),
    Failed { device: String, error: String, since: Instant },
}

fn build<T: cpal::SizedSample + cpal::Sample>(device: &cpal::Device, config: cpal::StreamConfig, mut producer: rtrb::Producer<[f32; 2]>,
    lost: Arc<AtomicBool>) -> Result<cpal::Stream, String>
where f32: cpal::FromSample<T>
{
    let channels = usize::from(config.channels.max(1));
    device.build_input_stream(config, move |data: &[T], _: &_| {
        for frame in data.chunks(channels) {
            let left = f32::from_sample_(frame[0]);
            let right = frame.get(1).map_or(left, |s| f32::from_sample_(*s));
            let _ = producer.push([left, right]);
        }
    }, move |error| {
        eprintln!("vbash: audio input: {error}");
        if is_fatal(&error) { lost.store(true, Ordering::Release); }
    }, None).map_err(|e| e.to_string())
}

use cpal::FromSample as _;

/// Opens the named input device, the default one when `name` is empty, or the
/// monitor of the default output for [`SYSTEM_OUTPUT`], and starts it.
fn start(name: &str) -> Result<(cpal::Stream, u32, rtrb::Consumer<[f32; 2]>, Arc<AtomicBool>), String> {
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
    let lost = Arc::new(AtomicBool::new(false));
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => build::<f32>(&device, config, producer, lost.clone()),
        cpal::SampleFormat::I16 => build::<i16>(&device, config, producer, lost.clone()),
        cpal::SampleFormat::U16 => build::<u16>(&device, config, producer, lost.clone()),
        cpal::SampleFormat::I32 => build::<i32>(&device, config, producer, lost.clone()),
        other => Err(format!("Unsupported audio sample format {other}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, sample_rate, consumer, lost))
}

impl AudioSource {
    /// Starts opening `device` on its own thread; [`OUTPUT`] listens to `sound` at once.
    pub fn open(device: &str, sound: &OutputSound) -> Self {
        if device == OUTPUT {
            let (frames, generation) = sound.connect();
            let listener = OutputListener { sound: sound.clone(), generation };
            return Self::Open(AudioInput::new(device.to_owned(), RATE, frames, None, Box::new(listener)));
        }
        Self::spawn(device, None)
    }

    /// Opens a device on its own thread; `previous` is the error of the attempt this one follows.
    fn spawn(device: &str, previous: Option<String>) -> Self {
        let (sender, started) = mpsc::channel();
        let name = device.to_owned();
        let spawned = std::thread::Builder::new().name("vbash-audio".into()).spawn(move || {
            let (stop, stopped) = mpsc::channel::<()>();
            match start(&name) {
                Ok((stream, sample_rate, frames, lost)) => {
                    // Keep the stream until the input drops its end of `stop`.
                    if sender.send(Ok(Started { sample_rate, frames, lost, stop })).is_ok() { let _ = stopped.recv(); }
                    drop(stream);
                }
                Err(error) => { let _ = sender.send(Err(error)); }
            }
        });
        match spawned {
            Ok(_) => Self::Opening { device: device.to_owned(), started, error: previous },
            Err(error) => Self::Failed { device: device.to_owned(), error: error.to_string(), since: Instant::now() },
        }
    }

    pub fn device(&self) -> &str {
        match self { Self::Opening { device, .. } | Self::Failed { device, .. } => device, Self::Open(input) => &input.device }
    }

    /// Takes the stream once it has started, notices a stream that was lost, and opens a failed input again after
    /// [`RETRY_BACKOFF`].
    pub fn poll(&mut self) {
        match self {
            Self::Open(input) if input.lost.as_ref().is_some_and(|lost| lost.load(Ordering::Acquire)) => {
                let device = std::mem::take(&mut input.device);
                *self = Self::Failed { device, error: INPUT_LOST.into(), since: Instant::now() };
            }
            Self::Open(_) => {}
            Self::Failed { device, error, since } if since.elapsed() >= RETRY_BACKOFF => {
                *self = Self::spawn(device, Some(std::mem::take(error)));
            }
            Self::Failed { .. } => {}
            Self::Opening { device, started, .. } => {
                let result = match started.try_recv() {
                    Ok(result) => result,
                    Err(mpsc::TryRecvError::Empty) => return,
                    Err(mpsc::TryRecvError::Disconnected) => Err("The audio thread stopped".into()),
                };
                let device = std::mem::take(device);
                *self = match result {
                    Ok(Started { sample_rate, frames, lost, stop }) =>
                        Self::Open(AudioInput::new(device, sample_rate, frames, Some(lost), Box::new(stop))),
                    Err(error) => Self::Failed { device, error, since: Instant::now() },
                };
            }
        }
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

    /// Why the input is not running: it failed, or the attempt before the one under way did.
    pub fn error(&self) -> Option<&str> {
        match self { Self::Failed { error, .. } => Some(error), Self::Opening { error, .. } => error.as_deref(), Self::Open(_) => None }
    }
}

/// How many stereo frames the waveform keeps for shaders.
pub const WAVE: usize = 1024;
/// Log-spaced spectrum bins for shaders, 20 Hz to 20 kHz.
pub const SPECTRUM: usize = 1024;

impl AudioInput {
    fn new(device: String, sample_rate: u32, frames: rtrb::Consumer<[f32; 2]>, lost: Option<Arc<AtomicBool>>, keep: Box<dyn Send>) -> Self {
        Self { device, sample_rate, frames, analyzer: Analyzer::new(sample_rate as f32), wave: vec![[0.0; 2]; WAVE], wave_head: 0, lost,
            _keep: keep }
    }

    /// Drains the ring and analyses the newest 2048 samples. With `record`,
    /// the drained frames are appended to it as interleaved stereo.
    pub fn analyze(&mut self, mut record: Option<&mut Vec<f32>>) -> AudioLevels {
        let available = self.frames.slots();
        if let Ok(chunk) = self.frames.read_chunk(available) {
            let (a, b) = chunk.as_slices();
            for &[left, right] in a.iter().chain(b) {
                self.analyzer.push_sample(0.5 * (left + right));
                self.wave[self.wave_head] = [left, right];
                self.wave_head = (self.wave_head + 1) % WAVE;
                if let Some(record) = record.as_deref_mut() { record.extend([left, right]); }
            }
            chunk.commit_all();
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
    scratch: Vec<realfft::num_complex::Complex<f32>>,
    /// The Hann window the samples are weighted with before the transform.
    hann: Vec<f32>,
    sample_rate: f32,
}

impl Analyzer {
    pub fn new(sample_rate: f32) -> Self {
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(WINDOW);
        let input = fft.make_input_vec();
        let spectrum = fft.make_output_vec();
        let scratch = fft.make_scratch_vec();
        let hann = (0..WINDOW).map(|k| 0.5 - 0.5 * (std::f32::consts::TAU * k as f32 / (WINDOW - 1) as f32).cos()).collect();
        Self { window: vec![0.0; WINDOW], head: 0, fft, input, spectrum, scratch, hann, sample_rate }
    }

    pub fn push_sample(&mut self, sample: f32) {
        self.window[self.head] = sample;
        self.head = (self.head + 1) % WINDOW;
    }

    pub fn analyze(&mut self) -> AudioLevels {
        let rms = (self.window.iter().map(|s| s * s).sum::<f32>() / WINDOW as f32).sqrt();
        let ordered = self.window[self.head..].iter().chain(&self.window[..self.head]);
        for ((x, s), w) in self.input.iter_mut().zip(ordered).zip(&self.hann) { *x = s * w; }
        let _ = self.fft.process_with_scratch(&mut self.input, &mut self.spectrum, &mut self.scratch);
        let bin_hz = self.sample_rate / WINDOW as f32;
        let nyquist = self.sample_rate / 2.0;
        let band = |lo: f32, hi: f32| {
            // A band above the Nyquist frequency has nothing to measure.
            if lo >= nyquist { return 0.0; }
            let last = self.spectrum.len() - 1;
            let (a, b) = ((lo / bin_hz).ceil() as usize, ((hi / bin_hz).floor() as usize).min(last));
            // A band narrower than a bin (at a high sample rate) takes the bin nearest its middle.
            let (a, b) = if b < a { let k = (((lo + hi) * 0.5 / bin_hz).round() as usize).min(last); (k, k) } else { (a, b) };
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

/// A dB range whose top follows the loudest recent level and whose bottom follows the quietest: each
/// jumps out at once and creeps back in at [`ADAPT_DB_PER_S`]. When they are close, the range widens
/// to [`MIN_RANGE_DB`] around their middle, so steady sound sits near the middle and moves both ways.
#[derive(Clone, Copy)]
struct Range {
    ceiling: f32,
    floor: f32,
}

impl Default for Range {
    fn default() -> Self { Self { ceiling: f32::NEG_INFINITY, floor: f32::NEG_INFINITY } }
}

impl Range {
    /// Takes this frame's loud and quiet levels in dB; returns the range as (bottom, top).
    fn track(&mut self, loud_db: f32, quiet_db: f32, adapt: f32) -> (f32, f32) {
        let ceiling = if self.ceiling.is_finite() { loud_db.max(self.ceiling - adapt) } else { loud_db };
        let floor = if self.floor.is_finite() { quiet_db.min(self.floor + adapt) } else { quiet_db };
        (self.ceiling, self.floor) = (ceiling, floor);
        let middle = (ceiling + floor) / 2.0;
        (floor.min(middle - MIN_RANGE_DB / 2.0), ceiling.max(middle + MIN_RANGE_DB / 2.0))
    }
}

/// Auto-ranging envelope followers. Each channel is measured in dB against its own [`Range`], so it
/// swings 0..1 with the music at any playback volume, like a visualizer.
#[derive(Clone, Copy)]
pub struct Follower<const N: usize> {
    ranges: [Range; N],
    /// This frame's position in the range, before smoothing.
    raw: [f32; N],
    smooth: [f32; N],
}

impl<const N: usize> Default for Follower<N> {
    fn default() -> Self { Self { ranges: [Range::default(); N], raw: [0.0; N], smooth: [0.0; N] } }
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
                let (bottom, top) = self.ranges[k].track(db, db, adapt);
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

/// Auto-ranges the shaders' spectrum with one [`Range`] for every bin, so its shape survives: the top
/// follows the loudest bin, and the bottom lies as far below the average bin as the loudest is above
/// it, so the average sits mid-range and the peaks reach 1 at any playback volume.
#[derive(Default)]
pub struct SpectrumLevels {
    range: Range,
}

impl SpectrumLevels {
    /// Maps one frame's bin amplitudes to 0..1 in place.
    pub fn step(&mut self, spectrum: &mut [f32], dt: f32) {
        for value in spectrum.iter_mut() { *value = 20.0 * value.max(1e-9).log10(); }
        let loudest = spectrum.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let (sum, count) = spectrum.iter().filter(|db| **db >= GATE_DB).fold((0.0, 0u32), |(s, n), db| (s + db, n + 1));
        if count == 0 {
            spectrum.fill(0.0);
            return;
        }
        let average = sum / count as f32;
        let (bottom, top) = self.range.track(loudest, 2.0 * average - loudest, ADAPT_DB_PER_S * dt);
        for value in spectrum.iter_mut() {
            *value = if *value < GATE_DB { 0.0 } else { ((*value - bottom) / (top - bottom)).clamp(0.0, 1.0) };
        }
    }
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
    ear: Ear,
}

/// What a module's audio jack heard this frame, through the module's own analyser.
#[derive(Default)]
struct Ear {
    analyzer: Option<Analyzer>,
    levels: Option<AudioLevels>,
}

impl Ear {
    fn hear(&mut self, sound: Option<&[[f32; 2]]>) {
        self.levels = sound.map(|frames| {
            let analyzer = self.analyzer.get_or_insert_with(|| Analyzer::new(RATE as f32));
            for [left, right] in frames { analyzer.push_sample(0.5 * (left + right)); }
            analyzer.analyze()
        });
    }
}

impl ControlModule for AudioModule {
    fn hear(&mut self, sound: Option<&[[f32; 2]]>) { self.ear.hear(sound); }

    fn process(&mut self, t: &FrameTime, values: &[f32], _: &[Option<f32>], outputs: &mut [f32]) {
        // The audio jack's sound when patched, else the chosen audio input.
        let Some(levels) = self.ear.levels.or(t.audio) else {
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
    ear: Ear,
}

impl ControlModule for SpectrumModule {
    fn hear(&mut self, sound: Option<&[[f32; 2]]>) { self.ear.hear(sound); }

    fn process(&mut self, t: &FrameTime, values: &[f32], _: &[Option<f32>], outputs: &mut [f32]) {
        let Some(levels) = self.ear.levels.or(t.audio) else {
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
                osc: Vec::new(), beats: 0.0, bpm: 120.0 };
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

    #[test]
    fn the_lowest_band_reads_the_nearest_bin_at_a_high_sample_rate() {
        // At 192 kHz a bin is 94 Hz wide, so the 40–78 Hz band holds no bin of its own.
        let mut analyzer = Analyzer::new(192000.0);
        for n in 0..4096 { analyzer.push_sample(0.8 * (std::f32::consts::TAU * 60.0 * n as f32 / 192000.0).sin()); }
        let levels = analyzer.analyze();
        assert!(levels.bands[0] > 0.2, "{:?}", levels.bands);
    }

    /// The loudest of the nine bands.
    fn loudest(levels: &AudioLevels) -> usize { (0..BANDS).max_by(|&a, &b| levels.bands[a].total_cmp(&levels.bands[b])).unwrap() }

    #[test]
    fn the_shader_spectrum_keeps_its_shape_at_any_volume() {
        // Bins evenly spread from −50 to −10 dB: the loudest reads 1, the average 0.5, the quietest 0.
        let ramp = |gain_db: f32| (0..101).map(|k| 10f32.powf((-50.0 + k as f32 * 0.4 + gain_db) / 20.0)).collect::<Vec<_>>();
        let mut levels = SpectrumLevels::default();
        let mut row = ramp(0.0);
        levels.step(&mut row, 1.0 / FPS);
        let (low, middle, high) = (row[0], row[50], row[100]);
        assert!(low < 0.01 && (middle - 0.5).abs() < 0.01 && high > 0.99, "{low} {middle} {high}");
        // 20 dB quieter (still above the −70 dB gate) it dims at first, then fills the range again within seconds.
        let mut row = ramp(-20.0);
        levels.step(&mut row, 1.0 / FPS);
        assert!(row[100] < 0.75, "{}", row[100]);
        for _ in 0..(6.0 * FPS) as usize {
            row = ramp(-20.0);
            levels.step(&mut row, 1.0 / FPS);
        }
        assert!(row[0] < 0.01 && (row[50] - 0.5).abs() < 0.01 && row[100] > 0.99, "{} {} {}", row[0], row[50], row[100]);
    }

    #[test]
    fn delayed_speaker_callback_drops_the_oldest_audio() {
        let (mut producer, mut consumer) = rtrb::RingBuffer::new(SPEAKER_MAX_QUEUED * 2);
        for index in 0..SPEAKER_MAX_QUEUED * 2 {
            producer.push([index as f32; 2]).unwrap();
        }
        assert_eq!(trim_speaker_queue(&mut consumer, SPEAKER_MAX_QUEUED + 1), SPEAKER_MAX_QUEUED - 1);
        assert_eq!(trim_speaker_queue(&mut consumer, 480), 1);
        assert_eq!(trim_speaker_queue(&mut consumer, 480), 0);
        assert_eq!(consumer.pop().unwrap(), [SPEAKER_MAX_QUEUED as f32; 2]);
    }

    #[test]
    fn the_output_input_hears_what_the_engine_sends() {
        let sound = OutputSound::default();
        let tone = |hz: f32| (0..4096).map(move |n| {
            let s = 0.8 * (std::f32::consts::TAU * hz * n as f32 / RATE as f32).sin();
            [s, s]
        }).collect::<Vec<_>>();
        // Sound sent before anyone listens is dropped.
        sound.send(&tone(1000.0));
        let mut input = AudioSource::open(OUTPUT, &sound).wait().unwrap();
        let mut heard = Vec::new();
        input.analyze(Some(&mut heard));
        assert!(heard.is_empty(), "{} samples of sound from before the input listened", heard.len());
        // Sound sent while it listens arrives whole.
        sound.send(&tone(100.0));
        let levels = input.analyze(Some(&mut heard));
        assert_eq!(heard.len(), 2 * 4096);
        assert_eq!(loudest(&levels), 1);
        // Dropping the input stops the queueing: a listener that connects later finds nothing waiting.
        drop(input);
        sound.send(&tone(100.0));
        let mut later = AudioSource::open(OUTPUT, &sound).wait().unwrap();
        let mut missed = Vec::new();
        later.analyze(Some(&mut missed));
        assert!(missed.is_empty(), "{} samples queued with nobody listening", missed.len());
    }

    #[test]
    fn an_older_output_input_dropping_leaves_the_newer_one_connected() {
        let sound = OutputSound::default();
        let old = AudioSource::open(OUTPUT, &sound).wait().unwrap();
        let mut new = AudioSource::open(OUTPUT, &sound).wait().unwrap();
        drop(old);
        sound.send(&[[0.5; 2]; 100]);
        let mut heard = Vec::new();
        new.analyze(Some(&mut heard));
        assert_eq!(heard.len(), 200);
    }

    #[test]
    fn an_input_whose_stream_is_lost_fails_instead_of_freezing() {
        let (_producer, frames) = rtrb::RingBuffer::new(8);
        let lost = Arc::new(AtomicBool::new(false));
        let mut source = AudioSource::Open(AudioInput::new("mic".into(), 48000, frames, Some(lost.clone()), Box::new(())));
        source.poll();
        assert!(source.input().is_some() && source.error().is_none());
        lost.store(true, Ordering::Release);
        source.poll();
        assert!(source.input().is_none());
        assert_eq!(source.error(), Some(INPUT_LOST));
        assert_eq!(source.device(), "mic");
    }

    #[test]
    fn a_patched_audio_jack_overrides_the_audio_input() {
        let tone: Vec<[f32; 2]> = (0..2048).map(|n| [0.8 * (std::f32::consts::TAU * 1000.0 * n as f32 / RATE as f32).sin(); 2]).collect();
        let silence = FrameTime { dt: 1.0 / FPS, time: 0.0, audio: Some(AudioLevels::default()), midi: Vec::new(), osc: Vec::new(),
            beats: 0.0, bpm: 120.0 };
        // Both modules hear a silent audio input; only the patched one hears the 1 kHz tone, in its band.
        let (mut patched, mut unpatched) = (SpectrumModule::default(), SpectrumModule::default());
        let (mut heard, mut unheard) = ([0.0; BANDS], [0.0; BANDS]);
        patched.hear(Some(&tone));
        patched.process(&silence, &[0.0, 0.2], &[], &mut heard);
        unpatched.hear(None);
        unpatched.process(&silence, &[0.0, 0.2], &[], &mut unheard);
        assert_eq!(loudest(&AudioLevels { bands: heard, ..AudioLevels::default() }), 4, "{heard:?}");
        assert!(heard[4] > 0.3, "{heard:?}");
        assert_eq!(unheard, [0.0; BANDS]);
    }
}
