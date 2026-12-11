// SPDX-License-Identifier: GPL-3.0-only

//! The engine thread: module instances, the frame loop, history rings,
//! feedback copies, the main image, previews, readback and recording.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};

use vbash_core::{
    def::{clip_key, Family, HistorySource, ModuleDef, Native, PortKind, CLIPS, MAX_VERTICES},
    graph,
    patch::{ModuleId, Patch, DEFAULT_BPM, PATCH},
    timeline::{Timeline, LOOP_KEY, TIMELINE_KEY},
    warp::{self, WARP_KEY},
};

use crate::{
    block_on,
    blur::{BlurParams, BlurTextures},
    gpu::{begin_pass, clear, f16_bits, next_serial, render_pipeline, sampler_entry, texture_entry, Fit, Gpu, OutputTex, Target, FIELD},
    natives::{
        self,
        audio::{AudioInput, AudioSource, Beat, Follower, OutputSound, SpectrumLevels, Speaker, OUTPUT, RATE, SPECTRUM, SYSTEM_OUTPUT, WAVE},
        midi::MidiEvent, osc::OscMessage, AudioLevels, ControlModule, FrameTime, SourceFrame, SourceModule,
    },
    readback::{tile_rect, Images, ReadbackSet, Request, ATLAS, MAIN_PREVIEW, TILE},
    reader::{FrameCache, DEFAULT_BUDGET},
    record::{split_path, Recorder},
    shader::{self, AUDIO_SLOT, HISTORY_BINDING, JACK_SLOT, PARAM_SLOT, TEMPO_SLOT, TRIGGER_SLOT, UNIFORM_SLOTS},
    model::{ModelInst, ModelParams},
    text::{Fonts, TextInst, TextParams},
    EngineEvent, EngineMsg, Format, FrameBundle, PortKey, Stats, Tempo,
};

mod export;
use export::OfflineJob;

#[derive(Clone, Copy)]
enum RenderStep {
    Live { hold: bool },
    Export { dt: f64, sample_offset: f64 },
}

/// The live recording: none, waiting for the movies to rewind, or running.
enum Recording {
    Idle,
    /// A recording from the start: its path and when it was asked for.
    Pending { path: std::path::PathBuf, asked: Instant },
    Active(Recorder),
}

impl Recording {
    fn active(&mut self) -> Option<&mut Recorder> {
        match self { Self::Active(recorder) => Some(recorder), _ => None }
    }
}

const MAIN: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;
const MAX_TILES: usize = (ATLAS[0] / TILE[0] * (ATLAS[1] / TILE[1])) as usize;

/// A ring of past frames: a layer array, written one layer per frame.
struct Ring {
    texture: wgpu::Texture,
    layers: Vec<wgpu::TextureView>,
    array: wgpu::TextureView,
    format: wgpu::TextureFormat,
    head: u32,
    serial: u64,
}

impl Ring {
    fn new(device: &wgpu::Device, size: [u32; 2], frames: u32) -> Self {
        // Long rings store 8 bits a channel to save memory.
        let format = if frames == 1 { FIELD } else { wgpu::TextureFormat::Rgba8Unorm };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("history"),
            size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: frames },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let layers = (0..frames).map(|layer| texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2), base_array_layer: layer, array_layer_count: Some(1), ..Default::default()
        })).collect();
        let array = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default()
        });
        let serial = next_serial();
        Self { texture, layers, array, format, head: 0, serial }
    }

    fn frames(&self) -> u32 { self.texture.depth_or_array_layers() }

    fn clear_all(&self, encoder: &mut wgpu::CommandEncoder) {
        for layer in &self.layers { clear(encoder, layer, 0.0); }
    }
}

const ADD: wgpu::BlendComponent = wgpu::BlendComponent {
    src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add,
};

struct ShaderInst {
    /// Geometry modules: the additive pipeline; `over` is the alpha-blended one.
    pipeline: Option<wgpu::RenderPipeline>,
    over: Option<wgpu::RenderPipeline>,
    textures: wgpu::BindGroupLayout,
    uniforms: wgpu::Buffer,
    group0: wgpu::BindGroup,
    outputs: Vec<OutputTex>,
    history: Option<Ring>,
    cache: Option<(Vec<u64>, wgpu::BindGroup)>,
    triggers: Triggers,
}

/// The age of a trigger that never fired, in seconds.
const NEVER: f32 = 1.0e4;

/// Rising edges on a trigger program's `trigger` input.
struct Triggers {
    high: bool,
    count: u32,
    /// When the last eight fired, newest first.
    times: [f64; 8],
}

impl Default for Triggers {
    fn default() -> Self { Self { high: false, count: 0, times: [f64::NEG_INFINITY; 8] } }
}

impl ShaderInst {
    fn new(gpu: &Gpu, def: &ModuleDef, size: [u32; 2], encoder: &mut wgpu::CommandEncoder) -> (Self, Result<(), String>) {
        let device = &gpu.device;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(&def.id), source: wgpu::ShaderSource::Wgsl(shader::generate(def).into()),
        });
        let globals = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("vb globals"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                sampler_entry(1),
            ].into_iter().chain(def.audio.then(|| texture_entry(shader::AUDIO_BINDING, wgpu::TextureViewDimension::D2)))
                .collect::<Vec<_>>(),
        });
        let mut entries: Vec<_> = (0..def.input_jack_count() as u32).map(|j| texture_entry(j, wgpu::TextureViewDimension::D2)).collect();
        if def.history.is_some() { entries.push(texture_entry(HISTORY_BINDING, wgpu::TextureViewDimension::D2Array)); }
        let textures = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("vb textures"), entries: &entries });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(&def.id), bind_group_layouts: &[Some(&globals), Some(&textures)], immediate_size: 0,
        });
        let formats = vec![FIELD; def.outputs.len()];
        let (pipeline, over) = if def.geometry.is_some() {
            let add = wgpu::BlendState { color: ADD, alpha: ADD };
            let add = render_pipeline(device, &layout, &module, ("vb_vs", "vb_fs"), &formats, Some(add), &def.id);
            let over = render_pipeline(device, &layout, &module, ("vb_vs", "vb_fs"), &formats,
                Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), &def.id);
            (add, Some(over))
        } else {
            (render_pipeline(device, &layout, &module, ("vb_vs", "vb_fs"), &formats, None, &def.id), None)
        };
        let result = match block_on(scope.pop()) {
            Some(error) => Err(error.to_string()),
            None => Ok(()),
        };
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vb uniforms"), size: (UNIFORM_SLOTS * 16) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false,
        });
        let group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vb globals"),
            layout: &globals,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&gpu.sampler) },
            ].into_iter().chain(def.audio.then(|| wgpu::BindGroupEntry {
                binding: shader::AUDIO_BINDING, resource: wgpu::BindingResource::TextureView(&gpu.audio.view),
            })).collect::<Vec<_>>(),
        });
        let mut inst = Self { pipeline: result.is_ok().then_some(pipeline), over: over.filter(|_| result.is_ok()), textures, uniforms,
            group0, outputs: Vec::new(), history: None, cache: None, triggers: Triggers::default() };
        inst.resize(gpu, def, size, encoder);
        (inst, result)
    }

    fn resize(&mut self, gpu: &Gpu, def: &ModuleDef, size: [u32; 2], encoder: &mut wgpu::CommandEncoder) {
        self.outputs = def.outputs.iter().map(|_| OutputTex::field(&gpu.device, size)).collect();
        for out in &self.outputs { clear(encoder, &out.view, 0.0); }
        self.history = def.history.as_ref().map(|h| Ring::new(&gpu.device, size, h.frames));
        if let Some(ring) = &self.history { ring.clear_all(encoder); }
        self.cache = None;
    }
}

enum Instance {
    Shader(ShaderInst),
    Control { module: Box<dyn ControlModule>, outputs: Vec<f32> },
    /// `controls` holds a value per output; the control outputs' are set each frame.
    Source { module: Box<dyn SourceModule>, out: OutputTex, controls: Vec<f32> },
    Blur { out: OutputTex, scratch: BlurTextures },
    Text(TextInst),
    Model(ModelInst),
    /// `recording` is the rec output: 1 while recording. `warp` maps window UV to image UV for its window, if warped.
    Output { recording: f32, warp: Option<[[f32; 3]; 3]> },
    AudioMixer,
}

struct Slot {
    kind: String,
    revision: u64,
    settings: BTreeMap<String, String>,
    instance: Instance,
    /// The error last reported, so each distinct message goes out once.
    error: Option<String>,
}

impl Slot {
    fn texture(&self, output: u8) -> Option<&OutputTex> {
        match &self.instance {
            Instance::Shader(s) => s.outputs.get(usize::from(output)),
            Instance::Source { out, .. } | Instance::Blur { out, .. } if output == 0 => Some(out),
            Instance::Text(text) => [&text.out, &text.mask].get(usize::from(output)).copied(),
            Instance::Model(model) => [&model.out, &model.depth].get(usize::from(output)).copied(),
            _ => None,
        }
    }

    fn control(&self, output: u8) -> Option<f32> {
        match &self.instance {
            Instance::Control { outputs, .. } | Instance::Source { controls: outputs, .. } => outputs.get(usize::from(output)).copied(),
            Instance::Output { recording, .. } if output == 0 => Some(*recording),
            _ => None,
        }
    }

    fn report(&mut self, id: ModuleId, result: Result<(), String>, events: &mut Vec<EngineEvent>) {
        match result {
            Err(message) if self.error.as_ref() != Some(&message) => {
                self.error = Some(message.clone());
                events.push(EngineEvent::ModuleError { module: id, message });
            }
            Ok(()) if self.error.take().is_some() => events.push(EngineEvent::ModuleOk { module: id }),
            _ => (),
        }
    }
}

/// Where an input jack reads from.
#[derive(Clone, Copy)]
enum Feed {
    Texture { from: PortKey, back: bool },
    Control(PortKey),
    Sound(PortKey),
}

/// What shaders read about the audio: auto-levelled levels, beats, the waveform and the spectrum.
struct AudioFeed {
    follower: Follower<4>,
    beat: Beat,
    spectrum_levels: SpectrumLevels,
    wave: Vec<[f32; 2]>,
    spectrum: Vec<f32>,
    texels: Vec<u16>,
    uniforms: [[f32; 4]; 2],
}

impl Default for AudioFeed {
    fn default() -> Self {
        Self { follower: Follower::default(), beat: Beat::default(), spectrum_levels: SpectrumLevels::default(), wave: vec![[0.0; 2]; WAVE],
            spectrum: vec![0.0; SPECTRUM], texels: vec![0; WAVE * 2 * 4], uniforms: [[0.0; 4]; 2] }
    }
}

impl AudioFeed {
    /// Takes this frame's audio, or silence without an input, and writes the audio texture.
    fn update(&mut self, input: Option<&AudioInput>, levels: Option<AudioLevels>, dt: f32, time: f64, gpu: &Gpu) {
        let levels = levels.unwrap_or_default();
        match input {
            Some(input) => input.shader_data(&mut self.wave, &mut self.spectrum),
            None => {
                self.wave.fill([0.0; 2]);
                self.spectrum.fill(0.0);
            }
        }
        let smooth = self.follower.step([levels.level, levels.low, levels.mid, levels.high], [0.0; 4], 0.2, dt);
        self.beat.step(self.follower.raw(1), 0.5, time);
        let beat = if self.beat.on(time) { 1.0 } else { 0.0 };
        self.uniforms = [smooth, [beat, self.beat.count() as f32, self.beat.since(time), 0.0]];
        // The spectrum row auto-ranges in dB like the Audio module's outputs.
        self.spectrum_levels.step(&mut self.spectrum, dt);
        let one = f16_bits(1.0);
        let (wave_row, spectrum_row) = self.texels.split_at_mut(WAVE * 4);
        for (texel, [left, right]) in wave_row.chunks_exact_mut(4).zip(&self.wave) {
            texel.copy_from_slice(&[f16_bits(*left), f16_bits(*right), 0, one]);
        }
        for (texel, value) in spectrum_row.chunks_exact_mut(4).zip(&self.spectrum) {
            texel.copy_from_slice(&[f16_bits(*value), 0, 0, one]);
        }
        gpu.audio.write_rgba(&gpu.queue, bytemuck::cast_slice(&self.texels), (WAVE * 8) as u32);
    }
}

pub struct Renderer {
    gpu: Gpu,
    /// The shared, bounded cache of decoded file frames.
    clip_cache: FrameCache,
    format: Format,
    patch: Patch,
    order: Vec<ModuleId>,
    feeds: HashMap<PortKey, Feed>,
    /// The input Settings ▸ Audio Input chose, opened while a module in the patch reads audio or it is [`OUTPUT`].
    audio_device: String,
    /// A shader module in the patch reads the audio texture.
    shaders_hear: bool,
    /// The input's loudness this frame (RMS), while it is open.
    input_level: Option<f32>,
    feed: AudioFeed,
    slots: HashMap<ModuleId, Slot>,
    /// Last frame's copies of back-edge outputs.
    prev: HashMap<PortKey, OutputTex>,
    /// 1×1 swatches of control outputs, for previews.
    swatches: HashMap<PortKey, OutputTex>,
    audio: Option<AudioSource>,
    /// The main Output's audio, for the [`OUTPUT`] audio input.
    output_sound: OutputSound,
    /// Plays the main Output's audio while the audio input is [`OUTPUT`].
    speaker: Option<Speaker>,
    /// The newest block of sound on each audio output, at [`RATE`]; last frame's for outputs not yet run this frame.
    sounds: HashMap<PortKey, Vec<[f32; 2]>>,
    /// The part of a sample the frames so far were short of, so sound keeps exactly to [`RATE`].
    sound_clock: f64,
    /// The main Output's audio this frame.
    out_sound: Vec<[f32; 2]>,
    /// The main output: the lowest-id Output module, black without one. The preview and recordings show it.
    main: OutputTex,
    /// The other Output modules' images.
    outputs: Vec<(ModuleId, OutputTex)>,
    /// Window images of the warped Output modules, drawn from their unwarped images.
    warped: HashMap<ModuleId, OutputTex>,
    atlas: Option<OutputTex>,
    main_preview: Option<OutputTex>,
    module_previews: bool,
    show_main_preview: bool,
    readback: [ReadbackSet; 2],
    full_readback: bool,
    recording: Recording,
    /// Helper threads finishing the files of recordings that ended; `shutdown` waits for them.
    finalizers: Vec<std::thread::JoinHandle<()>>,
    offline: bool,
    /// The first frame the recorder takes: frames rendered earlier may still be on their way back from the GPU.
    record_from: u64,
    /// This frame's sound for the recorder, as interleaved stereo.
    recorded_sound: Vec<f32>,
    /// MIDI messages since the last frame, for MIDI modules.
    midi: Vec<MidiEvent>,
    /// OSC messages since the last frame, for OSC modules.
    osc: Vec<OscMessage>,
    events: Arc<Mutex<Vec<EngineEvent>>>,
    frame: u64,
    start: Instant,
    last: Instant,
    frame_times: Vec<Instant>,
    frame_ms: f32,
    /// The system fonts, loaded when the first Text module arrives.
    fonts: Option<Fonts>,
    /// The tempo clock, as the app last sent it.
    tempo: Tempo,
    /// This frame's beats on the tempo clock.
    beats: f64,
}

/// What an Output's window shows: its warped image if it has one, else `tex`.
fn window_texture<'a>(warped: &'a HashMap<ModuleId, OutputTex>, id: ModuleId, tex: &'a OutputTex) -> &'a wgpu::Texture {
    warped.get(&id).map_or(&tex.texture, |w| &w.texture)
}

fn main_texture(device: &wgpu::Device, size: [u32; 2]) -> OutputTex {
    OutputTex::new(device, size, MAIN, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING
        | wgpu::TextureUsages::COPY_SRC, "main")
}

impl Renderer {
    pub fn new(gpu: Gpu, format: Format) -> Self {
        let size = [format.width, format.height];
        let main = main_texture(&gpu.device, size);
        let readback = [ReadbackSet::new(), ReadbackSet::new()];
        let now = Instant::now();
        Self { gpu, clip_cache: FrameCache::new(DEFAULT_BUDGET), format, patch: Patch::default(), order: Vec::new(),
            feeds: HashMap::new(), slots: HashMap::new(),
            prev: HashMap::new(), swatches: HashMap::new(), audio: None, output_sound: OutputSound::default(), speaker: None,
            sounds: HashMap::new(), sound_clock: 0.0, out_sound: Vec::new(), main, outputs: Vec::new(), warped: HashMap::new(),
            atlas: None, main_preview: None, module_previews: false, show_main_preview: true, readback,
            full_readback: false, recording: Recording::Idle, finalizers: Vec::new(), offline: false, record_from: 0, recorded_sound: Vec::new(), midi: Vec::new(),
            osc: Vec::new(),
            events: Arc::default(), frame: 0, start: now,
            audio_device: SYSTEM_OUTPUT.to_owned(), shaders_hear: false, input_level: None, feed: AudioFeed::default(),
            last: now, frame_times: Vec::new(), frame_ms: 0.0, fonts: None, tempo: Tempo::new(DEFAULT_BPM, now), beats: 0.0 }
    }

    fn size(&self) -> [u32; 2] { [self.format.width, self.format.height] }

    fn push_event(&self, event: EngineEvent) {
        if let Ok(mut events) = self.events.lock() { events.push(event); }
    }

    /// Runs until `Shutdown` or until the messages end.
    pub fn run(mut self, messages: mpsc::Receiver<EngineMsg>, frames: async_channel::Sender<FrameBundle>) {
        let mut deadline = Instant::now();
        let mut export: Option<OfflineJob> = None;
        loop {
            loop {
                match messages.try_recv() {
                    Ok(EngineMsg::Shutdown) | Err(mpsc::TryRecvError::Disconnected) => return self.shutdown(),
                    Ok(EngineMsg::Export { path, timeline, loop_only, format }) => {
                        if export.is_some() { continue; }
                        match OfflineJob::start(&self, &path, timeline, loop_only, format) {
                            Ok(job) => export = Some(job),
                            Err(error) => self.push_event(EngineEvent::ExportFinished { path, error: Some(error), cancelled: false }),
                        }
                    }
                    Ok(EngineMsg::CancelExport) => {
                        if let Some(job) = export.take() {
                            self.push_event(job.cancel());
                            self.last = Instant::now();
                        }
                    }
                    Ok(EngineMsg::Midi(event)) if export.is_some() => {
                        export.as_mut().expect("active export").midi(event);
                    }
                    Ok(EngineMsg::Osc(message)) if export.is_some() => {
                        export.as_mut().expect("active export").osc(message);
                    }
                    Ok(EngineMsg::StartRecording(path) | EngineMsg::StartRecordingFromStart(path)) if export.is_some() => {
                        self.push_event(EngineEvent::RecordingStopped { path, error: Some("An export is running".into()) });
                    }
                    Ok(message) => self.handle(message),
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
            if let Some(mut job) = export.take() {
                match job.step() {
                    Ok(()) if !job.done() => {
                        if let Some(progress) = job.progress() { self.send_export_event(&frames, progress); }
                        export = Some(job);
                        continue;
                    }
                    result => {
                        self.send_export_event(&frames, job.finish(result));
                        self.last = Instant::now();
                        deadline = self.last;
                    }
                }
            }
            let started = Instant::now();
            // Start the pacing grid on the first recorded frame. Keeping the previous phase can delay every
            // source frame by almost one period relative to sound, even though both start at the same position.
            if let Some(anchor) = self.render_frame(&frames) { deadline = anchor; }
            self.frame_ms = started.elapsed().as_secs_f32() * 1000.0;
            let period = Duration::from_secs_f64(1.0 / f64::from(self.format.fps.max(1)));
            deadline += period;
            let now = Instant::now();
            if now > deadline + period {
                deadline = now;
            } else if deadline > now {
                std::thread::sleep(deadline - now);
            }
        }
    }

    fn send_export_event(&self, frames: &async_channel::Sender<FrameBundle>, event: EngineEvent) {
        // While the app is busy, keep only the newest progress update.
        if let Ok(mut events) = self.events.lock() {
            events.retain(|event| !matches!(event, EngineEvent::ExportProgress { .. }));
            events.push(event);
        }
        self.send_bundle(frames, Images {
            frame: self.frame, rendered: Instant::now(), outputs: Vec::new(), main_preview: None, previews: Vec::new(), recorded: None,
        });
    }

    fn shutdown(mut self) {
        if let Recording::Active(recorder) = std::mem::replace(&mut self.recording, Recording::Idle) { recorder.finish(); }
        // A file that is still being finished must not be cut by the process exiting.
        for thread in self.finalizers.drain(..) { let _ = thread.join(); }
    }

    fn handle(&mut self, message: EngineMsg) {
        match message {
            EngineMsg::Load(patch) => self.load(Arc::unwrap_or_clone(patch)),
            EngineMsg::SetParam { module, slot, value } => {
                if let Some(m) = self.patch.modules.iter_mut().find(|m| m.id == module) {
                    if let Some(v) = m.values.get_mut(usize::from(slot)) { *v = value; }
                }
            }
            EngineMsg::Media { module, action } => {
                if let Some(Slot { instance: Instance::Source { module, .. }, .. }) = self.slots.get_mut(&module) {
                    module.media_action(action);
                }
            }
            EngineMsg::SetFormat(format) => self.set_format(format),
            EngineMsg::FullReadback(on) => self.full_readback = on,
            EngineMsg::SetPreviews { modules, main } => {
                self.module_previews = modules;
                self.show_main_preview = main;
                if !modules {
                    self.atlas = None;
                    self.swatches.clear();
                }
                if !main { self.main_preview = None; }
            }
            EngineMsg::SetAudioDevice(device) => {
                self.audio_device = device;
                self.sync_audio();
            }
            EngineMsg::StartRecording(path) => self.start_recording(path),
            EngineMsg::StartRecordingFromStart(path) => self.start_recording_from_start(path),
            EngineMsg::StopRecording => self.stop_recording(),
            EngineMsg::Midi(event) => self.midi.push(event),
            EngineMsg::Osc(message) => self.osc.push(message),
            EngineMsg::SetTempo(tempo) => self.tempo = tempo,
            EngineMsg::Export { .. } | EngineMsg::CancelExport | EngineMsg::Shutdown => (),
        }
    }
    /// Bound the preroll wait without silently recording a missing first picture or sound block.
    const RESTART_WAIT: Duration = Duration::from_secs(5);

    /// Finishes a recorder's file on a helper thread; `split` when the recording goes on in another file.
    fn retire(&mut self, recorder: Recorder, split: bool) {
        self.finalizers.retain(|thread| !thread.is_finished());
        self.finalizers.extend(recorder.stop(self.events.clone(), split));
    }

    /// Ends what a new start replaces: a running file is finalized as a split, a waiting request is dropped.
    fn supersede_recording(&mut self) {
        if let Recording::Active(old) = std::mem::replace(&mut self.recording, Recording::Idle) { self.retire(old, true); }
    }

    fn start_recording(&mut self, path: std::path::PathBuf) {
        self.supersede_recording();
        self.begin_recording(path);
    }

    fn start_recording_from_start(&mut self, path: std::path::PathBuf) {
        self.supersede_recording();
        for slot in self.slots.values_mut() {
            if let Instance::Source { module, .. } = &mut slot.instance { module.restart(); }
        }
        self.recording = Recording::Pending { path, asked: Instant::now() };
    }

    fn stop_recording(&mut self) {
        match std::mem::replace(&mut self.recording, Recording::Idle) {
            Recording::Active(recorder) => self.retire(recorder, false),
            Recording::Pending { .. } => self.push_event(EngineEvent::RecordingCancelled),
            Recording::Idle => (),
        }
    }

    /// The path of the recording waiting for the movies to rewind, which no longer waits.
    fn take_pending(&mut self) -> Option<std::path::PathBuf> {
        match std::mem::replace(&mut self.recording, Recording::Idle) {
            Recording::Pending { path, .. } => Some(path),
            other => {
                self.recording = other;
                None
            }
        }
    }

    /// Starts the recorder; the state before is `Idle`.
    fn begin_recording(&mut self, path: std::path::PathBuf) {
        if let Some(source) = &mut self.audio { source.poll(); }
        let (audio_rate, waiting) = match &self.audio {
            None => (None, None),
            Some(AudioSource::Open(input)) => (Some(input.sample_rate), None),
            Some(AudioSource::Opening { .. }) => (None, Some("no sound: the audio input is still starting".to_owned())),
            Some(AudioSource::Failed { error, .. }) => (None, Some(format!("no sound: {error}"))),
        };
        match Recorder::start(&path, self.format, audio_rate) {
            Ok((recorder, note)) => {
                self.recording = Recording::Active(recorder);
                self.record_from = self.frame;
                self.push_event(EngineEvent::Recording { path, note: waiting.or(note) });
            }
            Err(error) => self.push_event(EngineEvent::RecordingStopped { path, error: Some(error) }),
        }
    }

    fn set_format(&mut self, format: Format) {
        if format == self.format { return; }
        let resized = [format.width, format.height] != self.size();
        self.format = format;
        if resized {
            let size = self.size();
            let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
            for m in &self.patch.modules {
                let Some(slot) = self.slots.get_mut(&m.id) else { continue };
                match &mut slot.instance {
                    Instance::Shader(s) => s.resize(&self.gpu, &m.def, size, &mut encoder),
                    Instance::Source { out, .. } => {
                        *out = OutputTex::field(&self.gpu.device, size);
                        clear(&mut encoder, &out.view, 0.0);
                    }
                    Instance::Blur { out, scratch } => {
                        *out = OutputTex::field(&self.gpu.device, size);
                        *scratch = BlurTextures::new(&self.gpu.device, size);
                    }
                    Instance::Text(text) => *text = TextInst::new(&self.gpu.device, size),
                    Instance::Model(model) => *model = ModelInst::new(&self.gpu.device, size),
                    _ => (),
                }
            }
            for prev in self.prev.values_mut() {
                *prev = OutputTex::field(&self.gpu.device, size);
                clear(&mut encoder, &prev.view, 0.0);
            }
            self.main = main_texture(&self.gpu.device, size);
            self.outputs.clear();
            self.warped.clear();
            self.gpu.queue.submit([encoder.finish()]);
        }
        if let Recording::Active(recorder) = &self.recording {
            let path = split_path(&recorder.path, format);
            self.start_recording(path);
        }
    }

    fn load(&mut self, patch: Patch) {
        let size = self.size();
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        let mut events = Vec::new();
        self.slots.retain(|id, _| patch.module(*id).is_some());
        for m in &patch.modules {
            if let Some(slot) = self.slots.get_mut(&m.id).filter(|s| s.kind == m.kind && s.revision == m.def.revision) {
                if slot.settings == m.settings { continue; }
                if m.def.native() == Some(Native::Timeline) && let Instance::Source { module, .. } = &mut slot.instance {
                    if slot.settings.get(TIMELINE_KEY) != m.settings.get(TIMELINE_KEY) {
                        module.set_timeline(Timeline::parse(m.setting(TIMELINE_KEY)));
                    }
                    if slot.settings.get(LOOP_KEY) != m.settings.get(LOOP_KEY) {
                        module.set_media_loop(m.setting(LOOP_KEY));
                    }
                    slot.settings.clone_from(&m.settings);
                    continue;
                }
                // A pad's new file reopens only that clip; the other seven keep playing or waiting.
                if m.def.native() == Some(Native::ClipBank) && let Instance::Source { module, .. } = &mut slot.instance {
                    for k in 0..CLIPS {
                        let key = clip_key(k);
                        if slot.settings.get(&key) != m.settings.get(&key) { module.set_clip(k, m.setting(&key)); }
                    }
                    slot.settings.clone_from(&m.settings);
                    continue;
                }
            }
            let (instance, result) = match m.def.native() {
                None => {
                    let (inst, result) = ShaderInst::new(&self.gpu, &m.def, size, &mut encoder);
                    (Instance::Shader(inst), result)
                }
                Some(Native::Output) => {
                    let warp = warp::parse(m.setting(WARP_KEY)).filter(|c| *c != warp::IDENTITY).and_then(|c| warp::quad_to_square(&c));
                    (Instance::Output { recording: 0.0, warp }, Ok(()))
                }
                Some(native @ (Native::Lfo | Native::Clock | Native::Audio | Native::Spectrum | Native::Midi | Native::Osc
                    | Native::OscOut)) => {
                    let (module, result) = natives::control(native, &m.settings_with_defaults()).expect("a control native");
                    (Instance::Control { module, outputs: vec![0.0; m.def.outputs.len()] }, result)
                }
                Some(native @ (Native::Camera | Native::Timeline | Native::ClipBank)) => {
                    let module = natives::source(native, &m.settings_with_defaults()).expect("a source native");
                    let out = OutputTex::field(&self.gpu.device, size);
                    clear(&mut encoder, &out.view, 0.0);
                    (Instance::Source { module, out, controls: vec![0.0; m.def.outputs.len()] }, Ok(()))
                }
                Some(Native::AudioMixer) => (Instance::AudioMixer, Ok(())),
                Some(Native::Blur) => {
                    let out = OutputTex::field(&self.gpu.device, size);
                    clear(&mut encoder, &out.view, 0.0);
                    (Instance::Blur { out, scratch: BlurTextures::new(&self.gpu.device, size) }, Ok(()))
                }
                Some(Native::Text) => (Instance::Text(TextInst::new(&self.gpu.device, size)), Ok(())),
                Some(Native::Model) => (Instance::Model(ModelInst::new(&self.gpu.device, size)), Ok(())),
            };
            let mut slot = Slot { kind: m.kind.clone(), revision: m.def.revision, settings: m.settings.clone(), instance,
                // A placeholder error, so a good instance reports `ModuleOk` and clears stale errors.
                error: Some(String::new()) };
            slot.report(m.id, result, &mut events);
            self.slots.insert(m.id, slot);
        }
        let plan = graph::plan(&patch);
        self.feeds = patch.cables.iter().enumerate().map(|(k, c)| {
            let feed = match patch.output_kind(c.from) {
                Some(PortKind::Control) => Feed::Control(c.from),
                Some(PortKind::Audio) => Feed::Sound(c.from),
                _ => Feed::Texture { from: c.from, back: plan.back_edges.contains(&k) },
            };
            (c.to, feed)
        }).collect();
        let back_sources: Vec<PortKey> = self.feeds.values().filter_map(|f| match *f {
            Feed::Texture { from, back: true } => Some(from),
            _ => None,
        }).collect();
        self.prev.retain(|key, _| back_sources.contains(key));
        for key in back_sources {
            self.prev.entry(key).or_insert_with(|| {
                let tex = OutputTex::field(&self.gpu.device, size);
                clear(&mut encoder, &tex.view, 0.0);
                tex
            });
        }
        self.order = plan.order;
        self.shaders_hear = patch.modules.iter().any(|m| m.def.audio && m.def.native().is_none());
        self.sounds.retain(|key, _| patch.module(key.0).is_some());
        self.patch = patch;
        self.sync_audio();
        self.gpu.queue.submit([encoder.finish()]);
        if let Ok(mut queue) = self.events.lock() { queue.extend(events); }
    }

    /// Opens the chosen audio input while anything listens: an Audio or Spectrum module, an audio shader, or the
    /// [`OUTPUT`] input, which hears the patch itself and plays it through the speakers.
    fn sync_audio(&mut self) {
        let hears_output = self.audio_device == OUTPUT;
        if !hears_output && !self.patch.modules.iter().any(|m| m.def.audio) {
            self.audio = None;
        } else if self.audio.as_ref().map(AudioSource::device) != Some(self.audio_device.as_str()) {
            self.audio = Some(AudioSource::open(&self.audio_device, &self.output_sound));
        }
        if !hears_output || self.offline {
            self.speaker = None;
        } else if self.speaker.is_none() {
            self.speaker = Some(Speaker::start());
        }
    }

    /// The block of sound an audio input jack hears, if it is patched.
    fn heard(&self, input: PortKey) -> Option<&[[f32; 2]]> {
        match self.feeds.get(&input) {
            Some(Feed::Sound(from)) => self.sounds.get(from).map(Vec::as_slice),
            _ => None,
        }
    }

    /// Sums the Audio Mixer's inputs, each times its gain, times the master gain.
    fn run_mixer(&mut self, id: ModuleId, def: &ModuleDef, values: &[f32], block: usize) {
        let master = self.modulated(id, def, values, 4);
        let mut out = self.sounds.remove(&(id, 0)).unwrap_or_default();
        out.clear();
        out.resize(block, [0.0; 2]);
        for j in 0..def.inputs.len() {
            let gain = self.modulated(id, def, values, j) * master;
            let Some(input) = self.heard((id, j as u8)) else { continue };
            for (o, i) in out.iter_mut().zip(input) {
                o[0] += i[0] * gain;
                o[1] += i[1] * gain;
            }
        }
        self.sounds.insert((id, 0), out);
    }

    fn main_audio_jack(&self) -> Option<PortKey> {
        let &id = self.patch.outputs().first()?;
        let module = self.patch.module(id)?;
        let slot = module.def.inputs.iter().position(|port| port.kind == PortKind::Audio)?;
        Some((id, slot as u8))
    }

    /// Sends the main Output's audio jack to the [`OUTPUT`] input and, while that is chosen, the speakers.
    fn send_output_sound(&mut self, block: usize) {
        let jack = self.main_audio_jack();
        let mut out = std::mem::take(&mut self.out_sound);
        out.clear();
        if let Some(sound) = jack.and_then(|key| self.heard(key)) { out.extend(sound.iter().take(block)); }
        out.resize(block, [0.0; 2]);
        self.output_sound.send(&out);
        if let Some(speaker) = &mut self.speaker { speaker.play(&out); }
        self.out_sound = out;
    }

    /// The view an input jack samples, or how it reads otherwise.
    fn jack(&self, input: PortKey, default: f32) -> (f32, f32, Option<(wgpu::TextureView, u64)>) {
        match self.feeds.get(&input) {
            Some(Feed::Control(from)) => (2.0, self.control(*from), None),
            Some(Feed::Texture { from, back }) => {
                let tex = if *back { self.prev.get(from) } else { self.slots.get(&from.0).and_then(|s| s.texture(from.1)) };
                match tex {
                    Some(tex) => (1.0, 0.0, Some((tex.view.clone(), tex.serial))),
                    None => (0.0, 0.0, None),
                }
            }
            // Sound never reaches a video jack: patching refuses it.
            Some(Feed::Sound(_)) | None => (0.0, default, None),
        }
    }

    fn control(&self, from: PortKey) -> f32 {
        self.slots.get(&from.0).and_then(|s| s.control(from.1)).unwrap_or(0.0)
    }

    /// A module's input jacks as control values: the value patched into each, `None` where none is.
    fn control_inputs(&self, id: ModuleId, def: &ModuleDef) -> Vec<Option<f32>> {
        (0..def.input_jack_count())
            .map(|j| match self.feeds.get(&(id, j as u8)) { Some(Feed::Control(from)) => Some(self.control(*from)), _ => None })
            .collect()
    }

    /// A native module's param: its knob, plus its CV jack's control value times the amount.
    fn modulated(&self, id: ModuleId, def: &ModuleDef, values: &[f32], param: usize) -> f32 {
        let p = &def.params[param];
        let Some(k) = def.cv_params().position(|(i, _)| i == param) else { return values[param] };
        let cv = match self.feeds.get(&(id, (def.inputs.len() + k) as u8)) { Some(Feed::Control(from)) => self.control(*from), _ => 0.0 };
        let amount = def.amount_slot(param).map_or(0.0, |s| values[s]);
        (values[param] + amount * cv * (p.max - p.min)).clamp(p.min, p.max)
    }

    fn run_blur(&mut self, id: ModuleId, def: &ModuleDef, values: &[f32], size: [u32; 2], encoder: &mut wgpu::CommandEncoder) {
        let (mode, _, view) = self.jack((id, 0), 0.0);
        let input = match view {
            Some((view, _)) if mode == 1.0 => (view, size),
            _ => (self.gpu.dummy.view.clone(), [1, 1]),
        };
        let params = BlurParams {
            radius: self.modulated(id, def, values, 0) * 64.0 * size[1] as f32 / 1080.0,
            glow: values[1] >= 0.5,
            amount: self.modulated(id, def, values, 2),
            threshold: values[3],
        };
        let Some(Slot { instance: Instance::Blur { out, scratch }, .. }) = self.slots.get(&id) else { return };
        self.gpu.blur.run(encoder, (&input.0, input.1), out, scratch, params);
    }

    fn run_text(&mut self, id: ModuleId, def: &ModuleDef, values: &[f32], size: [u32; 2], encoder: &mut wgpu::CommandEncoder) {
        // Sizes and positions are set for a 1080-line image.
        let scale = size[1] as f32 / 1080.0;
        let m = |p| self.modulated(id, def, values, p);
        let (shown, x, y, rotate, reveal) = (m(0) * scale, m(1), m(2), m(3), m(6));
        let Some(module) = self.patch.module(id) else { return };
        let fonts = self.fonts.get_or_insert_with(Fonts::new);
        let Some(Slot { instance: Instance::Text(inst), .. }) = self.slots.get_mut(&id) else { return };
        let params = TextParams { text: module.setting("text"), font: module.setting("font"), raster_size: values[0] * scale,
            size: shown, align: values[4].round() as usize, spacing: values[5],
            center: [(0.5 + x) * size[0] as f32, (0.5 - y) * size[1] as f32], rotate, reveal };
        self.gpu.text.run(encoder, fonts, inst, &params);
    }

    fn run_model(&mut self, id: ModuleId, def: &ModuleDef, values: &[f32], dt: f32, encoder: &mut wgpu::CommandEncoder)
        -> Result<(), String>
    {
        let m = |p| self.modulated(id, def, values, p);
        let params = ModelParams { rotate: [m(1), m(2), m(3)], scale: m(5), position: [m(6), m(7), m(8)], fov: values[9],
            mode: values[10].round() as usize, light: values[11] };
        let spin = m(4);
        let (mode, _, view) = self.jack((id, 0), 0.0);
        let texture = view.filter(|_| mode == 1.0).map(|(view, _)| view);
        let path = self.patch.module(id).map_or("", |m| m.setting("path"));
        let Some(Slot { instance: Instance::Model(inst), .. }) = self.slots.get_mut(&id) else { return Ok(()) };
        inst.spun = (inst.spun + spin * dt) % 1.0;
        self.gpu.model.run(encoder, inst, values[0].round() as usize, path, texture.as_ref(), &self.gpu.dummy.view, &params)
    }

    fn render_graph(&mut self, encoder: &mut wgpu::CommandEncoder, frame_time: FrameTime, block: usize, step: RenderStep)
        -> Vec<EngineEvent>
    {
        self.gpu.blitter.begin_frame();
        self.gpu.warper.begin_frame();
        self.gpu.blur.begin_frame();
        self.gpu.text.begin_frame();
        self.gpu.model.begin_frame();
        let size = self.size();
        let FrameTime { dt, time, .. } = frame_time;
        let mut events = Vec::new();
        let (hold, offline_dt, offline_sample_offset) = match step {
            RenderStep::Live { hold } => (hold, None, 0.0),
            RenderStep::Export { dt, sample_offset } => (false, Some(dt), sample_offset),
        };
        let audio_error = if self.offline { None } else { self.audio.as_ref().and_then(AudioSource::error).map(str::to_owned) };
        let speaker_error = self.speaker.as_ref().and_then(Speaker::error);
        let main_output = self.patch.outputs().first().copied();
        let recording = if matches!(self.recording, Recording::Active(_)) { 1.0 } else { 0.0 };
        for slot in self.slots.values_mut() {
            if let Instance::Output { recording: rec, .. } = &mut slot.instance { *rec = recording; }
        }
        for k in 0..self.order.len() {
            let id = self.order[k];
            let Some(module) = self.patch.module(id) else { continue };
            let def = module.def.clone();
            let values = module.values.clone();
            let Some(kind) = self.slots.get(&id).map(|s| match s.instance {
                Instance::Shader(_) => 0, Instance::Control { .. } => 1, Instance::Source { .. } => 2, Instance::Output { .. } => 3,
                Instance::Blur { .. } => 4, Instance::Text(_) => 5, Instance::Model(_) => 6, Instance::AudioMixer => 7,
            }) else { continue };
            match kind {
                0 => self.run_shader(id, &def, &values, time, size, encoder),
                1 => {
                    if self.offline && def.native() == Some(Native::OscOut) { continue; }
                    let inputs = self.control_inputs(id, &def);
                    let ear = def.inputs.iter().position(|p| p.kind == PortKind::Audio)
                        .and_then(|j| match self.feeds.get(&(id, j as u8)) { Some(Feed::Sound(from)) => Some(*from), _ => None });
                    let heard = ear.map(|from| self.sounds.get(&from).map_or(&[][..], Vec::as_slice));
                    let slot = self.slots.get_mut(&id).expect("slot exists");
                    let error = if let Instance::Control { module, outputs } = &mut slot.instance {
                        module.hear(heard);
                        module.process(&frame_time, &values, &inputs, outputs);
                        module.error()
                    } else { None };
                    // A patched audio jack does not need the audio input.
                    if def.native() == Some(Native::Audio) {
                        slot.report(id, audio_error.clone().filter(|_| heard.is_none()).map_or(Ok(()), Err), &mut events);
                    } else if def.native().is_some() {
                        slot.report(id, error.map_or(Ok(()), Err), &mut events);
                    }
                }
                3 => {
                    // The speakers play the main Output's sound.
                    if main_output == Some(id) && let Some(slot) = self.slots.get_mut(&id) {
                        slot.report(id, speaker_error.clone().map_or(Ok(()), Err), &mut events);
                    }
                }
                2 => {
                    let inputs = self.control_inputs(id, &def);
                    let source_frame = SourceFrame { gpu: &self.gpu, cache: &self.clip_cache, bpm: frame_time.bpm, samples: block,
                        hold, offline_dt, offline_sample_offset };
                    let slot = self.slots.get_mut(&id).expect("slot exists");
                    if let Instance::Source { module, out, controls } = &mut slot.instance {
                        let result = module.prepare(&source_frame, encoder, &values, &inputs, out, controls);
                        // Always drawn, so a file's sound keeps pace even while its jack is unpatched.
                        if let Some(j) = def.outputs.iter().position(|p| p.kind == PortKind::Audio) {
                            let mut sound = self.sounds.remove(&(id, j as u8)).unwrap_or_default();
                            sound.resize(block, [0.0; 2]);
                            module.sound(&mut sound);
                            self.sounds.insert((id, j as u8), sound);
                        }
                        let result = result.and_then(|()| {
                            if self.offline && let Some(error) = module.take_offline_error() { return Err(error); }
                            Ok(())
                        });
                        slot.report(id, result, &mut events);
                    }
                }
                4 => self.run_blur(id, &def, &values, size, encoder),
                5 => self.run_text(id, &def, &values, size, encoder),
                6 => {
                    let result = self.run_model(id, &def, &values, dt, encoder);
                    if let Some(slot) = self.slots.get_mut(&id) { slot.report(id, result, &mut events); }
                }
                7 => self.run_mixer(id, &def, &values, block),
                _ => (),
            }
        }
        self.send_output_sound(block);
        events
    }

    fn finish_graph(&mut self, encoder: &mut wgpu::CommandEncoder) {
        self.write_history(encoder);
        for (key, prev) in &self.prev {
            if let Some(src) = self.slots.get(&key.0).and_then(|s| s.texture(key.1)) {
                encoder.copy_texture_to_texture(src.texture.as_image_copy(), prev.texture.as_image_copy(), prev.texture.size());
            }
        }
        self.draw_outputs(encoder);
    }

    fn render_frame(&mut self, frames: &async_channel::Sender<FrameBundle>) -> Option<Instant> {
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f32().min(0.1);
        self.last = now;
        let time = now.duration_since(self.start).as_secs_f64();
        self.beats = self.tempo.beats(now);
        // Carry the fraction over so the audio matches the live clock.
        self.sound_clock += f64::from(dt) * f64::from(RATE);
        let block = self.sound_clock as usize;
        self.sound_clock -= block as f64;
        let size = self.size();
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        let recording_sound = matches!(&self.recording, Recording::Active(recorder) if recorder.records_audio());
        let record_patch_sound = self.audio_device == OUTPUT;
        self.recorded_sound.clear();
        let mut input = self.audio.as_mut().and_then(|source| { source.poll(); source.input() });
        let audio = input.as_mut().map(|input| input.analyze((recording_sound && !record_patch_sound).then_some(&mut self.recorded_sound)));
        self.input_level = audio.as_ref().map(|levels| levels.level);
        let rate = input.as_ref().map(|input| input.sample_rate);
        if self.shaders_hear { self.feed.update(input.as_deref(), audio, dt, time, &self.gpu); }
        if !record_patch_sound && let Some(recorder) = self.recording.active() {
            recorder.push_audio(rate.map(|rate| (self.recorded_sound.as_slice(), rate)), now);
        }
        let frame_time = FrameTime { dt, time, audio, midi: std::mem::take(&mut self.midi), osc: std::mem::take(&mut self.osc),
            beats: self.beats, bpm: self.tempo.bpm };
        let step = RenderStep::Live { hold: matches!(self.recording, Recording::Pending { .. }) };
        let events = self.render_graph(&mut encoder, frame_time, block, step);
        // Patch audio already ends at this frame's picture. Recording the analyser's ring would add one frame of latency.
        if record_patch_sound && recording_sound && let Some(recorder) = self.recording.active() {
            recorder.push_audio(Some((bytemuck::cast_slice(&self.out_sound), RATE)), now);
        }
        // Keep all sources at the start until both preroll and a first video readback slot are ready.
        let set = (self.frame % 2) as usize;
        let mut rendered = now;
        if let Recording::Pending { asked, .. } = &self.recording {
            let asked = *asked;
            let rewound = self.slots.values().all(|s| match &s.instance {
                Instance::Source { module, .. } => module.restarted(), _ => true,
            });
            if rewound && !self.readback[set].busy() {
                if let Some(path) = self.take_pending() { self.begin_recording(path); }
                if matches!(self.recording, Recording::Active(_)) {
                    rendered = Instant::now();
                    self.last = rendered;
                    self.sound_clock = 0.0;
                }
            } else if asked.elapsed() > Self::RESTART_WAIT {
                if let Some(path) = self.take_pending() {
                    self.push_event(EngineEvent::RecordingStopped { path, error: Some("Timeline sources did not rewind in time".into()) });
                }
            }
        }
        self.finish_graph(&mut encoder);
        let preview_frame = self.frame % 2 == 0;
        let recording = matches!(self.recording, Recording::Active(_));
        let copied = if !self.readback[set].busy() && (preview_frame || recording || self.full_readback) {
            let tiles = if preview_frame && self.module_previews && !self.order.is_empty() {
                self.draw_previews(&mut encoder)
            } else { Vec::new() };
            let atlas = self.atlas.as_ref().filter(|_| !tiles.is_empty()).map(|atlas| (&atlas.texture, tiles));
            let preview = if preview_frame && self.show_main_preview {
                let preview = self.main_preview.get_or_insert_with(|| main_texture(&self.gpu.device, MAIN_PREVIEW));
                self.gpu.blitter.blit(&mut encoder, &self.main.view, self.main.size, preview.target(), None, Fit::Contain);
                Some(&preview.texture)
            } else { None };
            // The main output goes first; recording reads only it back. The windows show warped images; recordings never do.
            let main_id = self.patch.outputs().first().copied().unwrap_or(PATCH);
            let main = if self.full_readback { Some((main_id, window_texture(&self.warped, main_id, &self.main), size)) }
                else if recording { Some((main_id, &self.main.texture, size)) }
                else { None };
            let others = self.outputs.iter().filter(|_| self.full_readback)
                .map(|(id, tex)| (*id, window_texture(&self.warped, *id, tex), size));
            let request = Request {
                frame: self.frame,
                rendered,
                atlas,
                preview,
                outputs: main.into_iter().chain(others).collect(),
                recorded: (recording && self.full_readback && self.warped.contains_key(&main_id)).then_some((&self.main.texture, size)),
            };
            self.readback[set].copy(&self.gpu.device, &mut encoder, request)
        } else { false };
        self.gpu.queue.submit([encoder.finish()]);
        if copied { self.readback[set].map(); }
        let _ = self.gpu.device.poll(wgpu::PollType::Poll);
        if let Ok(mut queue) = self.events.lock() { queue.extend(events); }
        self.frame_times.push(now);
        self.frame_times.retain(|t| now.duration_since(*t) < Duration::from_secs(1));
        self.collect(frames, now);
        self.frame += 1;
        (rendered != now).then_some(rendered)
    }

    fn run_shader(&mut self, id: ModuleId, def: &ModuleDef, values: &[f32], time: f64, size: [u32; 2], encoder: &mut wgpu::CommandEncoder) {
        let mut u = [[0.0f32; 4]; UNIFORM_SLOTS];
        let (w, h) = (size[0] as f32, size[1] as f32);
        u[0] = [w, h, (time % 3600.0) as f32, w / h];
        // 4096 beats is a whole number of bars and 16-beat phrases, so the wrap keeps them aligned.
        u[TEMPO_SLOT] = [(self.beats % 4096.0) as f32, self.tempo.bpm, 0.0, 0.0];
        let mut views = Vec::new();
        let mut trigger = 0.0;
        for j in 0..def.input_jack_count() {
            let default = def.inputs.get(j).map_or(0.0, |p| p.default);
            let (mode, constant, view) = self.jack((id, j as u8), default);
            u[JACK_SLOT + j] = [mode, constant, default, 0.0];
            // Triggers come from control outputs (Audio beat, MIDI gate): video jacks never fire.
            if j == 0 && mode == 2.0 { trigger = constant; }
            views.push(view.unwrap_or_else(|| (self.gpu.dummy.view.clone(), self.gpu.dummy.serial)));
        }
        for (i, p) in def.params.iter().enumerate() {
            let amount = def.amount_slot(i).map_or(0.0, |s| values[s]);
            u[PARAM_SLOT + i] = [values[i], amount, p.min, p.max];
        }
        if def.audio { u[AUDIO_SLOT..AUDIO_SLOT + 2].copy_from_slice(&self.feed.uniforms); }
        let gpu = &self.gpu;
        let Some(Slot { instance: Instance::Shader(inst), .. }) = self.slots.get_mut(&id) else { return };
        if let Some(ring) = &inst.history { u[1] = [self.frame as f32, ring.head as f32, ring.frames() as f32, 0.0]; }
        else { u[1] = [self.frame as f32, 0.0, 0.0, 0.0]; }
        if def.family == Some(Family::Trigger) {
            let t = &mut inst.triggers;
            let high = trigger >= 0.5;
            if high && !t.high {
                t.count = t.count.wrapping_add(1);
                t.times.rotate_right(1);
                t.times[0] = time;
            }
            t.high = high;
            let age = |k: usize| ((time - t.times[k]) as f32).min(NEVER);
            u[TRIGGER_SLOT] = [t.count as f32, 0.0, 0.0, 0.0];
            u[TRIGGER_SLOT + 1] = [age(0), age(1), age(2), age(3)];
            u[TRIGGER_SLOT + 2] = [age(4), age(5), age(6), age(7)];
        }
        gpu.queue.write_buffer(&inst.uniforms, 0, bytemuck::cast_slice(&u));
        let mut key: Vec<u64> = views.iter().map(|(_, serial)| *serial).collect();
        if let Some(ring) = &inst.history { key.push(ring.serial); }
        if inst.cache.as_ref().is_none_or(|(cached, _)| *cached != key) {
            let mut entries: Vec<_> = views.iter().enumerate().map(|(j, (view, _))| wgpu::BindGroupEntry {
                binding: j as u32, resource: wgpu::BindingResource::TextureView(view),
            }).collect();
            if let Some(ring) = &inst.history {
                entries.push(wgpu::BindGroupEntry { binding: HISTORY_BINDING, resource: wgpu::BindingResource::TextureView(&ring.array) });
            }
            let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("vb textures"), layout: &inst.textures, entries: &entries });
            inst.cache = Some((key, group));
        }
        let targets: Vec<&wgpu::TextureView> = inst.outputs.iter().map(|o| &o.view).collect();
        let (background, pipeline, vertices, instances) = match def.geometry {
            Some(g) => {
                let vertices = shader::draw_count(g.primitive, g.vertices.resolve(values).min(MAX_VERTICES));
                let pipeline = if values[g.blend] >= 0.5 { &inst.over } else { &inst.pipeline };
                (f64::from(values[g.background]), pipeline, vertices, g.instances.resolve(values).min(MAX_VERTICES))
            }
            None => (0.0, &inst.pipeline, 3, 1),
        };
        let clear = wgpu::Color { r: background, g: background, b: background, a: 1.0 };
        let mut pass = begin_pass(encoder, &targets, wgpu::LoadOp::Clear(clear));
        if let (Some(pipeline), Some((_, group))) = (pipeline, &inst.cache) {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &inst.group0, &[]);
            pass.set_bind_group(1, group, &[]);
            pass.draw(0..vertices, 0..instances);
        }
    }

    /// Records this frame into every history ring.
    fn write_history(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let mut writes = Vec::new();
        for m in &self.patch.modules {
            let Some((source, index, _)) = shader::history_source(&m.def) else { continue };
            let Some(Slot { instance: Instance::Shader(inst), .. }) = self.slots.get(&m.id) else { continue };
            let what = match source {
                HistorySource::Output(_) => inst.outputs.get(index).map(|o| (1.0, 0.0, Some((o.view.clone(), o.size)))),
                HistorySource::Input(_) => {
                    let default = m.def.inputs.get(index).map_or(0.0, |p| p.default);
                    let (mode, constant, view) = self.jack((m.id, index as u8), default);
                    let size = self.size();
                    Some((mode, constant, view.map(|(v, _)| (v, size))))
                }
            };
            if let Some(what) = what { writes.push((m.id, what)); }
        }
        let gpu = &self.gpu;
        for (id, (_, constant, view)) in writes {
            let Some(Slot { instance: Instance::Shader(inst), .. }) = self.slots.get_mut(&id) else { continue };
            let Some(ring) = &mut inst.history else { continue };
            let layer = &ring.layers[ring.head as usize];
            match view {
                Some((view, size)) => {
                    let target = Target { view: layer, format: ring.format, size: [ring.texture.width(), ring.texture.height()] };
                    gpu.blitter.blit(encoder, &view, size, target, None, Fit::Stretch);
                }
                None => clear(encoder, layer, constant),
            }
            ring.head = (ring.head + 1) % ring.frames();
        }
    }

    /// Grades each Output module's input into its full-resolution image.
    fn draw_outputs(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let outputs = self.patch.outputs();
        let ids = if self.offline { &outputs[..outputs.len().min(1)] } else { &outputs };
        let size = self.size();
        let draws: Vec<_> = ids.iter().filter_map(|&id| {
            let m = self.patch.module(id)?;
            let (mode, constant, view) = self.jack((id, 0), 0.0);
            Some((id, mode, constant, view, [0, 1, 2].map(|p| self.modulated(id, &m.def, &m.values, p))))
        }).collect();
        self.outputs.retain(|(id, _)| ids.get(1..).is_some_and(|rest| rest.contains(id)));
        for &id in ids.iter().skip(1) {
            if !self.outputs.iter().any(|(o, _)| *o == id) { self.outputs.push((id, main_texture(&self.gpu.device, size))); }
        }
        if draws.is_empty() { clear(encoder, &self.main.view, 0.0); }
        for (k, (id, mode, constant, view, grade)) in draws.into_iter().enumerate() {
            let target = if k == 0 { &self.main } else { &self.outputs.iter().find(|(o, _)| *o == id).expect("added above").1 };
            match view {
                Some((view, _)) if mode == 1.0 => self.gpu.blitter.blit_graded(encoder, &view, size, target.target(), grade),
                _ => clear(encoder, &target.view, if mode == 2.0 { constant * grade[0] } else { 0.0 }),
            }
        }
        if self.offline { return; }
        let warps: Vec<(ModuleId, [[f32; 3]; 3])> = ids.iter().filter_map(|id| match self.slots.get(id)?.instance {
            Instance::Output { warp: Some(m), .. } => Some((*id, m)),
            _ => None,
        }).collect();
        self.warped.retain(|id, _| warps.iter().any(|(w, _)| w == id));
        for (id, m) in warps {
            let source = if ids.first() == Some(&id) { &self.main } else {
                let Some((_, tex)) = self.outputs.iter().find(|(o, _)| *o == id) else { continue };
                tex
            };
            let warped = self.warped.entry(id).or_insert_with(|| main_texture(&self.gpu.device, size));
            self.gpu.warper.draw(encoder, &source.view, warped.target(), m);
        }
    }

    /// Draws every module output into the atlas, in plan order.
    fn draw_previews(&mut self, encoder: &mut wgpu::CommandEncoder) -> Vec<PortKey> {
        let mut tiles = Vec::new();
        let atlas = self.atlas.get_or_insert_with(|| main_texture(&self.gpu.device, ATLAS)).target();
        for id in &self.order {
            let (Some(module), Some(slot)) = (self.patch.module(*id), self.slots.get(id)) else { continue };
            for k in 0..module.def.outputs.len() as u8 {
                if tiles.len() >= MAX_TILES { return tiles; }
                let key = (*id, k);
                let rect = Some(tile_rect(tiles.len()));
                if let Some(tex) = slot.texture(k) {
                    self.gpu.blitter.blit(encoder, &tex.view, tex.size, atlas, rect, Fit::Contain);
                } else if let Some(value) = slot.control(k) {
                    let swatch = self.swatches.entry(key).or_insert_with(|| OutputTex::upload(&self.gpu.device, [1, 1]));
                    let byte = (value.clamp(0.0, 1.0) * 255.0).round() as u8;
                    swatch.write_rgba(&self.gpu.queue, &[byte, byte, byte, 255], 4);
                    self.gpu.blitter.blit(encoder, &swatch.view, [1, 1], atlas, rect, Fit::Stretch);
                } else {
                    continue;
                }
                tiles.push(key);
            }
        }
        self.swatches.retain(|key, _| tiles.contains(key));
        tiles
    }

    /// Sends finished readbacks, oldest first, or a UI update without images.
    fn collect(&mut self, frames: &async_channel::Sender<FrameBundle>, now: Instant) {
        let idle = self.readback.iter().all(|set| !set.busy());
        let mut order = [0usize, 1];
        order.sort_by_key(|&s| self.readback[s].copied_frame().unwrap_or(u64::MAX));
        for set in order {
            let Some(images) = self.readback[set].collect(self.module_previews, self.show_main_preview) else { continue };
            // The main output comes first; it is the one recorded, unwarped.
            let recorded = images.recorded.as_ref().or(images.outputs.first().map(|(_, image)| image));
            let mut slow = None;
            if let (Recording::Active(recorder), Some(main), true) = (&mut self.recording, recorded, images.frame >= self.record_from) {
                if [main.width(), main.height()] == [recorder.format.width, recorder.format.height] {
                    slow = recorder.push_video(main.as_raw(), images.rendered).map(|note| (recorder.path.clone(), note));
                }
            }
            if let Some((path, note)) = slow {
                self.push_event(EngineEvent::Recording { path, note: Some(note.into()) });
            }
            let failed = match &self.recording {
                Recording::Active(recorder) => recorder.error().map(|error| (recorder.path.clone(), error)),
                _ => None,
            };
            if let Some((path, error)) = failed {
                // The pipeline has failed; finishing it would only wait for an end that never comes.
                if let Recording::Active(recorder) = std::mem::replace(&mut self.recording, Recording::Idle) { recorder.abort(); }
                self.push_event(EngineEvent::RecordingStopped { path, error: Some(error) });
            }
            self.send_bundle(frames, images);
        }
        // Full-resolution buffers nothing asks for any more go; a set with copies in flight keeps them.
        let recording = matches!(self.recording, Recording::Active(_));
        let (outputs, record) = (self.full_readback || recording, recording && self.full_readback && !self.warped.is_empty());
        for set in &mut self.readback { set.release(outputs, record); }
        // With no copies to wait for, keep the UI's usual every-other-frame cadence.
        if idle && self.frame % 2 == 0 {
            self.send_bundle(frames, Images {
                frame: self.frame, rendered: now, outputs: Vec::new(), main_preview: None, previews: Vec::new(), recorded: None,
            });
        }
    }

    fn send_bundle(&self, frames: &async_channel::Sender<FrameBundle>, images: Images) {
        let events = self.events.lock().map(|mut e| std::mem::take(&mut *e)).unwrap_or_default();
        let bundle = FrameBundle {
            outputs: images.outputs,
            main_preview: images.main_preview,
            previews: images.previews,
            // Control values, and the loudness of each sound, for meters and lit jacks.
            controls: self.patch.modules.iter().flat_map(|m| {
                let slot = self.slots.get(&m.id);
                m.def.outputs.iter().enumerate().filter(|(_, port)| port.kind == PortKind::Control)
                    .filter_map(move |(k, _)| slot.and_then(|s| s.control(k as u8)).map(|value| ((m.id, k as u8), value)))
            }).chain(self.sounds.iter().map(|(key, sound)| {
                (*key, sound.iter().fold(0.0f32, |peak, [l, r]| peak.max(l.abs()).max(r.abs())).min(1.0))
            })).collect(),
            media: self.slots.iter().filter_map(|(&id, slot)| match &slot.instance {
                Instance::Source { module, .. } => module.media_state().map(|state| (id, state)),
                _ => None,
            }).collect(),
            stats: Stats { fps: self.frame_times.len() as f32, frame_ms: self.frame_ms, frame: images.frame, input: self.input_level },
            events,
        };
        if let Err(error) = frames.try_send(bundle) {
            let bundle = error.into_inner();
            if let Ok(mut queue) = self.events.lock() {
                let newer = std::mem::replace(&mut *queue, bundle.events);
                queue.extend(newer);
            }
        }
    }
}
