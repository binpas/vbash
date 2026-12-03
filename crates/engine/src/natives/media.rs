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
    fn start(pipeline: gst::Element, sink: gst_app::AppSink) -> Result<Self, String> {
        pipeline.set_state(gst::State::Playing).map_err(|e| format!("Cannot start video: {e}"))?;
        Ok(Self { pipeline, sink, frame: None })
    }

    /// Uploads the newest sample, if any arrived since the last frame.
    fn pull(&mut self, gpu: &Gpu) {
        let mut newest = None;
        while let Some(sample) = self.sink.try_pull_sample(gst::ClockTime::ZERO) { newest = Some(sample); }
        if let Some(sample) = newest { self.upload(gpu, &sample); }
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
                gst::MessageView::AsyncDone(_) => news.prerolled = true,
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
        Video::start(pipeline.upcast(), sink)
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
    /// A movie or audio file; `rewinding` from a restart until the first frame after the seek shows.
    Playing { video: Video, rate: f64, paused: bool, rewinding: bool },
    Failed(String),
}

/// Slots: speed, fit. Inputs: play (gate), restart (trigger). Outputs: out, sound, end (trigger).
pub struct Media {
    content: Content,
    /// The file's sound, while it plays one; GStreamer's sink thread adds to it.
    sound: Option<Arc<Mutex<Sound>>>,
    /// Whether the restart input was high last frame, so a trigger counts once.
    restart_held: bool,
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
    sink.set_callbacks(gst_app::AppSinkCallbacks::builder().new_sample(move |sink| {
        let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
        let Some(buffer) = sample.buffer() else { return Ok(gst::FlowSuccess::Ok) };
        let Ok(map) = buffer.map_readable() else { return Ok(gst::FlowSuccess::Ok) };
        let value = |b: &[u8]| f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let frames = map.chunks_exact(8).map(|f| [value(&f[..4]), value(&f[4..])]);
        let start = sample.segment().and_then(|s| s.downcast_ref::<gst::ClockTime>())
            .zip(buffer.pts()).and_then(|(segment, pts)| segment.to_stream_time(pts));
        if let Ok(mut sound) = sound.lock() {
            sound.frames.extend(frames);
            let excess = sound.frames.len().saturating_sub(MAX_QUEUED);
            sound.frames.drain(..excess);
            if let Some(start) = start { sound.end = Some(frames_at(start) + (map.len() / 8) as i64); }
        }
        Ok(gst::FlowSuccess::Ok)
    }).build());
    Ok(bin.upcast())
}

impl Media {
    pub fn new(path: &str) -> Self {
        let content = if path.is_empty() { Ok((Content::Empty, None)) } else { Self::open(Path::new(path)) };
        let (content, sound) = content.unwrap_or_else(|error| (Content::Failed(error), None));
        Self { content, sound, restart_held: false }
    }

    /// Whether the file is rewinding, or within a tenth of a second of its start: a restart there would only stutter.
    fn at_start(&self) -> bool {
        match &self.content {
            Content::Playing { video, rewinding, .. } => *rewinding
                || video.pipeline.query_position::<gst::ClockTime>().is_some_and(|p| p < gst::ClockTime::from_mseconds(100)),
            _ => true,
        }
    }

    fn open(path: &Path) -> Result<(Content, Option<Arc<Mutex<Sound>>>), String> {
        let extension = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
        if STILLS.contains(&extension.as_str()) {
            let image = image::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
            return Ok((Content::Pending(image.to_rgba8()), None));
        }
        let uri = gst::glib::filename_to_uri(path, None).map_err(|e| e.to_string())?;
        let sink = rgba_sink(true);
        let sound = Arc::new(Mutex::new(Sound::default()));
        let playbin = gst::ElementFactory::make("playbin3")
            .property("uri", uri.as_str())
            .property("video-sink", &sink)
            .property("audio-sink", &sound_sink(sound.clone())?)
            .build().map_err(|e| e.to_string())?;
        let content = Content::Playing { video: Video::start(playbin, sink)?, rate: 1.0, paused: false, rewinding: false };
        Ok((content, Some(sound)))
    }
}

fn seek(pipeline: &gst::Element, rate: f64, position: gst::ClockTime) -> bool {
    pipeline.seek(rate, gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE, gst::SeekType::Set, position,
        gst::SeekType::None, gst::ClockTime::NONE).is_ok()
}

impl SourceModule for Media {
    fn prepare(&mut self, gpu: &Gpu, encoder: &mut wgpu::CommandEncoder, values: &[f32], inputs: &[Option<f32>],
        out: &OutputTex, controls: &mut [f32]) -> Result<(), String> {
        let (speed, fit) = (f64::from(values[0]), Fit::from_choice(values[1]));
        controls.fill(0.0);
        // A patched Play holds the file while low; Restart starts it over on a rising edge.
        let play = inputs.get(PLAY).copied().flatten().is_none_or(|gate| gate >= 0.5);
        let restart = inputs.get(RESTART).copied().flatten().is_some_and(|trigger| trigger >= 0.5);
        if restart && !self.restart_held && !self.at_start() { self.restart(); }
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
            Content::Playing { video, rate, paused, rewinding } => {
                let pipeline = video.pipeline.clone();
                // A rewind seeks while paused. Once every sink has prerolled (an audio file has no picture to wait
                // for), show the first frame, if any, and play on from there.
                if *rewinding {
                    if video.poll_bus()?.prerolled {
                        if let Some(sample) = video.sink.try_pull_preroll(gst::ClockTime::ZERO) { video.upload(gpu, &sample); }
                        *rewinding = false;
                        if !*paused { let _ = pipeline.set_state(gst::State::Playing); }
                    }
                    video.show(gpu, encoder, fit, out);
                    return Ok(());
                }
                if video.poll_bus()?.ended {
                    seek(&pipeline, *rate, gst::ClockTime::ZERO);
                    if let Some(end) = controls.get_mut(END) { *end = 1.0; }
                }
                let playing = pipeline.current_state() == gst::State::Playing;
                if speed < 0.01 || !play {
                    if !*paused { let _ = pipeline.set_state(gst::State::Paused); *paused = true; }
                } else {
                    if *paused { let _ = pipeline.set_state(gst::State::Playing); *paused = false; }
                    if playing && (speed - *rate).abs() > 0.01 {
                        let position = pipeline.query_position::<gst::ClockTime>().unwrap_or(gst::ClockTime::ZERO);
                        if seek(&pipeline, speed, position) { *rate = speed; }
                    }
                }
                video.pull(gpu);
                video.show(gpu, encoder, fit, out);
            }
        }
        Ok(())
    }

    fn sound(&mut self, out: &mut [[f32; 2]]) {
        // Where the picture is in the file now.
        let now = match &self.content {
            Content::Playing { video, .. } => video.pipeline.query_position::<gst::ClockTime>().map(frames_at),
            _ => None,
        };
        match self.sound.as_ref().and_then(|sound| sound.lock().ok()) {
            Some(mut sound) => sound.fill(out, now),
            None => out.fill([0.0; 2]),
        }
    }

    fn restart(&mut self) {
        if let Content::Playing { video, rate, paused, rewinding } = &mut self.content {
            // Old news must not end the rewind early.
            let _ = video.poll_bus();
            let _ = video.pipeline.set_state(gst::State::Paused);
            *rewinding = seek(&video.pipeline, *rate, gst::ClockTime::ZERO);
            if !*rewinding && !*paused { let _ = video.pipeline.set_state(gst::State::Playing); }
        }
        if let Some(mut sound) = self.sound.as_ref().and_then(|sound| sound.lock().ok()) { sound.flush(); }
    }

    fn restarted(&self) -> bool { !matches!(self.content, Content::Playing { rewinding: true, .. }) }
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
