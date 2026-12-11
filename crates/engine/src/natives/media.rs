// SPDX-License-Identifier: GPL-3.0-only

//! Camera capture through a GStreamer appsink.

use std::sync::mpsc;

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;

use super::{SourceFrame, SourceModule};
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

/// A running pipeline that ends in an RGBA appsink, and the texture of its newest frame.
struct Video {
    pipeline: gst::Pipeline,
    sink: gst_app::AppSink,
    frame: Option<OutputTex>,
}

impl Video {
    /// Uploads the newest sample, if any arrived since the last frame.
    fn pull(&mut self, gpu: &Gpu) {
        let mut newest = None;
        while let Some(sample) = self.sink.try_pull_sample(gst::ClockTime::ZERO) { newest = Some(sample); }
        let Some(sample) = newest else { return };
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

    fn poll_bus(&self) -> Result<(), String> {
        let Some(bus) = self.pipeline.bus() else { return Ok(()) };
        while let Some(message) = bus.pop() {
            if let gst::MessageView::Error(error) = message.view() { return Err(error.error().to_string()); }
        }
        Ok(())
    }
}

impl Drop for Video {
    fn drop(&mut self) { let _ = self.pipeline.set_state(gst::State::Null); }
}

/// Where a camera is: opening on its own thread, showing frames, or broken until its settings change.
enum State {
    Opening(mpsc::Receiver<Result<Video, String>>),
    Running(Video),
    Failed(String),
}

/// Slots: fit.
pub struct Camera {
    state: State,
}

impl Camera {
    /// Opens `name` on its own thread: starting a camera can take seconds, which must not stall the picture.
    pub fn new(name: &str) -> Self {
        let (sender, opened) = mpsc::channel();
        let name = name.to_owned();
        let spawned = std::thread::Builder::new().name("vbash-camera".into()).spawn(move || { let _ = sender.send(Self::open(&name)); });
        Self { state: match spawned { Ok(_) => State::Opening(opened), Err(error) => State::Failed(error.to_string()) } }
    }

    fn open(name: &str) -> Result<Video, String> {
        let device = camera_devices().into_iter().find(|d| name.is_empty() || d.display_name() == name)
            .ok_or_else(|| format!("Camera '{name}' not found"))?;
        let source = device.create_element(None).map_err(|e| e.to_string())?;
        let convert = gst::ElementFactory::make("videoconvert").build().map_err(|e| e.to_string())?;
        let sink = gst_app::AppSink::builder()
            .caps(&gst_video::VideoCapsBuilder::new().format(gst_video::VideoFormat::Rgba).build())
            .max_buffers(1).drop(true).sync(false).build();
        let pipeline = gst::Pipeline::new();
        pipeline.add_many([&source, &convert, sink.upcast_ref()]).map_err(|e| e.to_string())?;
        gst::Element::link_many([&source, &convert, sink.upcast_ref()]).map_err(|e| e.to_string())?;
        pipeline.set_state(gst::State::Playing).map_err(|e| format!("Cannot start video: {e}"))?;
        Ok(Video { pipeline, sink, frame: None })
    }
}

impl SourceModule for Camera {
    fn prepare(&mut self, frame: &SourceFrame<'_>, encoder: &mut wgpu::CommandEncoder, values: &[f32], _: &[Option<f32>],
        out: &OutputTex, _: &mut [f32]) -> Result<(), String> {
        let gpu = frame.gpu;
        if let State::Opening(opened) = &self.state {
            match opened.try_recv() {
                Ok(Ok(video)) => self.state = State::Running(video),
                Ok(Err(error)) => self.state = State::Failed(error),
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => self.state = State::Failed("The camera thread stopped".into()),
            }
        }
        // A pipeline error (an unplugged camera) ends the stream for good: the module keeps the error until it is rebuilt.
        if let State::Running(video) = &self.state && let Err(error) = video.poll_bus() { self.state = State::Failed(error); }
        match &mut self.state {
            State::Running(video) => {
                video.pull(gpu);
                match &video.frame {
                    Some(frame) => gpu.blitter.blit(encoder, &frame.view, frame.size, out.target(), None, Fit::from_choice(values[0])),
                    None => clear(encoder, &out.view, 0.0),
                }
                Ok(())
            }
            State::Opening(_) => {
                clear(encoder, &out.view, 0.0);
                Ok(())
            }
            State::Failed(error) => {
                clear(encoder, &out.view, 0.0);
                Err(error.clone())
            }
        }
    }
}
