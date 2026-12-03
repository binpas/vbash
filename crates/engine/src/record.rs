// SPDX-License-Identifier: GPL-3.0-only

//! Records the main image to an H.264 MP4 through a GStreamer appsrc, with the
//! Audio module's input as an AAC track when one is open.

use std::{path::{Path, PathBuf}, sync::{Arc, Mutex}, time::Instant};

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

pub const NO_AAC: &str = "no sound: no AAC encoder found; install gst-plugins-bad (fdkaacenc) or gst-libav";

/// AAC encoders in order of preference, with their settings and their priming: the frames of lead-in they put
/// before the sound, which MP4 files from them keep, so the sound would trail the picture. 1024 is AAC-LC's
/// standard; FDK primes 2048 (both measured against a flash-and-beep clip).
const AAC_ENCODERS: [(&str, &str, u64); 5] = [
    ("fdkaacenc", "fdkaacenc bitrate=192000", 2048),
    ("avenc_aac", "avenc_aac bitrate=192000", 1024),
    ("faac", "faac bitrate=192000", 1024),
    ("voaacenc", "voaacenc bitrate=192000", 1024),
    ("mfaacenc", "mfaacenc", 1024),
];

/// The first AAC encoder available: its launch text and priming.
fn aac_encoder() -> Option<(&'static str, u64)> {
    AAC_ENCODERS.iter().find(|(name, ..)| gst::ElementFactory::find(name).is_some()).map(|&(_, launch, priming)| (launch, priming))
}

/// The sound track: interleaved stereo f32 at the input's rate, stamped by sample count.
struct AudioTrack {
    source: gst_app::AppSrc,
    rate: u32,
    frames: u64,
    /// Frames still to drop from the start, as many as the encoder's priming adds, so sound keeps time with the picture.
    skip: u64,
}

impl AudioTrack {
    fn push(&mut self, stereo: &[f32]) {
        let dropped = (self.skip as usize).min(stereo.len() / 2);
        self.skip -= dropped as u64;
        let stereo = &stereo[dropped * 2..];
        let count = (stereo.len() / 2) as u64;
        if count == 0 { return; }
        let at = |frames: u64| gst::ClockTime::from_nseconds(frames * 1_000_000_000 / u64::from(self.rate));
        let mut buffer = gst::Buffer::from_slice(bytemuck::cast_slice::<f32, u8>(stereo).to_vec());
        if let Some(buffer) = buffer.get_mut() {
            buffer.set_pts(at(self.frames));
            buffer.set_duration(at(self.frames + count) - at(self.frames));
        }
        self.frames += count;
        let _ = self.source.push_buffer(buffer);
    }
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
    video: gst_app::AppSrc,
    audio: Option<AudioTrack>,
    started: Instant,
    last_video: Option<gst::ClockTime>,
}

impl Recorder {
    /// Starts a recording; with `audio_rate`, it also records sound. The note says why sound was left out.
    pub fn start(path: &Path, format: Format, audio_rate: Option<u32>) -> Result<(Self, Option<String>), String> {
        let encoder = encoder().ok_or(NO_ENCODER)?;
        let location = path.to_str().ok_or("The recording path is not valid UTF-8")?.replace('"', "\\\"");
        let (aac, note) = match audio_rate {
            Some(rate) => match aac_encoder() {
                Some(aac) => (Some((rate, aac)), None),
                None => (None, Some(NO_AAC.to_owned())),
            },
            None => (None, None),
        };
        // Live sources: the muxer interleaves by arrival time, within half a second of slack,
        // instead of waiting on timestamps that the video encoder offsets.
        let mut description = format!(
            "appsrc name=video is-live=true format=time caps=video/x-raw,format=BGRA,width={},height={},framerate={}/1 \
             ! videoconvert ! {encoder} ! h264parse ! queue ! mp4mux name=mux latency=500000000 ! filesink location=\"{location}\"",
            format.width, format.height, format.fps);
        if let Some((rate, (aac, _))) = aac {
            description += &format!(" appsrc name=audio is-live=true format=time \
                caps=audio/x-raw,format=F32LE,layout=interleaved,rate={rate},channels=2,channel-mask=(bitmask)0x3 \
                ! audioconvert ! audioresample ! {aac} ! queue ! mux.");
        }
        let pipeline = gst::parse::launch(&description).map_err(|e| e.to_string())?
            .downcast::<gst::Pipeline>().map_err(|_| "The recording pipeline is not a pipeline")?;
        let appsrc = |name| pipeline.by_name(name).and_then(|e| e.downcast::<gst_app::AppSrc>().ok());
        let video = appsrc("video").ok_or("The recording has no video appsrc")?;
        let audio = aac.and_then(|(rate, (_, priming))| appsrc("audio").map(|source| AudioTrack { source, rate, frames: 0, skip: priming }));
        pipeline.set_state(gst::State::Playing).map_err(|e| format!("Cannot start recording: {e}"))?;
        let recorder = Self { path: path.to_owned(), format, pipeline, video, audio, started: Instant::now(), last_video: None };
        Ok((recorder, note))
    }

    /// Pushes one BGRA frame of the recording format, stamped with when it was rendered.
    pub fn push_video(&mut self, bgra: &[u8], rendered: Instant) {
        let Some(since) = rendered.checked_duration_since(self.started) else { return };
        let pts = gst::ClockTime::from_nseconds(since.as_nanos() as u64);
        if self.last_video.is_some_and(|last| pts <= last) { return; }
        self.last_video = Some(pts);
        let mut buffer = gst::Buffer::from_slice(bgra.to_vec());
        if let Some(buffer) = buffer.get_mut() {
            buffer.set_pts(pts);
            buffer.set_duration(gst::ClockTime::SECOND / u64::from(self.format.fps.max(1)));
        }
        let _ = self.video.push_buffer(buffer);
    }

    pub fn records_audio(&self) -> bool { self.audio.is_some() }

    /// Feeds this frame's sound: interleaved stereo at `rate`. Without sound, or at
    /// another rate than the recording started with, silence keeps the track in time.
    pub fn push_audio(&mut self, sound: Option<(&[f32], u32)>, now: Instant) {
        let Some(track) = &mut self.audio else { return };
        match sound {
            Some((stereo, rate)) if rate == track.rate => track.push(stereo),
            _ => {
                let due = (now.saturating_duration_since(self.started).as_secs_f64() * f64::from(track.rate)) as u64;
                let missing = due.saturating_sub(track.frames).min(u64::from(track.rate));
                track.push(&vec![0.0; missing as usize * 2]);
            }
        }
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
        let Self { pipeline, video, audio, .. } = self;
        let _ = video.end_of_stream();
        if let Some(track) = audio { let _ = track.source.end_of_stream(); }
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
