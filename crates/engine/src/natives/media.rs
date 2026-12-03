// SPDX-License-Identifier: GPL-3.0-only

//! Camera and movie sources through GStreamer appsinks, and still images. A
//! movie's sound goes to the engine's [`MovieAudio`] for the Movie audio input.

use std::path::Path;

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;

use super::{audio::{MovieAudio, MOVIE_RATE}, SourceModule};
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

    /// Reads the bus: whether the stream ended, or its error.
    fn poll_bus(&self) -> Result<bool, String> {
        let Some(bus) = self.pipeline.bus() else { return Ok(false) };
        let mut eos = false;
        while let Some(message) = bus.pop() {
            match message.view() {
                gst::MessageView::Eos(_) => eos = true,
                gst::MessageView::Error(error) => return Err(error.error().to_string()),
                _ => (),
            }
        }
        Ok(eos)
    }

    fn show(&self, gpu: &Gpu, encoder: &mut wgpu::CommandEncoder, fit: Fit, out: &OutputTex) {
        match &self.frame {
            Some(frame) => gpu.blitter.blit(encoder, &frame.view, frame.size, out.target(), None, fit),
            None => clear(encoder, &out.view, 0.0),
        }
    }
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
    fn prepare(&mut self, gpu: &Gpu, encoder: &mut wgpu::CommandEncoder, values: &[f32], out: &OutputTex) -> Result<(), String> {
        let video = self.video.as_mut().map_err(|e| e.clone())?;
        video.poll_bus()?;
        video.pull(gpu);
        video.show(gpu, encoder, Fit::from_choice(values[0]), out);
        Ok(())
    }
}

enum Media {
    Empty,
    Still(OutputTex),
    /// A decoded still waiting for the GPU.
    Pending(image::RgbaImage),
    /// `rewinding` from a restart until the first frame after the seek shows.
    Movie { video: Video, rate: f64, paused: bool, rewinding: bool },
    Failed(String),
}

/// Slots: speed, fit.
pub struct Movie {
    media: Media,
    audio: MovieAudio,
    /// This movie's id for [`MovieAudio`].
    id: u64,
}

const STILLS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];

/// The movie's audio sink: its sound as interleaved stereo float at [`MOVIE_RATE`], sent to `audio`.
fn sound_sink(audio: MovieAudio, id: u64) -> Result<gst::Element, String> {
    let bin = gst::parse::bin_from_description("audioconvert ! audioresample ! appsink name=sound", true).map_err(|e| e.to_string())?;
    let sink = bin.by_name("sound").and_then(|e| e.downcast::<gst_app::AppSink>().ok()).ok_or("no sound sink")?;
    sink.set_caps(Some(&gst::Caps::builder("audio/x-raw").field("format", "F32LE").field("layout", "interleaved")
        .field("channels", 2i32).field("rate", MOVIE_RATE as i32).build()));
    sink.set_sync(true);
    sink.set_callbacks(gst_app::AppSinkCallbacks::builder().new_sample(move |sink| {
        let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
        if let Some(map) = sample.buffer().and_then(|b| b.map_readable().ok()) {
            audio.send(id, map.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
        }
        Ok(gst::FlowSuccess::Ok)
    }).build());
    Ok(bin.upcast())
}

impl Movie {
    pub fn new(path: &str, audio: MovieAudio) -> Self {
        let id = MovieAudio::next_id();
        let media = if path.is_empty() { Media::Empty } else { Self::open(Path::new(path), &audio, id).unwrap_or_else(Media::Failed) };
        Self { media, audio, id }
    }

    fn open(path: &Path, audio: &MovieAudio, id: u64) -> Result<Media, String> {
        let extension = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
        if STILLS.contains(&extension.as_str()) {
            let image = image::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
            return Ok(Media::Pending(image.to_rgba8()));
        }
        let uri = gst::glib::filename_to_uri(path, None).map_err(|e| e.to_string())?;
        let sink = rgba_sink(true);
        let playbin = gst::ElementFactory::make("playbin3")
            .property("uri", uri.as_str())
            .property("video-sink", &sink)
            .property("audio-sink", &sound_sink(audio.clone(), id)?)
            .build().map_err(|e| e.to_string())?;
        Ok(Media::Movie { video: Video::start(playbin, sink)?, rate: 1.0, paused: false, rewinding: false })
    }
}

impl Drop for Movie {
    /// Stops the pipeline first, so no late sample claims the movie sound again.
    fn drop(&mut self) {
        self.media = Media::Empty;
        self.audio.release(self.id);
    }
}

fn seek(pipeline: &gst::Element, rate: f64, position: gst::ClockTime) -> bool {
    pipeline.seek(rate, gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE, gst::SeekType::Set, position,
        gst::SeekType::None, gst::ClockTime::NONE).is_ok()
}

impl SourceModule for Movie {
    fn prepare(&mut self, gpu: &Gpu, encoder: &mut wgpu::CommandEncoder, values: &[f32], out: &OutputTex) -> Result<(), String> {
        let (speed, fit) = (f64::from(values[0]), Fit::from_choice(values[1]));
        if let Media::Pending(image) = &self.media {
            let still = OutputTex::upload(&gpu.device, [image.width(), image.height()]);
            still.write_rgba(&gpu.queue, image.as_raw(), image.width() * 4);
            self.media = Media::Still(still);
        }
        match &mut self.media {
            Media::Empty | Media::Pending(_) => clear(encoder, &out.view, 0.0),
            Media::Failed(error) => return Err(error.clone()),
            Media::Still(still) => gpu.blitter.blit(encoder, &still.view, still.size, out.target(), None, fit),
            Media::Movie { video, rate, paused, rewinding } => {
                let pipeline = video.pipeline.clone();
                // A rewind seeks while paused, which prerolls exactly the first frame: show it, then play on from there.
                if *rewinding {
                    if let Some(sample) = video.sink.try_pull_preroll(gst::ClockTime::ZERO) {
                        video.upload(gpu, &sample);
                        *rewinding = false;
                        if !*paused { let _ = pipeline.set_state(gst::State::Playing); }
                    }
                    video.show(gpu, encoder, fit, out);
                    return Ok(());
                }
                if video.poll_bus()? { seek(&pipeline, *rate, gst::ClockTime::ZERO); }
                let playing = pipeline.current_state() == gst::State::Playing;
                if speed < 0.01 {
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

    fn restart(&mut self) {
        if let Media::Movie { video, rate, paused, rewinding } = &mut self.media {
            let _ = video.pipeline.set_state(gst::State::Paused);
            *rewinding = seek(&video.pipeline, *rate, gst::ClockTime::ZERO);
            if !*rewinding && !*paused { let _ = video.pipeline.set_state(gst::State::Playing); }
        }
    }

    fn restarted(&self) -> bool { !matches!(self.media, Media::Movie { rewinding: true, .. }) }
}
