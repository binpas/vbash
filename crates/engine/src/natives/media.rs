// SPDX-License-Identifier: GPL-3.0-only

//! Camera capture through a GStreamer appsink.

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

/// Slots: fit.
pub struct Camera {
    video: Result<Video, String>,
}

impl Camera {
    pub fn new(name: &str) -> Self { Self { video: Self::open(name) } }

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
        let result = self.video.as_mut().map_err(|e| e.clone()).and_then(|video| {
            video.poll_bus()?;
            video.pull(gpu);
            Ok(video.frame.as_ref())
        });
        if let Ok(Some(frame)) = result {
            gpu.blitter.blit(encoder, &frame.view, frame.size, out.target(), None, Fit::from_choice(values[0]));
        } else {
            clear(encoder, &out.view, 0.0);
        }
        result.map(|_| ())
    }
}
