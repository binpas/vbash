// SPDX-License-Identifier: GPL-3.0-only

use std::{path::{Path, PathBuf}, time::{Duration, Instant}};

use vbash_core::{def::Native, patch::{ModuleId, Patch}, timeline::{Timeline, LANES, LOOP_KEY, TIMELINE_KEY}};

use crate::{natives::{audio::RATE, FrameTime}, readback::Request, reader::{self, FrameCache}, record::ExportMovie,
    EngineEvent, Format, MediaAction};

use super::{Gpu, Instance, MidiEvent, OscMessage, RenderStep, Renderer};

/// A fresh graph on the same device; exporting never seeks the live patch or reuses its feedback.
pub(super) struct OfflineJob {
    render: Renderer,
    movie: ExportMovie,
    path: PathBuf,
    start: f64,
    total: u64,
    samples: u64,
    next_progress: Instant,
}

impl OfflineJob {
    pub(super) fn start(live: &Renderer, path: &Path, guide: ModuleId, loop_only: bool, format: Format) -> Result<Self, String> {
        if live.recorder.is_some() || live.pending_recording.is_some() { return Err("Stop recording before exporting".into()); }
        let limit = live.gpu.device.limits().max_texture_dimension_2d;
        if [format.width, format.height].into_iter().any(|n| n == 0 || n % 2 != 0 || n > limit) || !(1..=240).contains(&format.fps) {
            return Err(format!("Export requires even dimensions from 2 to {limit} pixels and 1–240 fps"));
        }
        if live.patch.outputs().is_empty() { return Err("Add an Output before exporting".into()); }
        let (start, end) = export_range(&live.patch, guide, loop_only, &live.clip_cache)?;
        let duration = end - start;
        // Count frame starts strictly inside the range. Discard round-off at an exact frame boundary.
        let ticks = duration * f64::from(format.fps);
        let total = (ticks - 1e-9).ceil().max(1.0);
        let samples = (duration * f64::from(RATE) - 1e-7).ceil().max(1.0);
        // The MP4 clock and the audio sample index both need to represent the duration.
        if duration * 1e9 >= u64::MAX as f64 { return Err("The export range is too long".into()); }

        let gpu = Gpu::new(live.gpu.device.clone(), live.gpu.queue.clone());
        let mut render = Renderer::new(gpu, format);
        render.clip_cache = live.clip_cache.clone();
        render.offline = true;
        render.audio_device.clone_from(&live.audio_device);
        let mut patch = live.patch.clone();
        if !loop_only && let Some(module) = patch.modules.iter_mut().find(|m| m.id == guide) {
            module.settings.remove(LOOP_KEY);
        }
        render.tempo.bpm = patch.bpm;
        render.load(patch);
        let events = render.events.lock().map(|mut events| std::mem::take(&mut *events)).unwrap_or_default();
        check_events(&render.patch, events)?;
        for module in &render.patch.modules {
            if module.def.native() == Some(Native::Timeline)
                && let Some(slot) = render.slots.get_mut(&module.id)
                && let Instance::Source { module, .. } = &mut slot.instance
            {
                module.media_action(MediaAction::Seek(start));
            }
        }
        let audio = render.main_audio_jack().is_some_and(|jack| matches!(render.feeds.get(&jack), Some(super::Feed::Sound(_))));
        let movie = ExportMovie::start(path, format, audio)?;
        Ok(Self { render, movie, path: path.to_owned(), start, total: total as u64, samples: samples as u64, next_progress: Instant::now() })
    }

    pub(super) fn midi(&mut self, event: MidiEvent) { self.render.midi.push(event); }
    pub(super) fn osc(&mut self, message: OscMessage) { self.render.osc.push(message); }

    pub(super) fn step(&mut self) -> Result<(), String> {
        let render = &mut self.render;
        let frame = render.frame;
        let fps = u128::from(render.format.fps);
        let rate = u128::from(RATE);
        let boundary = |frame| (u128::from(frame) * rate).div_ceil(fps);
        let sample = boundary(frame);
        let block = boundary(frame + 1).min(u128::from(self.samples)).saturating_sub(sample) as usize;
        let sample_offset = (sample * fps - u128::from(frame) * rate) as f64 / (fps * rate) as f64;
        let dt = 1.0 / fps as f64;
        let time = self.start + frame as f64 * dt;
        let bpm = render.tempo.bpm;
        render.beats = time * f64::from(bpm) / 60.0;
        let elapsed = if frame == 0 { 0.0 } else { dt as f32 };
        let mut input = render.audio.as_mut().and_then(|source| { source.poll(); source.input() });
        let audio = input.as_mut().map(|input| input.analyze(None));
        if render.shaders_hear { render.feed.update(input.as_deref(), audio, elapsed, time, &render.gpu); }
        let clock = FrameTime { dt: elapsed, time, beats: render.beats, bpm, audio, midi: std::mem::take(&mut render.midi),
            osc: std::mem::take(&mut render.osc) };
        let mut encoder = render.gpu.device.create_command_encoder(&Default::default());
        let events = render.render_graph(&mut encoder, clock, block, RenderStep::Export { dt, sample_offset });
        check_events(&render.patch, events)?;
        render.finish_graph(&mut encoder);
        let size = render.size();
        let read = &mut render.readback[0];
        read.copy(&render.gpu.device, &mut encoder, Request {
            frame, rendered: Instant::now(), atlas: None, preview: None, outputs: Vec::new(),
            recorded: Some((&render.main.texture, size)),
        });
        let submission = render.gpu.queue.submit([encoder.finish()]);
        read.map();
        render.gpu.device.poll(wgpu::PollType::Wait { submission_index: Some(submission), timeout: Some(Duration::from_secs(10)) })
            .map_err(|error| format!("Waiting for export frame {}: {error}", frame + 1))?;
        let image = read.collect(false, false).and_then(|images| images.recorded)
            .ok_or_else(|| format!("Cannot read export frame {} from the GPU", frame + 1))?;
        self.movie.push(frame, image.into_raw(), &render.out_sound)?;
        render.frame += 1;
        Ok(())
    }

    pub(super) fn done(&self) -> bool { self.render.frame == self.total }

    pub(super) fn progress(&mut self) -> Option<EngineEvent> {
        let now = Instant::now();
        if now < self.next_progress { return None; }
        self.next_progress = now + Duration::from_millis(100);
        Some(EngineEvent::ExportProgress { completed: self.render.frame, total: self.total })
    }

    pub(super) fn finish(self, result: Result<(), String>) -> EngineEvent {
        let Self { path, movie, .. } = self;
        let error = result.and_then(|()| movie.finish()).err();
        EngineEvent::ExportFinished { path, error, cancelled: false }
    }

    pub(super) fn cancel(self) -> EngineEvent {
        EngineEvent::ExportFinished { path: self.path, error: None, cancelled: true }
    }
}

fn check_events(patch: &Patch, events: Vec<EngineEvent>) -> Result<(), String> {
    for event in events {
        if let EngineEvent::ModuleError { module, message } = event {
            let name = patch.module(module).map_or("Module", |module| module.def.name.as_str());
            return Err(format!("{name}: {message}"));
        }
    }
    Ok(())
}

fn export_range(patch: &Patch, guide: ModuleId, loop_only: bool, cache: &FrameCache) -> Result<(f64, f64), String> {
    let module = patch.module(guide).filter(|m| m.def.native() == Some(Native::Timeline)).ok_or("Select a Timeline to export")?;
    let timeline = Timeline::parse(module.setting(TIMELINE_KEY));
    let clips = timeline.lanes.iter().take(LANES).flat_map(|lane| &lane.clips);
    if clips.clone().next().is_none() { return Err("The selected Timeline has no clips".into()); }
    let marker = |s: &str| s.parse::<f64>().ok().filter(|t| t.is_finite() && *t >= 0.0);
    let (start, out) = if loop_only {
        let (start, end) = module.setting(LOOP_KEY).split_once(',').unwrap_or_default();
        (marker(start).unwrap_or(0.0), marker(end))
    } else { (0.0, None) };
    let mut extent: f64 = 0.0;
    for clip in clips {
        if let Some(end) = clip.end_at(patch.bpm) {
            extent = extent.max(end);
        } else if let Some(out) = out {
            // A marked Out bounds even an open-ended still.
            extent = extent.max(out);
        } else {
            let info = reader::open(Path::new(&clip.path), cache)?;
            let length = info.info().duration.map(|ns| ns as f64 / 1e9);
            let end = clip.end_with_source(patch.bpm, length)
                .ok_or_else(|| format!("Set a clip length or Loop Out to export {}", clip.path))?;
            extent = extent.max(end);
        }
    }
    let end = out.map_or(extent, |out| extent.min(out));
    if !end.is_finite() || end <= start { return Err("The Timeline export range is empty".into()); }
    Ok((start, end))
}
