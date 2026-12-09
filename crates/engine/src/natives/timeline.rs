// SPDX-License-Identifier: GPL-3.0-only

//! Timeline and Clip Bank share a sample clock. A patched lane advances independently on that clock.

use std::path::Path;

use vbash_core::timeline::{Clip, Timeline, LANES};

use super::{audio::RATE, SourceFrame, SourceModule};
use crate::{gpu::{clear, Fit, Gpu, OutputTex}, reader::{self, FrameCache, MediaInfo, MediaReader, Prefetcher, VideoFrame}, MediaAction, MediaState};

const HZ: f64 = RATE as f64;
const LOOKAHEAD: f64 = 0.25;
const MIN_LOOP: f64 = 0.02;
const TIME_EPSILON: f64 = 1e-10;
const END: usize = 2;
const FIRST_LANE_CONTROL: usize = 2;
const FIRST_LANE_STATUS: usize = 3;
const MAX_SPEED: f64 = 4.0;
/// The middle of a normal 0..1 control signal is unity.
const UNITY_VOLTAGE: f64 = 0.5;

fn lane_speed(master: f64, voltage: Option<f32>) -> f64 {
    voltage.map_or(master, |v| {
        let multiplier = (f64::from(v) / UNITY_VOLTAGE).max(0.0);
        (master * multiplier.min(MAX_SPEED)).min(MAX_SPEED)
    })
}

fn ns(seconds: f64) -> i64 { (seconds * 1e9).round() as i64 }
fn seconds(ns: i64) -> f64 { ns as f64 / 1e9 }

fn wrap_offset(offset: f64, period: f64) -> f64 {
    let phase = offset.rem_euclid(period);
    if period - phase < TIME_EPSILON { 0.0 } else { phase }
}

#[derive(Clone, Copy, Default)]
struct Range { start: f64, end: Option<f64> }

impl Range {
    fn parse(setting: &str) -> Self {
        let (start, end) = setting.split_once(',').unwrap_or_default();
        let start = start.parse::<f64>().ok().filter(|s| s.is_finite()).unwrap_or_default().max(0.0);
        let end = end.parse::<f64>().ok().filter(|s| s.is_finite()).map(|s| s.max(0.0));
        Self { start, end }
    }

    fn within(self, duration: Option<f64>) -> Self {
        let end = self.end.map(|end| duration.map_or(end, |d| d.min(end)));
        if end.or(duration).is_some_and(|end| end - self.start < MIN_LOOP) { Self::default() }
        else { Self { start: self.start, end } }
    }

    fn contains(self, at: f64) -> bool { at >= self.start && self.end.is_none_or(|end| at < end) }

    fn advance(self, at: f64, distance: f64) -> (f64, bool) {
        let to = at + distance;
        match self.end.filter(|&end| to >= end - TIME_EPSILON && end > self.start) {
            Some(end) => (self.start + wrap_offset(to - end, end - self.start), true),
            None => (to, false),
        }
    }

    /// The picture at `from` and the half-open interval traversed by this audio block.
    fn visits(self, span: Span, from: f64, distance: f64) -> bool {
        let to = from + distance;
        let end = self.end.unwrap_or(f64::INFINITY);
        let overlaps = |start: f64, stop: f64| start.max(span.start) < stop.min(span.active_end());
        span.intersects(from, from) || overlaps(from, to.min(end))
            || (to > end && overlaps(self.start, (self.start + to - end).min(end)))
    }

    fn horizon(self, from: f64, distance: f64, speed: f64) -> Horizon {
        let lead = distance + LOOKAHEAD * speed;
        let ahead = from + lead;
        let before_out = |at: f64| self.end.map_or(at, |end| at.min(end - 1e-9));
        let last = from + distance;
        let after_wrap = self.end.filter(|&end| speed > 0.0 && ahead >= end)
            .map(|end| (self.start + (last - end).max(0.0), self.start + ahead - end));
        Horizon { lead, last: before_out(last).max(from), ahead: before_out(ahead),
            after_wrap: after_wrap.map(|(last, ahead)| (before_out(last), before_out(ahead))) }
    }
}

struct Horizon {
    lead: f64,
    last: f64,
    ahead: f64,
    after_wrap: Option<(f64, f64)>,
}

#[derive(Clone, Copy)]
struct Span {
    start: f64,
    /// Placement end, which may include silent/transparent time beyond a non-looped source.
    end: f64,
    source_in: f64,
    source_out: f64,
    speed: f64,
    looping: bool,
    phase: f64,
}

impl Span {
    fn new(clip: &Clip, info: Option<&MediaInfo>, bpm: f32) -> Self {
        let start = clip.start_at(bpm);
        let source_in = clip.offset.max(0.0);
        let file_end = info.and_then(|info| info.duration).map_or(f64::INFINITY, seconds);
        let source_out = clip.source_out.unwrap_or(file_end).min(file_end).max(source_in);
        let speed = clip.rate();
        let end = if clip.length.is_some() { clip.end_at(bpm).expect("explicit length") }
            else { start + (source_out - source_in) / speed };
        Self { start, end, source_in, source_out, speed, phase: clip.loop_phase,
            looping: clip.loop_source && source_out.is_finite() && source_out > source_in }
    }

    fn active_end(self) -> f64 {
        if self.looping { self.end }
        else { self.end.min(self.start + (self.source_out - self.source_in) / self.speed) }
    }

    fn intersects(self, from: f64, to: f64) -> bool {
        self.start <= to + TIME_EPSILON && from.max(self.start) < self.active_end()
    }

    fn source_at(self, at: f64) -> f64 {
        let offset = (at - self.start).max(0.0) * self.speed;
        self.source_in + if self.looping { wrap_offset(self.phase + offset, self.source_out - self.source_in) } else { offset }
    }

    fn crossed_source_loop(self, from: f64, to: f64) -> bool {
        if !self.looping { return false; }
        let width = self.source_out - self.source_in;
        let lap = |at: f64| ((self.phase + (at - self.start + TIME_EPSILON) * self.speed) / width).floor();
        lap(from) != lap(to)
    }
}

#[derive(Default)]
struct ClipRead {
    worker: Option<Prefetcher>,
    offline: Option<Box<dyn MediaReader>>,
    info: Option<MediaInfo>,
    error: Option<String>,
    texture: Option<OutputTex>,
    shown: Option<(i64, i64)>,
    asked: Option<i64>,
}

impl ClipRead {
    fn activate(&mut self, path: &str, cache: &FrameCache, wanted: bool) {
        if !wanted {
            self.worker = None;
            self.texture = None;
            self.invalidate_picture();
        } else if self.worker.is_none() && self.error.is_none() {
            match Prefetcher::spawn(Path::new(path), cache) {
                Ok(worker) => self.worker = Some(worker),
                Err(error) => self.error = Some(error),
            }
        }
        if let Some(worker) = &self.worker {
            if self.info.is_none() { self.info = worker.info(); }
            if self.error.is_none() { self.error = worker.error(); }
        }
    }

    fn open_offline(&mut self, path: &str, cache: &FrameCache) -> Result<(), String> {
        if self.offline.is_none() {
            let reader = reader::open(Path::new(path), cache)?;
            self.info = Some(reader.info().clone());
            self.offline = Some(reader);
        }
        Ok(())
    }

    fn close_offline(&mut self) {
        if self.offline.take().is_some() {
            self.texture = None;
            self.invalidate_picture();
        }
    }

    fn invalidate_picture(&mut self) { self.shown = None; self.asked = None; }

    fn video_time(&self, at: f64) -> i64 {
        let at = ns(at);
        self.info.as_ref().and_then(|i| i.duration).map_or(at, |duration| at.min((duration - 1).max(0)))
    }

    fn prefetch(&self, video: Option<(f64, f64)>, audio: f64, audio_lead: f64, prime: Option<f64>) {
        let (Some(worker), Some(info)) = (&self.worker, &self.info) else { return };
        if let Some((at, ahead)) = video.filter(|_| info.video.is_some()) {
            let time = self.video_time(at);
            let end = self.video_time(at + ahead);
            worker.want(time, end.saturating_sub(time));
            if let Some(target) = prime { worker.prime_video(self.video_time(target)); }
        }
        if info.audio {
            worker.want_audio_span(ns(audio), ns(audio_lead));
            if let Some(target) = prime { worker.prime_audio(ns(target)); }
        }
    }

    /// Whether the requested picture has arrived, not just a hold of the last picture in the same clip.
    fn picture(&mut self, gpu: &Gpu, position: f64, opacity: f32, allow_hold: bool) -> (Option<&OutputTex>, bool) {
        let (Some(worker), Some(info)) = (&self.worker, &self.info) else { return (None, false) };
        if info.video.is_none() || opacity == 0.0 { return (None, true); }
        let at = self.video_time(position);
        if self.shown.is_some_and(|(start, end)| (start..end).contains(&at)) {
            self.asked = Some(at);
            return (self.texture.as_ref(), true);
        }
        let hold = allow_hold && self.asked.is_some_and(|prev| at >= prev)
            && self.shown.is_some_and(|(_, end)| at.saturating_sub(end) <= ns(LOOKAHEAD));
        self.asked = Some(at);
        let Some(frame) = worker.frame(at) else {
            if !hold { self.shown = None; }
            return (self.texture.as_ref().filter(|_| hold), false);
        };
        self.upload(gpu, &frame);
        (self.texture.as_ref(), true)
    }

    fn offline_picture(&mut self, gpu: &Gpu, position: f64, opacity: f32) -> Result<Option<&OutputTex>, String> {
        if opacity == 0.0 || self.info.as_ref().is_none_or(|info| info.video.is_none()) { return Ok(None); }
        let at = self.video_time(position);
        if !self.shown.is_some_and(|(start, end)| (start..end).contains(&at)) {
            let frame = self.offline.as_mut().expect("active clip opened").frame_at(at)?;
            self.upload(gpu, &frame);
        }
        Ok(self.texture.as_ref())
    }

    fn upload(&mut self, gpu: &Gpu, frame: &VideoFrame) {
        let size = [frame.width, frame.height];
        if self.texture.as_ref().is_none_or(|t| t.size != size) { self.texture = Some(OutputTex::upload(&gpu.device, size)); }
        if let Some(texture) = &self.texture { texture.write_rgba(&gpu.queue, &frame.rgba, frame.width * 4); }
        self.shown = Some((frame.pts, frame.end()));
    }

    fn audio_ready(&self, position: f64) -> bool {
        self.info.as_ref().is_some_and(|i| !i.audio || self.worker.as_ref().is_some_and(|r| r.audio_ready(ns(position))))
    }
}

/// Warm just the next clip beyond the immediate audio span; dense edits don't open a worker for every future cut.
fn next_clip(clips: &[Clip], reads: &[ClipRead], last: f64, horizon: f64, bpm: f32) -> Option<usize> {
    clips.iter().zip(reads).enumerate().filter_map(|(index, (clip, read))| {
        let span = Span::new(clip, read.info.as_ref(), bpm);
        (span.start > last && span.intersects(last, horizon)).then_some((index, span.start))
    }).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(index, _)| index)
}

#[derive(Clone, Copy)]
enum Jump { Seek(f64), Restart }

/// Positions of the samples in this audio block, in lane time.
#[derive(Clone, Copy)]
struct Block {
    start: f64,
    step: f64,
    range: Range,
    bpm: f32,
}

#[derive(Default)]
struct LaneTransport {
    /// None follows the master playhead exactly.
    position: Option<f64>,
    active: Option<usize>,
    block: Option<Block>,
}

impl LaneTransport {
    fn start(&mut self, master: f64, speed: f64, range: Range) -> f64 {
        match &mut self.position {
            Some(at) => {
                if speed > 0.0 && !range.contains(*at) {
                    *at = range.start;
                    self.active = None;
                }
                *at
            }
            None => master,
        }
    }
}

/// The same player serves a whole Timeline or one Clip Bank pad.
pub(super) struct Player {
    timeline: Timeline,
    readers: [Vec<ClipRead>; LANES],
    lanes: [LaneTransport; LANES],
    pos: f64,
    duration: Option<f64>,
    markers: Range,
    manual_play: bool,
    restart_held: bool,
    jump: Option<Jump>,
    waiting: bool,
    scratch: Vec<[f32; 2]>,
    offline_error: Option<String>,
}

impl Player {
    pub(super) fn new(timeline: Timeline) -> Self {
        let mut player = Self {
            timeline: Timeline::default(), readers: std::array::from_fn(|_| Vec::new()), lanes: Default::default(),
            pos: 0.0, duration: None, markers: Range::default(), manual_play: true, restart_held: false,
            jump: Some(Jump::Restart), waiting: false, scratch: Vec::new(),
            offline_error: None,
        };
        player.set_timeline(timeline);
        player
    }

    fn range(&self) -> Range { self.markers.within(self.duration) }

    fn discontinuity(&mut self) {
        for lane in &mut self.lanes { lane.active = None; }
        self.waiting = true;
        for read in self.readers.iter_mut().flatten() { read.invalidate_picture(); }
    }

    fn align_lanes(&mut self) {
        for lane in &mut self.lanes {
            if let Some(at) = &mut lane.position { *at = self.pos; }
        }
    }

    fn extent(&self, bpm: f32) -> Option<f64> {
        self.timeline.lanes.iter().zip(&self.readers).flat_map(|(lane, readers)| lane.clips.iter().zip(readers))
            .try_fold(0.0_f64, |end, (clip, read)| {
                let clip_end = Span::new(clip, read.info.as_ref(), bpm).end;
                clip_end.is_finite().then(|| end.max(clip_end))
            }).filter(|d| *d > 0.0)
    }
}

impl SourceModule for Player {
    fn prepare(&mut self, frame: &SourceFrame<'_>, encoder: &mut wgpu::CommandEncoder, values: &[f32],
        inputs: &[Option<f32>], out: &OutputTex, controls: &mut [f32]) -> Result<(), String> {
        let gpu = frame.gpu;
        controls.fill(0.0);
        clear(encoder, &out.view, 0.0);
        let gate = inputs[0].is_none_or(|input| input >= 0.5);
        let restart = inputs[1].is_some_and(|input| input >= 0.5);
        let rising = restart && !self.restart_held;
        self.restart_held = restart;
        let speed = f64::from(values[0].clamp(0.0, MAX_SPEED as f32));
        let master_speed = if self.manual_play && gate && speed >= 0.01 { speed } else { 0.0 };
        let offline = frame.offline_dt.is_some();
        let distance = |speed: f64| match frame.offline_dt {
            Some(dt) => speed * dt,
            None => speed * frame.samples as f64 / HZ,
        };
        self.duration = self.extent(frame.bpm);
        let markers = self.range();
        // Record from start may raise the connected Restart jack one frame after the explicit rewind.
        if rising && self.jump.is_none()
            && (self.pos != markers.start || self.lanes.iter().any(|lane| lane.position.is_some_and(|at| at != markers.start)))
        {
            self.jump = Some(Jump::Restart);
        }
        let jump = self.jump.take();
        if let Some(jump) = jump {
            self.pos = match jump {
                Jump::Restart => markers.start,
                Jump::Seek(at) => self.duration.map_or(at, |d| at.min((d - 1e-9).max(0.0))),
            };
            self.align_lanes();
            self.discontinuity();
        }
        let mut play = markers;
        play.end = play.end.or(self.duration);
        if master_speed > 0.0 && !play.contains(self.pos) { self.pos = play.start; self.discontinuity(); }

        // Keep the current block's clips (including both sides of a wrap) and a bounded set of upcoming clips.
        let voltages: [Option<f32>; LANES] = std::array::from_fn(|k| inputs.get(FIRST_LANE_CONTROL + k).copied().flatten());
        let speeds = voltages.map(|v| lane_speed(master_speed, v));
        for (k, transport) in self.lanes.iter_mut().enumerate() {
            transport.block = None;
            match (transport.position, voltages[k]) {
                (None, Some(_)) => transport.position = Some(self.pos),
                (Some(_), None) => { transport.position = None; transport.active = None; }
                _ => (),
            }
        }
        for (k, (lane, reads)) in self.timeline.lanes.iter().zip(&mut self.readers).enumerate() {
            if offline {
                let from = self.lanes[k].position.unwrap_or(self.pos);
                let from = if speeds[k] > 0.0 && !play.contains(from) { play.start } else { from };
                // Resolve the clips that can affect this block before recomputing the range.
                for (clip, read) in lane.clips.iter().zip(reads) {
                    if read.info.is_none() && play.visits(Span::new(clip, None, frame.bpm), from, distance(speeds[k])) {
                        read.open_offline(&clip.path, frame.cache).map_err(|error| clip_error(k, clip, &error))?;
                    }
                }
                continue;
            }
            let from = self.lanes[k].start(self.pos, speeds[k], play);
            let horizon = play.horizon(from, distance(speeds[k]), speeds[k]);
            let next = next_clip(&lane.clips, reads, horizon.last, horizon.ahead, frame.bpm);
            let on_wrap = horizon.after_wrap.and_then(|(last, ahead)| next_clip(&lane.clips, reads, last, ahead, frame.bpm));
            for (i, (clip, read)) in lane.clips.iter().zip(reads).enumerate() {
                let span = Span::new(clip, read.info.as_ref(), frame.bpm);
                let near = span.intersects(from, horizon.last) || Some(i) == next || Some(i) == on_wrap
                    || horizon.after_wrap.is_some_and(|(last, _)| span.intersects(play.start, last));
                read.activate(&clip.path, frame.cache, near);
            }
        }
        self.duration = self.extent(frame.bpm);
        let updated = self.range();
        match jump {
            Some(Jump::Restart) if markers.start != updated.start => {
                self.pos = updated.start;
                self.align_lanes();
                if !offline { self.jump = Some(Jump::Restart); }
            }
            Some(Jump::Seek(at)) if offline => {
                self.pos = self.duration.map_or(at, |d| at.min((d - 1e-9).max(0.0)));
                self.align_lanes();
            }
            _ => (),
        }
        play = Range { start: updated.start, end: updated.end.or(self.duration) };
        if master_speed > 0.0 && !play.contains(self.pos) { self.pos = play.start; self.discontinuity(); }
        if self.waiting && let Some(duration) = self.duration {
            let end = (duration - 1e-9).max(0.0);
            if master_speed == 0.0 { self.pos = self.pos.min(end); }
            for (transport, speed) in self.lanes.iter_mut().zip(speeds) {
                if speed == 0.0 && let Some(at) = &mut transport.position { *at = at.min(end); }
            }
        }
        let master_from = self.pos;
        let can_advance = offline || (!frame.hold && !self.waiting);
        if can_advance && master_speed > 0.0 {
            let (to, wrapped) = play.advance(master_from, distance(master_speed));
            self.pos = to;
            controls[END] = f32::from(u8::from(wrapped));
        }

        let fit = Fit::from_choice(values[1]);
        let checking_preroll = self.waiting || frame.hold;
        let mut ready = self.jump.is_none();
        let mut error = None;
        for (lane_n, (lane, reads)) in self.timeline.lanes.iter().zip(&mut self.readers).enumerate().rev() {
            let transport = &mut self.lanes[lane_n];
            let speed = speeds[lane_n];
            let from = transport.start(master_from, speed, play);
            let horizon = (!offline).then(|| play.horizon(from, distance(speed), speed));
            let advancing = can_advance && speed > 0.0;
            let (to, wrapped) = if advancing { play.advance(from, distance(speed)) } else { (from, false) };
            if let Some(at) = &mut transport.position { *at = to; }
            if advancing {
                let start = from + speed * frame.offline_sample_offset;
                transport.block = Some(Block { start, step: speed / HZ, range: play, bpm: frame.bpm });
            }
            let opacity = lane.opacity.clamp(0.0, 1.0);
            // Last start wins if a tempo change makes two beat-pinned placements overlap.
            let picture_at = if offline { from } else { to };
            let mut selected = None;
            for (i, (clip, read)) in lane.clips.iter().zip(reads.iter_mut()).enumerate() {
                if offline {
                    let span = Span::new(clip, read.info.as_ref(), frame.bpm);
                    if play.visits(span, from, if advancing { distance(speed) } else { 0.0 }) {
                        read.open_offline(&clip.path, frame.cache).map_err(|error| clip_error(lane_n, clip, &error))?;
                    } else {
                        read.close_offline();
                    }
                }
                let span = Span::new(clip, read.info.as_ref(), frame.bpm);
                if span.intersects(picture_at, picture_at)
                    && selected.is_none_or(|(_, previous): (usize, Span)| span.start >= previous.start)
                {
                    selected = Some((i, span));
                }
                if read.worker.is_none() { continue; }
                let Some(horizon) = &horizon else { continue };
                let loop_target = horizon.after_wrap.filter(|&(_, ahead)| span.intersects(play.start, ahead))
                    .map(|_| play.start.max(span.start));
                let next = to.max(span.start);
                let Some(main) = (next < span.active_end() && next - to <= horizon.lead).then_some(next).or(loop_target) else { continue };
                let before = from.max(span.start);
                let audio = if before < span.active_end() && before - from <= horizon.lead { before } else { main };
                let (source, audio) = (span.source_at(main), span.source_at(audio));
                let trim_range = (span.source_out - audio) / span.speed;
                let trim_target = (span.looping && trim_range <= horizon.lead).then_some(span.source_in);
                let global_first = play.end.is_some_and(|end| end - from <= trim_range);
                let loop_target = loop_target.map(|p| span.source_at(p));
                let prime = if global_first { loop_target.or(trim_target) } else { trim_target.or(loop_target) };
                let prime = prime.filter(|&p| (audio - p).abs() > 1e-9);
                // Do not ask the video decoder past the trim, even if its lead extends beyond it.
                let video_ahead = if speed > 0.0 { ((span.source_out - source) - 1e-9).clamp(0.0, LOOKAHEAD) } else { 0.0 };
                read.prefetch((opacity > 0.0).then_some((source, video_ahead)), audio, 0.12 * speed * span.speed, prime);
            }
            let previous = transport.active;
            transport.active = selected.map(|(i, _)| i);
            let Some((i, span)) = selected else { continue };
            let read = &mut reads[i];
            if let Some(failure) = &read.error {
                if error.is_none() { error = Some(failure.clone()); }
                ready &= !frame.hold;
                continue;
            }
            if advancing && let Some(status) = controls.get_mut(FIRST_LANE_STATUS + lane_n) {
                *status = (speed * UNITY_VOLTAGE) as f32;
            }
            let source = span.source_at(picture_at);
            if offline {
                let texture = read.offline_picture(gpu, source, opacity)
                    .map_err(|error| clip_error(lane_n, &lane.clips[i], &error))?;
                if let Some(texture) = texture { gpu.blitter.layer(encoder, texture, out.target(), fit, opacity); }
            } else {
                let audio_ready = !checking_preroll || read.audio_ready(source);
                let continuous = !wrapped && previous == Some(i) && !span.crossed_source_loop(from, to);
                let (texture, exact) = read.picture(gpu, source, opacity, continuous);
                if let Some(texture) = texture { gpu.blitter.layer(encoder, texture, out.target(), fit, opacity); }
                ready &= exact && audio_ready;
            }
        }
        if offline { self.waiting = false; }
        else if frame.hold || self.waiting { self.waiting = !ready; }
        error.map_or(Ok(()), Err)
    }

    fn sound(&mut self, out: &mut [[f32; 2]]) {
        out.fill([0.0; 2]);
        self.offline_error = None;
        for (k, ((lane, reads), transport)) in self.timeline.lanes.iter().zip(&mut self.readers).zip(&self.lanes).enumerate() {
            let Some(block) = transport.block else { continue };
            let scratch = &mut self.scratch;
            let result = audio_segments(&lane.clips, reads, block, out.len(), |part, index, read, source, span| {
                if !read.info.as_ref().is_some_and(|info| info.audio) { return Ok(()); }
                let rate = block.step * HZ * span.speed;
                if let Some(reader) = &mut read.offline {
                    mix(scratch, &mut out[part], source, span.source_out, rate, |at, samples| reader.audio(at, samples))
                        .map_err(|error| clip_error(k, &lane.clips[index], &error))
                } else {
                    if let Some(reader) = &read.worker {
                        // Live blocks at unity keep their existing nearest-sample alignment.
                        let source = if (rate - 1.0).abs() < 1e-9 { (source * HZ).round() / HZ } else { source };
                        mix(scratch, &mut out[part], source, span.source_out, rate, |at, samples| {
                            reader.audio(at, samples);
                            Ok(())
                        })?;
                    }
                    Ok(())
                }
            });
            if let Err(error) = result {
                self.offline_error = Some(error);
                return;
            }
        }
    }

    fn take_offline_error(&mut self) -> Option<String> { self.offline_error.take() }

    fn restart(&mut self) { self.manual_play = true; self.jump = Some(Jump::Restart); }

    fn restarted(&self) -> bool { !self.waiting && self.jump.is_none() }

    fn media_action(&mut self, action: MediaAction) {
        match action {
            MediaAction::SetPlaying(play) => self.manual_play = play,
            MediaAction::Seek(at) if at.is_finite() => self.jump = Some(Jump::Seek(at.max(0.0))),
            MediaAction::Scrub(at) if at.is_finite() => {
                self.manual_play = false;
                self.jump = Some(Jump::Seek(at.max(0.0)));
            }
            MediaAction::Seek(_) | MediaAction::Scrub(_) => (),
            MediaAction::Restart => self.restart(),
        }
    }

    fn set_media_loop(&mut self, setting: &str) { self.markers = Range::parse(setting); }

    fn set_timeline(&mut self, timeline: Timeline) {
        let mut changed = false;
        for (k, reads) in self.readers.iter_mut().enumerate() {
            let clips = timeline.lanes.get(k).map_or(&[][..], |lane| lane.clips.as_slice());
            let old = self.timeline.lanes.get(k).map_or(&[][..], |lane| lane.clips.as_slice());
            changed |= clips != old;
            reads.resize_with(clips.len(), ClipRead::default);
            for (i, (read, clip)) in reads.iter_mut().zip(clips).enumerate() {
                if old.get(i).is_none_or(|old| old.path != clip.path) { *read = ClipRead::default(); }
            }
        }
        self.timeline = timeline;
        if changed { self.discontinuity(); }
    }

    fn media_state(&self) -> Option<MediaState> {
        if self.readers.iter().all(Vec::is_empty) { return None; }
        let range = self.range();
        Some(MediaState { position: self.pos, duration: self.duration, playing: self.manual_play,
            loop_start: range.start, loop_end: range.end,
            lane_positions: std::array::from_fn(|k| self.lanes[k].position.filter(|_| !self.readers[k].is_empty())) })
    }
}

fn clip_error(lane: usize, clip: &Clip, error: &str) -> String {
    format!("Lane {} clip '{}': {error}", lane + 1, clip.path)
}

/// Visit contiguous spans of source samples on a lane, skipping gaps. Cut at every clip, trim or timeline wrap.
fn audio_segments(clips: &[Clip], reads: &mut [ClipRead], block: Block, len: usize,
    mut visit: impl FnMut(std::ops::Range<usize>, usize, &mut ClipRead, f64, Span) -> Result<(), String>)
    -> Result<(), String>
{
    let mut i = 0;
    while i < len {
        let (at, _) = block.range.advance(block.start, i as f64 * block.step);
        let mut until = block.range.end.unwrap_or(f64::INFINITY);
        let mut selected = None;
        for (i, (clip, read)) in clips.iter().zip(reads.iter()).enumerate() {
            let span = Span::new(clip, read.info.as_ref(), block.bpm);
            if at < span.start { until = until.min(span.start); }
            else if span.intersects(at, at) && selected.is_none_or(|(old, _): (Span, usize)| span.start >= old.start) {
                selected = Some((span, i));
            }
        }
        if let Some((span, index)) = selected {
            let source = span.source_at(at);
            until = until.min(span.active_end()).min(at + (span.source_out - source) / span.speed);
            let count = block_count(at, until, block.step, len - i);
            visit(i..i + count, index, &mut reads[index], source, span)?;
            i += count;
        } else {
            i += block_count(at, until, block.step, len - i);
        }
    }
    Ok(())
}

/// Count samples strictly before a boundary, ignoring round-off on a sample-aligned cut.
fn block_count(at: f64, until: f64, step: f64, limit: usize) -> usize {
    (((until - at) / step - 1e-7).ceil() as usize).clamp(1, limit)
}

fn mix(scratch: &mut Vec<[f32; 2]>, out: &mut [[f32; 2]], source: f64, source_out: f64, rate: f64,
    mut read: impl FnMut(i64, &mut [[f32; 2]]) -> Result<(), String>) -> Result<(), String>
{
    let limit = (source_out * HZ - 1e-7).ceil();
    let sample = source * HZ;
    if (rate - 1.0).abs() < 1e-9 && (sample - sample.round()).abs() < 1e-6 {
        // Sample-aligned 1x blocks read straight through without interpolation or clock jitter.
        let first = sample.round();
        let count = ((limit - first) as usize).min(out.len());
        if count == 0 { return Ok(()); }
        scratch.resize(count, [0.0; 2]);
        read(ns(first / HZ), scratch)?;
        for (dst, src) in out.iter_mut().zip(scratch.iter()) { dst[0] += src[0]; dst[1] += src[1]; }
    } else {
        let first = sample.floor();
        let phase = sample - first;
        let count = (phase + (out.len() - 1) as f64 * rate).floor() as usize + 2;
        let count = count.min(((limit - first) as usize).max(1));
        scratch.resize(count, [0.0; 2]);
        read(ns(first / HZ), scratch)?;
        for (i, dst) in out.iter_mut().enumerate() {
            let p = phase + i as f64 * rate;
            let a = (p as usize).min(count - 1);
            let b = (a + 1).min(count - 1);
            let x = p.fract() as f32;
            for (channel, dst) in dst.iter_mut().enumerate() {
                *dst += (scratch[b][channel] - scratch[a][channel]).mul_add(x, scratch[a][channel]);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_crosses_a_source_loop_timeline_out_and_a_gap_in_one_block() {
        let mut clip = Clip::new("tone".into());
        clip.start = 0.25;
        clip.start_beat = Some(1.0);
        clip.offset = 1.0 / HZ;
        clip.source_out = Some(3.0 / HZ);
        clip.length = Some(10.0 / HZ);
        clip.loop_source = true;
        let block = Block {
            start: 0.5 + 1.0 / HZ,
            step: 1.0 / HZ,
            range: Range { start: 0.5 - 1.0 / HZ, end: Some(0.5 + 4.0 / HZ) },
            bpm: 120.0,
        };
        let mut out = [[0.0; 2]; 7];
        let mut scratch = Vec::new();
        audio_segments(&[clip], &mut [ClipRead::default()], block, out.len(), |part, _, _, source, span| {
            mix(&mut scratch, &mut out[part], source, span.source_out, 1.0, ramp)
        }).unwrap();
        assert_eq!(out, [[2.0, -2.0], [1.0, -1.0], [2.0, -2.0], [0.0; 2], [1.0, -1.0], [2.0, -2.0], [1.0, -1.0]]);
    }

    #[test]
    fn a_split_repeating_clip_produces_the_same_samples() {
        use vbash_core::timeline::TimelineEdit;
        let mut timeline = Timeline::single("tone");
        let clip = &mut timeline.lanes[0].clips[0];
        clip.offset = 3.0 / HZ;
        clip.source_out = Some(7.0 / HZ);
        clip.loop_source = true;
        clip.length = Some(1.0);
        let mixed = |clips: &[Clip]| {
            let mut sound = [[0.0; 2]; 14];
            let mut reads: Vec<_> = clips.iter().map(|_| ClipRead::default()).collect();
            let block = Block { start: 0.0, step: 1.0 / HZ, range: Range::default(), bpm: 120.0 };
            let mut scratch = Vec::new();
            audio_segments(clips, &mut reads, block, sound.len(), |part, _, _, source, span| {
                mix(&mut scratch, &mut sound[part], source, span.source_out, 1.0, ramp)
            }).unwrap();
            sound
        };
        let original = mixed(&timeline.lanes[0].clips);
        TimelineEdit::Split { lane: 0, index: 0, at: 3.0 / HZ, source_length: None }.apply(&mut timeline, 120.0).unwrap();
        assert_eq!(mixed(&timeline.lanes[0].clips), original);
    }

    #[test]
    fn rate_change_interpolates_both_channels_without_reading_past_out() {
        let mut out = [[1.0; 2]; 4];
        mix(&mut Vec::new(), &mut out, 0.5 / HZ, 2.0 / HZ, 0.4, ramp).unwrap();
        for ([l, r], sample) in out.into_iter().zip([0.5, 0.9, 1.0, 1.0]) {
            assert!((l - (1.0 + sample)).abs() < 1e-6);
            assert!((r - (1.0 - sample)).abs() < 1e-6);
        }
    }

    #[test]
    fn fractional_source_start_interpolates_even_at_unity_rate() {
        let mut out = [[0.0; 2]; 3];
        mix(&mut Vec::new(), &mut out, 0.25 / HZ, 3.0 / HZ, 1.0, ramp).unwrap();
        assert_eq!(out, [[0.25, -0.25], [1.25, -1.25], [2.0, -2.0]]);
    }

    fn ramp(at: i64, out: &mut [[f32; 2]]) -> Result<(), String> {
        let first = (seconds(at) * HZ).round() as usize;
        for (index, sample) in out.iter_mut().enumerate() {
            let value = (first + index) as f32;
            *sample = [value, -value];
        }
        Ok(())
    }
}
