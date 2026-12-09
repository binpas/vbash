// SPDX-License-Identifier: GPL-3.0-only

//! Records the main image to an H.264 MP4 through a GStreamer appsrc, with the
//! Audio module's input as an AAC track when one is open.

use std::{
    fs::{self, OpenOptions},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::{AtomicU64, Ordering}},
    time::{Duration, Instant},
};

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

struct MoviePipeline {
    pipeline: gst::Pipeline,
    video: gst_app::AppSrc,
    audio: Option<gst_app::AppSrc>,
}

impl MoviePipeline {
    fn new(path: &Path, format: Format, encoder: &str, aac: Option<(u32, &str)>, live: bool) -> Result<Self, String> {
        let location = path.to_str().ok_or("The movie path is not valid UTF-8")?;
        // The live mux gets half a second of slack for the video encoder's timestamp offset.
        // Offline, both sources can run ahead of preroll; only compressed data gets this much room.
        let (queue, mux, parse_audio) = if live {
            ("queue", "mp4mux name=mux latency=500000000", "")
        } else {
            ("queue max-size-time=2000000000 max-size-buffers=512 max-size-bytes=16777216",
             "mp4mux name=mux", "! aacparse name=aac_packets ! audio/mpeg,mpegversion=4,stream-format=raw")
        };
        let mut description = format!(
            "appsrc name=video is-live={live} format=time caps=video/x-raw,format=BGRA,width={},height={},framerate={}/1 \
             ! videoconvert ! {encoder} ! h264parse ! {queue} ! {mux} ! filesink name=movie",
            format.width, format.height, format.fps);
        if let Some((rate, aac)) = aac {
            description += &format!(" appsrc name=audio is-live={live} format=time \
                caps=audio/x-raw,format=F32LE,layout=interleaved,rate={rate},channels=2,channel-mask=(bitmask)0x3 \
                ! audioconvert ! audioresample ! {aac} {parse_audio} ! {queue} ! mux.");
        }
        let pipeline = gst::parse::launch(&description).map_err(|e| e.to_string())?
            .downcast::<gst::Pipeline>().map_err(|_| "The movie pipeline is not a pipeline")?;
        pipeline.by_name("movie").ok_or("The movie has no file sink")?.set_property("location", location);
        let appsrc = |name| pipeline.by_name(name).and_then(|e| e.downcast::<gst_app::AppSrc>().ok())
            .ok_or_else(|| format!("The movie has no {name} appsrc"));
        let video = appsrc("video")?;
        let audio = aac.map(|_| appsrc("audio")).transpose()?;
        Ok(Self { pipeline, video, audio })
    }
}

fn pipeline_error(pipeline: &gst::Pipeline) -> Option<String> {
    let bus = pipeline.bus()?;
    while let Some(message) = bus.pop() {
        if let gst::MessageView::Error(error) = message.view() { return Some(error.error().to_string()); }
    }
    None
}

fn wait_for_movie(pipeline: &gst::Pipeline, timeout: Duration) -> Result<(), String> {
    let bus = pipeline.bus().ok_or("The movie pipeline has no bus")?;
    let types = [gst::MessageType::Eos, gst::MessageType::Error];
    match bus.timed_pop_filtered(gst::ClockTime::from_seconds(timeout.as_secs()), &types) {
        Some(message) => match message.view() {
            gst::MessageView::Error(e) => Err(e.error().to_string()),
            _ => Ok(()),
        },
        None => Err(format!("The movie did not finish within {} s", timeout.as_secs())),
    }
}

fn timestamp(index: u64, rate: u32) -> gst::ClockTime {
    gst::ClockTime::from_nseconds((u128::from(index) * 1_000_000_000 / u128::from(rate)) as u64)
}

fn timed_buffer(bytes: Vec<u8>, index: u64, count: u64, rate: u32) -> gst::Buffer {
    let mut buffer = gst::Buffer::from_slice(bytes);
    let metadata = buffer.get_mut().expect("new buffer is uniquely owned");
    let pts = timestamp(index, rate);
    metadata.set_pts(pts);
    metadata.set_duration(timestamp(index + count, rate) - pts);
    buffer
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
        let (aac, note) = match audio_rate {
            Some(rate) => match aac_encoder() {
                Some(aac) => (Some((rate, aac)), None),
                None => (None, Some(NO_AAC.to_owned())),
            },
            None => (None, None),
        };
        let MoviePipeline { pipeline, video, audio } =
            MoviePipeline::new(path, format, encoder, aac.map(|(rate, (aac, _))| (rate, aac)), true)?;
        let audio = audio.zip(aac).map(|(source, (rate, (_, skip)))| AudioTrack { source, rate, frames: 0, skip });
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
    pub fn error(&self) -> Option<String> { pipeline_error(&self.pipeline) }

    /// Ends the stream and waits up to 5 s for the file to finish. The pipeline's error, if any.
    pub fn finish(self) -> Option<String> {
        let Self { pipeline, video, audio, .. } = self;
        let _ = video.end_of_stream();
        if let Some(track) = audio { let _ = track.source.end_of_stream(); }
        let error = wait_for_movie(&pipeline, Duration::from_secs(5)).err();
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

const EXPORT_RATE: u32 = crate::natives::audio::RATE;
const EXPORT_TIMEOUT: Duration = Duration::from_secs(5);
const VIDEO_BUFFERS: u64 = 4;
const AUDIO_BUFFERS: u64 = 16;

/// An uncommitted file beside its destination, so publishing never needs a cross-volume copy.
struct ExportFile(PathBuf);

impl ExportFile {
    fn create(destination: &Path) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let directory = destination.parent().ok_or("The export destination has no parent")?;
        loop {
            let serial = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = directory.join(format!(".vbash-export-{}-{serial}.tmp", std::process::id()));
            if path == destination { continue; }
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(_) => return Ok(Self(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("Cannot create temporary export: {e}")),
            }
        }
    }
}

impl Drop for ExportFile {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() { let _ = fs::remove_file(&self.0); }
    }
}

/// Offline writer. Dropping it without `finish` discards the temporary movie.
pub(crate) struct ExportMovie {
    movie: MoviePipeline,
    temporary: ExportFile,
    destination: PathBuf,
    fps: u32,
    samples: u64,
    aac_packets: Option<(Arc<AtomicU64>, u64)>,
}

impl ExportMovie {
    pub(crate) fn start(path: &Path, format: Format, audio: bool) -> Result<Self, String> {
        if format.fps == 0 { return Err("An export needs a nonzero frame rate".into()); }
        let encoder = encoder().ok_or(NO_ENCODER)?;
        // Resolve the working directory once; the final rename must use the same directory as filesink.
        let destination = std::path::absolute(path).map_err(|e| e.to_string())?;
        let temporary = ExportFile::create(&destination)?;
        let aac = audio.then(|| aac_encoder().ok_or(NO_AAC)).transpose()?;
        let movie = MoviePipeline::new(&temporary.0, format, encoder, aac.map(|(aac, _)| (EXPORT_RATE, aac)), false)?;
        movie.video.set_max_bytes(VIDEO_BUFFERS * u64::from(format.width) * u64::from(format.height) * 4);
        if let Some(audio) = &movie.audio {
            let block = u64::from(EXPORT_RATE.div_ceil(format.fps));
            audio.set_max_bytes(AUDIO_BUFFERS * block * 8);
        }
        let aac_packets = aac.map(|(_, priming)| trim_aac_priming(&movie.pipeline, priming)).transpose()?;
        let export = Self { movie, temporary, destination, fps: format.fps, samples: 0, aac_packets };
        export.movie.pipeline.set_state(gst::State::Playing).map_err(|e| format!("Cannot start export: {e}"))?;
        Ok(export)
    }

    pub(crate) fn push(&mut self, frame: u64, bgra: Vec<u8>, sound: &[[f32; 2]]) -> Result<(), String> {
        let mut video = Some(timed_buffer(bgra, frame, 1, self.fps));
        let count = sound.len() as u64;
        let mut audio = self.movie.audio.as_ref().filter(|_| count != 0).map(|source| {
            let bytes = bytemuck::cast_slice(sound).to_vec();
            (source, timed_buffer(bytes, self.samples, count, EXPORT_RATE))
        });
        let since = Instant::now();
        // This writer is the only producer. Check capacity before each nonblocking push,
        // allowing either branch to move first even when the other waits on mux preroll.
        loop {
            if let Some(error) = pipeline_error(&self.movie.pipeline) { return Err(error); }
            if self.movie.video.current_level_bytes() < self.movie.video.max_bytes()
                && let Some(buffer) = video.take()
            {
                self.movie.video.push_buffer(buffer).map_err(|e| format!("Cannot queue export frame: {e}"))?;
            }
            if let Some((source, _)) = &audio
                && source.current_level_bytes() < source.max_bytes()
                && let Some((source, buffer)) = audio.take()
            {
                source.push_buffer(buffer).map_err(|e| format!("Cannot queue export audio: {e}"))?;
                self.samples += count;
            }
            if video.is_none() && audio.is_none() { return Ok(()); }
            if since.elapsed() >= EXPORT_TIMEOUT { return Err("The export encoder stopped accepting frames".into()); }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    pub(crate) fn finish(mut self) -> Result<(), String> {
        self.movie.video.end_of_stream().map_err(|e| format!("Cannot end export video: {e}"))?;
        if let Some(audio) = &self.movie.audio {
            audio.end_of_stream().map_err(|e| format!("Cannot end export audio: {e}"))?;
        }
        wait_for_movie(&self.movie.pipeline, EXPORT_TIMEOUT)?;
        if self.aac_packets.as_ref().is_some_and(|(seen, skip)| seen.load(Ordering::Acquire) <= *skip) {
            return Err("The export encoder produced no AAC audio".into());
        }
        // Close filesink before replacing the destination (required on Windows).
        self.movie.pipeline.set_state(gst::State::Null).map_err(|e| format!("Cannot close export: {e}"))?;
        fs::rename(&self.temporary.0, &self.destination).map_err(|e| format!("Cannot publish export: {e}"))?;
        self.temporary.0.clear();
        Ok(())
    }
}

impl Drop for ExportMovie {
    fn drop(&mut self) { let _ = self.movie.pipeline.set_state(gst::State::Null); }
}

/// Discard full AAC lead-in packets, rather than throwing away the start of the input PCM.
/// The first retained packet may still have a short decoder warm-up transient.
fn trim_aac_priming(pipeline: &gst::Pipeline, priming: u64) -> Result<(Arc<AtomicU64>, u64), String> {
    let pad = pipeline.by_name("aac_packets").and_then(|parser| parser.static_pad("src"))
        .ok_or("The export has no AAC parser")?;
    const AAC_FRAME: u64 = 1024;
    let seen = Arc::new(AtomicU64::new(0));
    let packets = seen.clone();
    let skip = priming / AAC_FRAME;
    pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        let Some(buffer) = info.buffer_mut() else { return gst::PadProbeReturn::Ok };
        if buffer.flags().contains(gst::BufferFlags::HEADER) { return gst::PadProbeReturn::Ok; }
        let packet = packets.fetch_add(1, Ordering::AcqRel);
        if packet < skip { return gst::PadProbeReturn::Drop; }
        let pts = timestamp((packet - skip) * AAC_FRAME, EXPORT_RATE);
        let buffer = buffer.make_mut();
        buffer.set_pts(pts);
        if buffer.dts().is_some() { buffer.set_dts(pts); }
        gst::PadProbeReturn::Ok
    }).ok_or("Cannot configure AAC priming compensation")?;
    Ok((seen, skip))
}
