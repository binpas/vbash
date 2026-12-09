// SPDX-License-Identifier: GPL-3.0-only

//! Camera and media-file sources through GStreamer appsinks, and still images.
//! A media file's sound reaches the engine timed by its position in the file, so it plays in step with the picture.

use std::{collections::VecDeque, path::Path, sync::{Arc, Mutex}};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;

use super::{audio::RATE, SourceModule};
use crate::gpu::{clear, Fit, Gpu, OutputTex};
use crate::{MediaAction, MediaState};

/// The display names of the video capture devices.
pub fn list_cameras() -> Vec<String> {
    if gst::init().is_err() { return Vec::new(); }
    camera_devices().iter().map(|d| d.display_name().to_string()).collect()
}

fn camera_devices() -> Vec<gst::Device> {
    let monitor = gst::DeviceMonitor::new();
    monitor.add_filter(Some("Video/Source"), None);
    if monitor.start().is_err() { return Vec::new(); }
    let devices = monitor.devices().into_iter().collect();
    monitor.stop();
    devices
}

fn rgba_sink(sync: bool) -> gst_app::AppSink {
    gst_app::AppSink::builder()
        .caps(&gst_video::VideoCapsBuilder::new().format(gst_video::VideoFormat::Rgba).build())
        .max_buffers(1)
        .drop(true)
        .sync(sync)
        .build()
}

/// A running pipeline that ends in an RGBA appsink, and the texture of its newest frame.
struct Video {
    pipeline: gst::Element,
    sink: gst_app::AppSink,
    frame: Option<OutputTex>,
}

impl Video {
    fn start(pipeline: gst::Element, sink: gst_app::AppSink, state: gst::State) -> Result<Self, String> {
        pipeline.set_state(state).map_err(|e| format!("Cannot start video: {e}"))?;
        Ok(Self { pipeline, sink, frame: None })
    }

    /// Uploads the newest sample, if any arrived since the last frame.
    fn pull(&mut self, gpu: &Gpu) {
        let mut newest = None;
        while let Some(sample) = self.sink.try_pull_sample(gst::ClockTime::ZERO) { newest = Some(sample); }
        if let Some(sample) = newest { self.upload(gpu, &sample); }
    }

    fn pull_preroll(&mut self, gpu: &Gpu) {
        if let Some(sample) = self.sink.try_pull_preroll(gst::ClockTime::ZERO) { self.upload(gpu, &sample); }
    }

    fn upload(&mut self, gpu: &Gpu, sample: &gst::Sample) {
        let (Some(caps), Some(buffer)) = (sample.caps(), sample.buffer()) else { return };
        let Ok(info) = gst_video::VideoInfo::from_caps(caps) else { return };
        let Ok(map) = buffer.map_readable() else { return };
        let size = [info.width(), info.height()];
        if self.frame.as_ref().is_none_or(|f| f.size != size) { self.frame = Some(OutputTex::upload(&gpu.device, size)); }
        let stride = info.stride()[0] as u32;
        if let Some(frame) = &self.frame {
            if map.len() >= (stride * size[1]) as usize { frame.write_rgba(&gpu.queue, &map, stride); }
        }
    }

    /// Reads the bus: whether the stream ended, whether a seek's preroll finished, or the pipeline's error.
    fn poll_bus(&self) -> Result<BusNews, String> {
        let mut news = BusNews::default();
        let Some(bus) = self.pipeline.bus() else { return Ok(news) };
        while let Some(message) = bus.pop() {
            match message.view() {
                gst::MessageView::Eos(_) => news.ended = true,
                gst::MessageView::AsyncDone(_) if message.src() == Some(self.pipeline.upcast_ref()) => news.prerolled = true,
                gst::MessageView::DurationChanged(_) => news.duration_changed = true,
                gst::MessageView::Error(error) => return Err(error.error().to_string()),
                _ => (),
            }
        }
        Ok(news)
    }

    fn show(&self, gpu: &Gpu, encoder: &mut wgpu::CommandEncoder, fit: Fit, out: &OutputTex) {
        match &self.frame {
            Some(frame) => gpu.blitter.blit(encoder, &frame.view, frame.size, out.target(), None, fit),
            None => clear(encoder, &out.view, 0.0),
        }
    }
}

/// What a pipeline's bus reported since the last look.
#[derive(Default)]
struct BusNews {
    ended: bool,
    /// Every sink has data again after a seek, video or not.
    prerolled: bool,
    duration_changed: bool,
}

impl Drop for Video {
    fn drop(&mut self) { let _ = self.pipeline.set_state(gst::State::Null); }
}

/// Slots: fit.
pub struct Camera {
    video: Result<Video, String>,
}

impl Camera {
    pub fn new(name: &str) -> Self {
        Self { video: Self::open(name) }
    }

    fn open(name: &str) -> Result<Video, String> {
        let device = camera_devices().into_iter().find(|d| name.is_empty() || d.display_name() == name)
            .ok_or_else(|| format!("Camera '{name}' not found"))?;
        let source = device.create_element(None).map_err(|e| e.to_string())?;
        let convert = gst::ElementFactory::make("videoconvert").build().map_err(|e| e.to_string())?;
        let sink = rgba_sink(false);
        let pipeline = gst::Pipeline::new();
        pipeline.add_many([&source, &convert, sink.upcast_ref()]).map_err(|e| e.to_string())?;
        gst::Element::link_many([&source, &convert, sink.upcast_ref()]).map_err(|e| e.to_string())?;
        Video::start(pipeline.upcast(), sink, gst::State::Playing)
    }
}

impl SourceModule for Camera {
    fn prepare(&mut self, gpu: &Gpu, encoder: &mut wgpu::CommandEncoder, values: &[f32], _: &[Option<f32>], out: &OutputTex,
        _: &mut [f32]) -> Result<(), String> {
        let video = self.video.as_mut().map_err(|e| e.clone())?;
        video.poll_bus()?;
        video.pull(gpu);
        video.show(gpu, encoder, Fit::from_choice(values[0]), out);
        Ok(())
    }
}

enum Content {
    Empty,
    Still(OutputTex),
    /// A decoded still waiting for the GPU.
    Pending(image::RgbaImage),
    Stream(Playback),
    Failed(String),
}

/// Slots: speed, fit. Inputs: play (gate), restart (trigger). Outputs: out, sound, end (trigger).
pub struct Media {
    content: Content,
    /// Whether the restart input was high last frame, so a trigger counts once.
    restart_held: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct LoopRange {
    start: gst::ClockTime,
    end: Option<gst::ClockTime>,
}

impl LoopRange {
    fn within(self, duration: Option<gst::ClockTime>) -> Self {
        let end = self.end.map(|end| duration.map_or(end, |duration| end.min(duration)));
        // Invalid or vanishingly short selections could seek straight back into EOS forever.
        if end.or(duration).is_some_and(|end| end.saturating_sub(self.start) < gst::ClockTime::from_mseconds(20)) {
            return Self::default();
        }
        Self { start: self.start, end }
    }

    fn contains(self, position: gst::ClockTime, duration: Option<gst::ClockTime>) -> bool {
        position >= self.start && self.end.or(duration).is_none_or(|end| position < end)
    }
}

#[derive(Clone, Copy)]
enum Request {
    Seek(gst::ClockTime),
    Restart,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SeekFor { Move, Restart, Wrap }

enum Preroll {
    Open,
    Seek { position: gst::ClockTime, why: SeekFor },
}

struct Playback {
    video: Video,
    sound: Arc<Mutex<Sound>>,
    manual_play: bool,
    running: bool,
    waiting: Option<Preroll>,
    request: Option<Request>,
    duration: Option<gst::ClockTime>,
    position: gst::ClockTime,
    markers: LoopRange,
    /// The stop last set on the pipeline; a paused seek clears it to allow browsing the full file.
    stop: Option<gst::ClockTime>,
    /// Requested playback configuration, including a seek that the file may have refused.
    configured_loop: LoopRange,
    rate: f64,
    ended: bool,
    wrap_failed: bool,
}

fn timestamp(seconds: f64) -> Option<gst::ClockTime> {
    if !seconds.is_finite() { return None; }
    gst::ClockTime::try_from_seconds_f64(seconds.max(0.0)).ok()
}

impl Playback {
    fn range(&self) -> LoopRange { self.markers.within(self.duration) }

    fn state(&self) -> MediaState {
        let range = self.range();
        MediaState {
            position: self.position.seconds_f64(),
            duration: self.duration.map(gst::ClockTime::seconds_f64),
            playing: self.manual_play,
            loop_start: range.start.seconds_f64(),
            loop_end: range.end.map(gst::ClockTime::seconds_f64),
        }
    }

    fn set_running(&mut self, running: bool) {
        if self.running == running { return; }
        let state = if running { gst::State::Playing } else { gst::State::Paused };
        if self.video.pipeline.set_state(state).is_ok() { self.running = running; }
    }

    fn begin_seek(&mut self, position: gst::ClockTime, stop: Option<gst::ClockTime>, why: SeekFor) -> bool {
        self.set_running(false);
        // When leaving a bounded segment, explicitly clear its stop; SeekType::None would retain it.
        let stop_type = if stop.is_some() || self.stop.is_some() { gst::SeekType::Set } else { gst::SeekType::None };
        if self.video.pipeline.seek(self.rate, gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
            gst::SeekType::Set, position, stop_type, stop).is_err() {
            return false;
        }
        self.stop = stop;
        self.waiting = Some(Preroll::Seek { position, why });
        self.ended = false;
        self.wrap_failed = false;
        true
    }

    fn restarting(&self) -> bool {
        matches!(self.request, Some(Request::Restart))
            || matches!(self.waiting, Some(Preroll::Seek { why: SeekFor::Restart, .. }))
    }

    /// A patched Restart can rise just after a Record from start. Don't seek twice at the same point.
    fn at_start(&self) -> bool {
        let start = self.range().start;
        self.restarting() || (self.position >= start && self.position - start < gst::ClockTime::from_mseconds(100))
    }

    /// Advances the transport, returning true only once a loop has reached its end and wrapped.
    fn prepare(&mut self, gpu: &Gpu, speed: f64, gate: bool) -> Result<bool, String> {
        let news = self.video.poll_bus()?;
        if news.prerolled || news.duration_changed {
            self.duration = self.video.pipeline.query_duration::<gst::ClockTime>().filter(|d| *d > gst::ClockTime::ZERO);
        }
        if self.waiting.is_some() && !news.prerolled { return Ok(false); }
        let mut wrapped = false;
        let prerolled = self.waiting.take();
        if let Some(preroll) = &prerolled {
            // AsyncDone comes from all sinks; an audio-only file will never have video preroll.
            self.video.pull_preroll(gpu);
            if let Preroll::Seek { position, why } = *preroll {
                self.position = position;
                wrapped = why == SeekFor::Wrap;
            }
        } else if self.running && news.ended {
            self.position = self.stop.or(self.duration).unwrap_or(self.position);
        }
        self.ended |= news.ended;

        let run = self.manual_play && gate && speed >= 0.01;
        let range = self.range();
        let rate_changed = run && (self.rate - speed).abs() > 0.01;
        if rate_changed { self.rate = speed; }
        let stop = if run { range.end } else { None };
        let loop_changed = self.configured_loop != range;
        // If only In changed and the head is still inside, keep the current segment and sound queue.
        let outside = !range.contains(self.position, self.duration);
        let reposition = (!self.running || loop_changed) && outside;
        let reconfigure = rate_changed || reposition || (self.stop != stop && (!self.running || loop_changed));
        if run { self.configured_loop = range; }

        let seek = match self.request.take() {
            Some(Request::Restart) => Some((range.start, SeekFor::Restart)),
            Some(Request::Seek(position)) => {
                let position = self.duration.map_or(position, |d| position.min(d - gst::ClockTime::from_nseconds(1)));
                let position = if run && !range.contains(position, self.duration) { range.start } else { position };
                Some((position, SeekFor::Move))
            }
            // A bounded non-segment seek posts EOS at Out, after the sinks finish playing to it.
            None if run && self.ended && self.stop == stop && !self.wrap_failed => Some((range.start, SeekFor::Wrap)),
            None if run && reconfigure && !self.wrap_failed => {
                let position = if self.running {
                    self.video.pipeline.query_position::<gst::ClockTime>().unwrap_or(self.position)
                } else { self.position };
                Some((if range.contains(position, self.duration) { position } else { range.start }, SeekFor::Move))
            }
            _ => None,
        };
        if let Some((position, why)) = seek {
            if self.begin_seek(position, stop, why) { return Ok(wrapped); }
            if self.ended { self.wrap_failed = true; }
        }
        // Don't replace a freshly prerolled frame, or the last shown frame on a pause, with a queued sample.
        if run && self.running && prerolled.is_none() { self.video.pull(gpu); }
        self.set_running(run && !self.ended);
        Ok(wrapped)
    }
}

/// Media's control jacks: the inputs, and the output that fires on each loop.
const PLAY: usize = 0;
const RESTART: usize = 1;
const END: usize = 2;

const STILLS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];
/// The most sound a file keeps queued, in frames: half a second.
const MAX_QUEUED: usize = RATE as usize / 2;
/// How far the sound may stray from the picture before it is moved back into step, in frames: 20 ms. Inside it the
/// sound plays on unbroken; reading the picture's position wobbles by a few milliseconds from frame to frame, and
/// following that wobble would click on every frame.
const DRIFT: i64 = RATE as i64 / 50;

/// A media file's sound at [`RATE`], timed by where it sits in the file, so each frame plays the sound that ends
/// at the picture's position. Counting samples instead would keep whatever backlog playback started with: a
/// fixed delay that depends on how the file packs its sound.
#[derive(Default)]
struct Sound {
    frames: VecDeque<[f32; 2]>,
    /// The file position (in frames at [`RATE`]) where the newest queued frame ends; `None` until sound arrives.
    end: Option<i64>,
}

impl Sound {
    /// Fills `out` with the next stretch of sound, which should end at the file position `now` (frames at
    /// [`RATE`]). Within [`DRIFT`] of that it plays on unbroken; further behind, older sound is dropped, and
    /// further ahead (or paused), silence leads in until the sound's time.
    fn fill(&mut self, out: &mut [[f32; 2]], now: Option<i64>) {
        out.fill([0.0; 2]);
        let (Some(now), Some(end)) = (now, self.end) else { return };
        let head = end - self.frames.len() as i64;
        let late = now - out.len() as i64 - head;
        let late = if late.abs() <= DRIFT { 0 } else { late };
        if late > 0 { self.frames.drain(..(late as usize).min(self.frames.len())); }
        let lead = usize::try_from(-late).unwrap_or(0);
        for slot in out.iter_mut().skip(lead) {
            match self.frames.pop_front() { Some(frame) => *slot = frame, None => break }
        }
    }

    /// Forgets the queued sound, after a seek.
    fn flush(&mut self) {
        self.frames.clear();
        self.end = None;
    }
}

/// A file position in frames at [`RATE`].
fn frames_at(time: gst::ClockTime) -> i64 { (u128::from(time.nseconds()) * u128::from(RATE) / 1_000_000_000) as i64 }

/// The file's audio sink: its sound as stereo float at [`RATE`], queued in `sound` with where it ends in the file.
fn sound_sink(sound: Arc<Mutex<Sound>>) -> Result<gst::Element, String> {
    let bin = gst::parse::bin_from_description("audioconvert ! audioresample ! appsink name=sound", true).map_err(|e| e.to_string())?;
    let sink = bin.by_name("sound").and_then(|e| e.downcast::<gst_app::AppSink>().ok()).ok_or("no sound sink")?;
    sink.set_caps(Some(&gst::Caps::builder("audio/x-raw").field("format", "F32LE").field("layout", "interleaved")
        .field("channels", 2i32).field("rate", RATE as i32).build()));
    sink.set_sync(true);
    // Take the packet before the sink waits on the playback clock. Otherwise the render thread can ask for
    // the tail of its audio block just as the waiting sink is due to deliver it. Keep the sink clocked so
    // decoding still runs in real time and loop EOS is not advanced. We don't use its own sample queue.
    sink.set_max_buffers(1);
    sink.set_drop(true);
    sink.set_wait_on_eos(false);
    let pad = sink.static_pad("sink").ok_or("no sound sink pad")?;
    pad.add_probe(gst::PadProbeType::BUFFER | gst::PadProbeType::EVENT_DOWNSTREAM, move |pad, info| {
        if info.event().is_some_and(|event| event.type_() == gst::EventType::Segment) {
            // The ordered segment event cuts off the old queue before any packet from a new seek.
            if let Ok(mut sound) = sound.lock() { sound.flush(); }
        } else if let Some(buffer) = info.buffer()
            && let Some(event) = pad.sticky_event::<gst::event::Segment>(0)
            && let Some(segment) = event.segment().downcast_ref::<gst::ClockTime>()
            && let Some(start) = buffer.pts().and_then(|pts| segment.to_stream_time(pts))
            && let Ok(map) = buffer.map_readable()
            && let Ok(mut sound) = sound.lock()
        {
            let value = |b: &[u8]| f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            sound.frames.extend(map.chunks_exact(8).map(|f| [value(&f[..4]), value(&f[4..])]));
            let excess = sound.frames.len().saturating_sub(MAX_QUEUED);
            sound.frames.drain(..excess);
            sound.end = Some(frames_at(start) + (map.len() / 8) as i64);
        }
        gst::PadProbeReturn::Ok
    });
    Ok(bin.upcast())
}

impl Media {
    pub fn new(path: &str) -> Self {
        let content = if path.is_empty() { Ok(Content::Empty) } else { Self::open(Path::new(path)) };
        Self { content: content.unwrap_or_else(Content::Failed), restart_held: false }
    }

    fn open(path: &Path) -> Result<Content, String> {
        let extension = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
        if STILLS.contains(&extension.as_str()) {
            let image = image::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
            return Ok(Content::Pending(image.to_rgba8()));
        }
        let uri = gst::glib::filename_to_uri(path, None).map_err(|e| e.to_string())?;
        let sink = rgba_sink(true);
        let sound = Arc::new(Mutex::new(Sound::default()));
        let playbin = gst::ElementFactory::make("playbin3")
            .property("uri", uri.as_str())
            .property("video-sink", &sink)
            .property("audio-sink", &sound_sink(sound.clone())?)
            .build().map_err(|e| e.to_string())?;
        Ok(Content::Stream(Playback {
            video: Video::start(playbin, sink, gst::State::Paused)?,
            sound,
            manual_play: true,
            running: false,
            waiting: Some(Preroll::Open),
            request: None,
            duration: None,
            position: gst::ClockTime::ZERO,
            markers: LoopRange::default(),
            stop: None,
            configured_loop: LoopRange::default(),
            rate: 1.0,
            ended: false,
            wrap_failed: false,
        }))
    }

    /// Stops playback now: a Clip Bank's inactive clips are not prepared, so their pipelines must stop here.
    pub(crate) fn pause(&mut self) {
        if let Content::Stream(file) = &mut self.content {
            file.manual_play = false;
            file.set_running(false);
        }
    }
}

impl SourceModule for Media {
    fn prepare(&mut self, gpu: &Gpu, encoder: &mut wgpu::CommandEncoder, values: &[f32], inputs: &[Option<f32>],
        out: &OutputTex, controls: &mut [f32]) -> Result<(), String> {
        let (speed, fit) = (f64::from(values[0]), Fit::from_choice(values[1]));
        controls.fill(0.0);
        // A patched Play holds the file while low; Restart starts it over on a rising edge.
        let play = inputs.get(PLAY).copied().flatten().is_none_or(|gate| gate >= 0.5);
        let restart = inputs.get(RESTART).copied().flatten().is_some_and(|trigger| trigger >= 0.5);
        if let Content::Stream(file) = &mut self.content {
            if restart && !self.restart_held && !file.at_start() { file.request = Some(Request::Restart); }
        }
        self.restart_held = restart;
        if let Content::Pending(image) = &self.content {
            let still = OutputTex::upload(&gpu.device, [image.width(), image.height()]);
            still.write_rgba(&gpu.queue, image.as_raw(), image.width() * 4);
            self.content = Content::Still(still);
        }
        match &mut self.content {
            Content::Empty | Content::Pending(_) => clear(encoder, &out.view, 0.0),
            Content::Failed(error) => return Err(error.clone()),
            Content::Still(still) => gpu.blitter.blit(encoder, &still.view, still.size, out.target(), None, fit),
            Content::Stream(file) => match file.prepare(gpu, speed, play) {
                Ok(wrapped) => {
                    if wrapped && let Some(end) = controls.get_mut(END) { *end = 1.0; }
                    file.video.show(gpu, encoder, fit, out);
                }
                Err(error) => {
                    self.content = Content::Failed(error.clone());
                    return Err(error);
                }
            },
        }
        Ok(())
    }

    fn sound(&mut self, out: &mut [[f32; 2]]) {
        if let Content::Stream(file) = &mut self.content && file.running && file.waiting.is_none() {
            // Keep playback's clock sample next to the audio dequeue; the playhead uses that same sample.
            let now = file.video.pipeline.query_position::<gst::ClockTime>();
            if let Some(now) = now { file.position = now; }
            if let Ok(mut sound) = file.sound.lock() {
                sound.fill(out, now.map(frames_at));
                return;
            }
        }
        out.fill([0.0; 2]);
    }

    fn restart(&mut self) {
        if let Content::Stream(file) = &mut self.content {
            file.manual_play = true;
            file.request = Some(Request::Restart);
        }
    }

    fn restarted(&self) -> bool {
        !matches!(&self.content, Content::Stream(file) if file.restarting())
    }

    fn media_action(&mut self, action: MediaAction) {
        let Content::Stream(file) = &mut self.content else { return };
        match action {
            MediaAction::SetPlaying(playing) => file.manual_play = playing,
            MediaAction::Restart => {
                file.manual_play = true;
                file.request = Some(Request::Restart);
            }
            MediaAction::Seek(position) => if let Some(position) = timestamp(position) { file.request = Some(Request::Seek(position)); },
        }
    }

    fn set_media_loop(&mut self, start: f64, end: Option<f64>) {
        let Content::Stream(file) = &mut self.content else { return };
        let markers = LoopRange { start: timestamp(start).unwrap_or_default(), end: end.and_then(timestamp) };
        if file.markers != markers {
            file.markers = markers;
            file.wrap_failed = false;
        }
    }

    fn media_state(&self) -> Option<MediaState> {
        match &self.content {
            Content::Stream(file) => Some(file.state()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(sound: &mut Sound, from: i64, count: i64) {
        sound.frames.extend((from..from + count).map(|n| [n as f32; 2]));
        sound.end = Some(from + count);
    }

    #[test]
    fn sound_plays_on_unbroken_and_steps_back_into_time_beyond_the_drift() {
        let mut sound = Sound::default();
        let mut out = vec![[9.0; 2]; 800];
        // Nothing has arrived: silence.
        sound.fill(&mut out, Some(800));
        assert!(out.iter().all(|f| *f == [0.0; 2]));
        // The block is the sound up to the picture's position. Each frame's value is its file position.
        ramp(&mut sound, 0, 20_000);
        sound.fill(&mut out, Some(800));
        assert_eq!((out[0][0], out[799][0]), (0.0, 799.0));
        // The position wobbles by a few milliseconds: the sound plays on without a gap.
        sound.fill(&mut out, Some(1600 + 200));
        assert_eq!((out[0][0], out[799][0]), (800.0, 1599.0));
        // Behind by more than the drift (a stall, a faster speed): older sound is skipped.
        let now = 2400 + DRIFT + 500;
        sound.fill(&mut out, Some(now));
        assert_eq!((out[0][0], out[799][0]), ((now - 800) as f32, (now - 1) as f32));
        // Ahead by more than the drift: silence until its time.
        let mut long = vec![[9.0; 2]; 2000];
        let (head, paused_at) = (now, now + 2000 - DRIFT - 200);
        sound.fill(&mut long, Some(paused_at));
        let lead = (DRIFT + 200) as usize;
        assert_eq!((long[lead - 1][0], long[lead][0], long[1999][0]), (0.0, head as f32, (head + 1999 - lead as i64) as f32));
        // Paused: the position stands still; the sound plays on for less than the drift, then stops too.
        sound.fill(&mut out, Some(paused_at));
        sound.fill(&mut out, Some(paused_at));
        assert!(out.iter().all(|f| *f == [0.0; 2]));
        // After a seek the old sound is gone.
        sound.flush();
        sound.fill(&mut out, Some(3300));
        assert!(out.iter().all(|f| *f == [0.0; 2]));
    }
}
