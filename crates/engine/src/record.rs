// SPDX-License-Identifier: GPL-3.0-only

//! Records the main image to an H.264 MP4 through a GStreamer appsrc.

use std::{path::{Path, PathBuf}, sync::{Arc, Mutex}};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;

use crate::{EngineEvent, Format};

pub const NO_ENCODER: &str = "No H.264 encoder found; install gst-plugins-ugly (x264enc)";

/// Encoders in order of preference: the factory, and the launch text from the converter on.
/// The software encoders get 4:2:0, which every player decodes; x264enc would pick 4:4:4.
const ENCODERS: [(&str, &str); 6] = [
    ("x264enc", "video/x-raw,format=I420 ! x264enc speed-preset=veryfast tune=zerolatency bitrate=20000"),
    ("openh264enc", "video/x-raw,format=I420 ! openh264enc"),
    ("nvh264enc", "nvh264enc"),
    ("vah264enc", "vah264enc"),
    ("vtenc_h264", "vtenc_h264"),
    ("mfh264enc", "mfh264enc"),
];

fn encoder() -> Option<&'static str> {
    ENCODERS.iter().find(|(name, _)| gst::ElementFactory::find(name).is_some()).map(|(_, launch)| *launch)
}

/// `~/Videos/vbash-%Y%m%d-%H%M%S.mp4`, or the home folder without a videos folder.
pub fn recording_path() -> PathBuf {
    let dir = dirs::video_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("."));
    dir.join(chrono::Local::now().format("vbash-%Y%m%d-%H%M%S.mp4").to_string())
}

pub struct Recorder {
    pub path: PathBuf,
    pub format: Format,
    pipeline: gst::Pipeline,
    source: gst_app::AppSrc,
    frames: u64,
}

impl Recorder {
    pub fn start(path: &Path, format: Format) -> Result<Self, String> {
        let encoder = encoder().ok_or(NO_ENCODER)?;
        let location = path.to_str().ok_or("The recording path is not valid UTF-8")?.replace('"', "\\\"");
        let description = format!(
            "appsrc name=src is-live=true format=time caps=video/x-raw,format=BGRA,width={},height={},framerate={}/1 \
             ! videoconvert ! {encoder} ! h264parse ! mp4mux ! filesink location=\"{location}\"",
            format.width, format.height, format.fps);
        let pipeline = gst::parse::launch(&description).map_err(|e| e.to_string())?
            .downcast::<gst::Pipeline>().map_err(|_| "The recording pipeline is not a pipeline")?;
        let source = pipeline.by_name("src").and_then(|e| e.downcast::<gst_app::AppSrc>().ok()).ok_or("The recording has no appsrc")?;
        pipeline.set_state(gst::State::Playing).map_err(|e| format!("Cannot start recording: {e}"))?;
        Ok(Self { path: path.to_owned(), format, pipeline, source, frames: 0 })
    }

    /// Pushes one BGRA frame of the recording format.
    pub fn push(&mut self, bgra: &[u8]) {
        let duration = gst::ClockTime::SECOND / u64::from(self.format.fps.max(1));
        let mut buffer = gst::Buffer::from_slice(bgra.to_vec());
        if let Some(buffer) = buffer.get_mut() {
            buffer.set_pts(duration * self.frames);
            buffer.set_duration(duration);
        }
        self.frames += 1;
        let _ = self.source.push_buffer(buffer);
    }

    /// The pipeline's error, if one happened.
    pub fn error(&self) -> Option<String> {
        let bus = self.pipeline.bus()?;
        while let Some(message) = bus.pop() {
            if let gst::MessageView::Error(error) = message.view() { return Some(error.error().to_string()); }
        }
        None
    }

    /// Ends the stream and waits up to 5 s for the file to finish. The pipeline's error, if any.
    pub fn finish(self) -> Option<String> {
        let Self { pipeline, source, .. } = self;
        let _ = source.end_of_stream();
        let mut error = None;
        if let Some(bus) = pipeline.bus() {
            let types = [gst::MessageType::Eos, gst::MessageType::Error];
            match bus.timed_pop_filtered(gst::ClockTime::from_mseconds(5000), &types) {
                Some(message) => if let gst::MessageView::Error(e) = message.view() { error = Some(e.error().to_string()) },
                None => error = Some("The recording did not finish within 5 s".into()),
            }
        }
        let _ = pipeline.set_state(gst::State::Null);
        error
    }

    /// Finishes the file on a helper thread, then queues `RecordingStopped`.
    pub fn stop(self, events: Arc<Mutex<Vec<EngineEvent>>>) {
        let path = self.path.clone();
        let _ = std::thread::Builder::new().name("vbash-recorder".into()).spawn(move || {
            let error = self.finish();
            if let Ok(mut events) = events.lock() { events.push(EngineEvent::RecordingStopped { path, error }); }
        });
    }
}
