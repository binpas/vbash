// SPDX-License-Identifier: GPL-3.0-only

//! Media files through GStreamer, pulled instead of played: `uridecodebin` into appsinks that never wait on a
//! clock, so a pipeline decodes exactly as far as it is asked to.
//!
//! Pictures: a request outside the running decode seeks to the keyframe at or before it and decodes forward,
//! putting every frame on the way into the cache, so stepping back within the group of pictures costs nothing and
//! stepping on continues the decoder. Sound comes from a second pipeline, opened on first use, that a contiguous
//! read continues and any other read seeks accurately.

use std::{collections::VecDeque, path::Path, sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex}};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;

use super::{frames_at, FrameCache, MediaInfo, MediaReader, ReaderStats, SourceKey, VideoFrame, VideoInfo};
use crate::natives::audio::RATE;

/// How far past the running decode a request still decodes on rather than seeking: about one group of pictures.
const FORWARD: i64 = 2_000_000_000;
/// The longest a pipeline may take to open, or to deliver its next sample.
const WAIT: gst::ClockTime = gst::ClockTime::from_seconds(10);
/// How long a wait for a sample lasts before the bus and the stop flag are looked at again.
const SLICE: gst::ClockTime = gst::ClockTime::from_mseconds(100);
/// How far apart (frames at [`RATE`]) a sound buffer's time and the end of the queue may be and still join up: 1 ms.
const JITTER: i64 = RATE as i64 / 1000;

/// Owns a decoder pipeline even during probing, before the requested stream is known to exist.
struct DecodePipeline(gst::Pipeline);

impl std::ops::Deref for DecodePipeline {
    type Target = gst::Pipeline;
    fn deref(&self) -> &Self::Target { &self.0 }
}

impl Drop for DecodePipeline {
    fn drop(&mut self) { let _ = self.0.set_state(gst::State::Null); }
}

/// A pipeline decoding one kind of stream (`video/` or `audio/`) into an appsink; other streams are discarded.
struct Pipe {
    pipeline: DecodePipeline,
    sink: gst_app::AppSink,
    bus: gst::Bus,
    eos: bool,
    /// The first error the bus held that no pull has returned yet.
    failure: Option<String>,
    /// Set when the reader's owner has gone: a wait for a sample then ends at once.
    stop: Arc<AtomicBool>,
}

/// An opened pipeline: its appsink unless the file has no stream of the kind, and the kinds the file holds.
struct Opened {
    pipeline: DecodePipeline,
    sink: Option<gst_app::AppSink>,
    video: bool,
    audio: bool,
    source_video: Option<VideoInfo>,
}

/// Opens `uri` and waits for it to preroll. The first stream of `kind` goes through `branch` (a bin description
/// ending in `appsink name=sink`) with `caps` on the appsink; every other stream into a fakesink.
fn open_pipeline(uri: &str, kind: &'static str, branch: &'static str, caps: gst::Caps, scaled: bool) -> Result<Opened, String> {
    let pipeline = DecodePipeline(gst::Pipeline::new());
    let decode = gst::ElementFactory::make("uridecodebin").property("uri", uri).build().map_err(|e| e.to_string())?;
    pipeline.add(&decode).map_err(|e| e.to_string())?;
    let sink: Arc<Mutex<Option<gst_app::AppSink>>> = Arc::default();
    let seen: Arc<Mutex<(bool, bool, Option<VideoInfo>)>> = Arc::default();
    let (slot, kinds, weak) = (sink.clone(), seen.clone(), pipeline.downgrade());
    decode.connect_pad_added(move |_, pad| {
        let Some(pipeline) = weak.upgrade() else { return };
        let caps_now = pad.current_caps().unwrap_or_else(|| pad.query_caps(None));
        let name = caps_now.structure(0).map(|s| s.name().as_str().to_owned()).unwrap_or_default();
        if let Ok(mut kinds) = kinds.lock() {
            kinds.0 |= name.starts_with("video/");
            kinds.1 |= name.starts_with("audio/");
        }
        let Ok(mut slot) = slot.lock() else { return };
        let element: gst::Element = if name.starts_with(kind) && slot.is_none() {
            let Ok(bin) = gst::parse::bin_from_description(branch, true) else { return };
            let Some(appsink) = bin.by_name("sink").and_then(|e| e.downcast::<gst_app::AppSink>().ok()) else { return };
            if scaled {
                let Ok(info) = gst_video::VideoInfo::from_caps(&caps_now) else { return };
                let par = info.par();
                let display_width = (f64::from(info.width()) * f64::from(par.numer()) / f64::from(par.denom()))
                    .round().clamp(1.0, f64::from(u32::MAX)) as u32;
                let (width, height) = super::artwork::thumbnail_size(display_width, info.height());
                let mut caps = caps.clone();
                let sized = caps.make_mut();
                sized.set("width", width as i32);
                sized.set("height", height as i32);
                sized.set("pixel-aspect-ratio", gst::Fraction::new(1, 1));
                appsink.set_caps(Some(&caps));
                if let Ok(mut kinds) = kinds.lock() { kinds.2 = Some(picture_info(&info)); }
            } else {
                appsink.set_caps(Some(&caps));
            }
            *slot = Some(appsink);
            bin.upcast()
        } else {
            let Ok(fake) = gst::ElementFactory::make("fakesink").property("sync", false).property("async", false).build() else { return };
            fake
        };
        if pipeline.add(&element).is_err() { return; }
        let _ = element.sync_state_with_parent();
        if let Some(target) = element.static_pad("sink") { let _ = pad.link(&target); }
    });
    // Streams of the other kind leave the demuxer undecoded: the sound pipeline must not decode the picture.
    decode.connect("autoplug-continue", false, move |values| {
        let plug_on = || -> Option<bool> {
            let pad = values.get(1)?.get::<gst::Pad>().ok()?;
            let caps = values.get(2)?.get::<gst::Caps>().ok()?;
            let name = caps.structure(0).map(|s| s.name().as_str().to_owned()).unwrap_or_default();
            let klass = pad.parent_element().and_then(|e| e.factory())
                .and_then(|f| f.metadata(gst::ELEMENT_METADATA_KLASS).map(str::to_owned)).unwrap_or_default();
            let elementary = klass.contains("Demux") || klass.contains("Parser");
            Some(!elementary || name.starts_with(kind))
        };
        // The signal must return a value; where the arguments cannot be read, plug on as decodebin would.
        Some(plug_on().unwrap_or(true).to_value())
    });
    pipeline.set_state(gst::State::Paused).map_err(|_| pipeline.bus().and_then(|bus| bus_error(&bus)).unwrap_or_else(|| "Cannot open the file".into()))?;
    let bus = pipeline.bus().ok_or("no bus")?;
    match bus.timed_pop_filtered(WAIT, &[gst::MessageType::AsyncDone, gst::MessageType::Error]) {
        Some(message) => if let gst::MessageView::Error(error) = message.view() { return Err(error.error().to_string()); },
        None => return Err("The file took too long to open".into()),
    }
    let sink = sink.lock().map_err(|e| e.to_string())?.clone();
    let (video, audio, source_video) = *seen.lock().map_err(|e| e.to_string())?;
    Ok(Opened { pipeline, sink, video, audio, source_video })
}

fn picture_info(info: &gst_video::VideoInfo) -> VideoInfo {
    let fps = info.fps();
    let frame_duration = (fps.numer() > 0)
        .then(|| 1_000_000_000 * i64::from(fps.denom()) / i64::from(fps.numer()));
    VideoInfo { width: info.width(), height: info.height(), frame_duration }
}

/// Empties the bus and returns the first error message it held. Everything else, such as the state changes and
/// tags every seek posts, is dropped: nothing reads it, and it would queue for the life of the pipeline.
fn bus_error(bus: &gst::Bus) -> Option<String> {
    let mut first = None;
    while let Some(message) = bus.pop() {
        if let gst::MessageView::Error(error) = message.view() { first = first.or_else(|| Some(error.error().to_string())); }
    }
    first
}

impl Pipe {
    fn start(opened: Opened, stop: Arc<AtomicBool>) -> Result<Option<Self>, String> {
        let Some(sink) = opened.sink else { return Ok(None) };
        let bus = opened.pipeline.bus().ok_or("no bus")?;
        opened.pipeline.set_state(gst::State::Playing).map_err(|e| e.to_string())?;
        Ok(Some(Self { pipeline: opened.pipeline, sink, bus, eos: false, failure: None, stop }))
    }

    /// Empties the bus, keeping the first error for the pull that has nothing else to return.
    fn drain_bus(&mut self) {
        if let Some(error) = bus_error(&self.bus) && self.failure.is_none() { self.failure = Some(error); }
    }

    /// The next decoded sample; `None` at the end of the stream. The wait is taken in [`SLICE`]s, so an error on
    /// the bus or a stop shows within one of them instead of after the whole [`WAIT`].
    fn pull(&mut self) -> Result<Option<gst::Sample>, String> {
        if self.eos { return Ok(None); }
        self.drain_bus();
        for _ in 0..WAIT.nseconds() / SLICE.nseconds() {
            if self.stop.load(Ordering::Acquire) { return Err("The reader was closed".into()); }
            if let Some(sample) = self.sink.try_pull_sample(SLICE) { return Ok(Some(sample)); }
            if self.sink.is_eos() {
                self.eos = true;
                return Ok(None);
            }
            self.drain_bus();
            if let Some(error) = self.failure.take() { return Err(error); }
        }
        Err("The file stopped decoding".into())
    }

    fn seek(&mut self, at: i64, flags: gst::SeekFlags) -> Result<(), String> {
        self.pipeline.seek_simple(gst::SeekFlags::FLUSH | flags, gst::ClockTime::from_nseconds(at.max(0) as u64))
            .map_err(|_| "Cannot seek in the file".to_owned())?;
        self.eos = false;
        Ok(())
    }
}

/// Where a sample's buffer sits in the file, in nanoseconds.
fn stream_time(sample: &gst::Sample, buffer: &gst::BufferRef) -> Option<i64> {
    let pts = buffer.pts()?;
    let time = match sample.segment().and_then(|s| s.downcast_ref::<gst::ClockTime>()) {
        Some(segment) => segment.to_stream_time(pts)?,
        None => pts,
    };
    i64::try_from(time.nseconds()).ok()
}

struct VideoPipe {
    pipe: Pipe,
    /// The frame the decoder delivered last; `None` after a seek.
    last: Option<Arc<VideoFrame>>,
    /// The frame decoded but not handed out yet: it shows until the next frame's time, which the next decode tells.
    pending: Option<VideoFrame>,
    /// The frame duration the caps give, for buffers without one.
    frame_duration: Option<i64>,
}

impl VideoPipe {
    /// The next frame in presentation order, shown until the frame after it starts (muxers round times, so the
    /// buffers' own durations leave gaps); the last frame keeps its own duration. `None` at the end.
    fn next(&mut self) -> Result<Option<Arc<VideoFrame>>, String> {
        loop {
            let decoded = self.decode()?;
            match (self.pending.take(), decoded) {
                (None, None) => return Ok(None),
                (None, Some(frame)) => self.pending = Some(frame),
                (Some(mut frame), Some(after)) => {
                    if after.pts > frame.pts { frame.duration = after.pts - frame.pts; }
                    self.pending = Some(after);
                    return Ok(Some(Arc::new(frame)));
                }
                (Some(frame), None) => return Ok(Some(Arc::new(frame))),
            }
        }
    }

    /// Forgets the decode in progress, before a seek.
    fn reset(&mut self) {
        self.last = None;
        self.pending = None;
    }

    fn decode(&mut self) -> Result<Option<VideoFrame>, String> {
        let Some(sample) = self.pipe.pull()? else { return Ok(None) };
        let (Some(caps), Some(buffer)) = (sample.caps(), sample.buffer()) else { return Err("A frame without a picture".into()) };
        let info = gst_video::VideoInfo::from_caps(caps).map_err(|e| e.to_string())?;
        let previous = self.pending.as_ref().map(VideoFrame::end).or_else(|| self.last.as_ref().map(|f| f.end()));
        let pts = stream_time(&sample, buffer).or(previous).unwrap_or(0);
        let duration = buffer.duration().and_then(|d| i64::try_from(d.nseconds()).ok()).filter(|d| *d > 0)
            .or(self.frame_duration).unwrap_or(1);
        let map = buffer.map_readable().map_err(|e| e.to_string())?;
        let (width, height, stride) = (info.width(), info.height(), info.stride()[0] as usize);
        let row = width as usize * 4;
        let mut rgba = Vec::with_capacity(row * height as usize);
        for line in map.chunks(stride).take(height as usize) { rgba.extend_from_slice(&line[..row.min(line.len())]); }
        if rgba.len() != row * height as usize { return Err("A frame shorter than its size".into()); }
        Ok(Some(VideoFrame { pts, duration, width, height, rgba }))
    }
}

struct AudioPipe {
    pipe: Pipe,
    /// Decoded sound not handed out yet, starting at `head` (frames at [`RATE`]); `None` after a seek.
    queue: VecDeque<[f32; 2]>,
    head: Option<i64>,
    /// Audio after a sparse gap; retain the buffer without allocating silence beyond the read.
    pending: Option<gst::Sample>,
}

impl AudioPipe {
    /// Decodes until the queue reaches `until` (frames at [`RATE`]) or the stream ends. Each buffer lands at its
    /// own file position: a gap is filled with silence and an overlap dropped.
    fn fill(&mut self, until: i64) -> Result<(), String> {
        while self.head.is_none_or(|head| head + (self.queue.len() as i64) < until) {
            let sample = match self.pending.take() {
                Some(sample) => sample,
                None => match self.pipe.pull()? { Some(sample) => sample, None => return Ok(()) },
            };
            let Some(buffer) = sample.buffer() else { continue };
            let Some(at) = stream_time(&sample, buffer).map(frames_at) else { continue };
            let head = *self.head.get_or_insert(at);
            let expected = head + self.queue.len() as i64;
            // Buffer times are rounded, so within a millisecond of where the queue ends a buffer simply follows on;
            // inserting or dropping a sample there would click.
            let off = if (at - expected).abs() <= JITTER { 0 } else { at - expected };
            if off > 0 {
                let gap = off.min(until - expected);
                self.queue.extend(std::iter::repeat_n([0.0; 2], gap as usize));
                if gap < off {
                    self.pending = Some(sample);
                    return Ok(());
                }
            }
            let map = buffer.map_readable().map_err(|e| e.to_string())?;
            let value = |b: &[u8]| f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            let frames = map.as_chunks::<8>().0.iter().map(|f| [value(&f[..4]), value(&f[4..])]);
            self.queue.extend(frames.skip(usize::try_from(-off).unwrap_or(0)));
        }
        Ok(())
    }
}

pub(super) struct GstReader {
    uri: String,
    info: MediaInfo,
    video: Option<VideoPipe>,
    audio: Option<AudioPipe>,
    cache: FrameCache,
    key: SourceKey,
    stats: ReaderStats,
    stop: Arc<AtomicBool>,
}

impl GstReader {
    /// `stop` ends the waits for the decoder once it is set.
    pub(super) fn open(path: &Path, cache: FrameCache, key: SourceKey, stop: Arc<AtomicBool>) -> Result<Self, String> {
        Self::open_size(path, cache, key, false, stop)
    }

    pub(super) fn open_size(path: &Path, cache: FrameCache, key: SourceKey, scaled: bool, stop: Arc<AtomicBool>) -> Result<Self, String> {
        gst::init().map_err(|e| format!("Cannot start GStreamer: {e}"))?;
        let path = std::fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let uri = gst::glib::filename_to_uri(&path, None).map_err(|e| e.to_string())?.to_string();
        let caps = gst_video::VideoCapsBuilder::new().format(gst_video::VideoFormat::Rgba).build();
        let branch = if scaled {
            "videoscale ! videoconvert ! appsink name=sink sync=false max-buffers=2 drop=false"
        } else {
            "videoconvert ! appsink name=sink sync=false max-buffers=4 drop=false"
        };
        let opened = open_pipeline(&uri, "video/", branch, caps, scaled)?;
        let duration = opened.pipeline.query_duration::<gst::ClockTime>().and_then(|d| i64::try_from(d.nseconds()).ok());
        let has_audio = opened.audio;
        let video_info = opened.sink.as_ref().and_then(|sink| sink.static_pad("sink")?.current_caps())
            .and_then(|caps| gst_video::VideoInfo::from_caps(&caps).ok())
            .map(|info| picture_info(&info));
        if opened.video && video_info.is_none() { return Err("The file's picture could not be decoded".into()); }
        let video_info = opened.source_video.or(video_info);
        let frame_duration = video_info.and_then(|v| v.frame_duration);
        let video = Pipe::start(opened, stop.clone())?.map(|pipe| VideoPipe { pipe, last: None, pending: None, frame_duration });
        let info = MediaInfo { duration, video: video_info, audio: has_audio };
        Ok(Self { uri, info, video, audio: None, cache, key, stats: ReaderStats::default(), stop })
    }

    /// Opens the sound pipeline on first use.
    fn open_audio(&mut self) -> Result<(), String> {
        if self.audio.is_some() { return Ok(()); }
        let caps = gst::Caps::builder("audio/x-raw").field("format", "F32LE").field("layout", "interleaved")
            .field("channels", 2i32).field("rate", RATE as i32).build();
        let opened = open_pipeline(&self.uri, "audio/",
            "audioconvert ! audioresample ! appsink name=sink sync=false max-buffers=8 drop=false", caps, false)?;
        let pipe = Pipe::start(opened, self.stop.clone())?.ok_or("The file has no sound")?;
        self.audio = Some(AudioPipe { pipe, queue: VecDeque::new(), head: None, pending: None });
        Ok(())
    }
}

impl MediaReader for GstReader {
    fn info(&self) -> &MediaInfo { &self.info }

    fn frame_at(&mut self, at: i64) -> Result<Arc<VideoFrame>, String> {
        let at = at.max(0);
        if let Some(frame) = self.cache.covering(self.key, at) {
            self.stats.hits += 1;
            return Ok(frame);
        }
        let video = self.video.as_mut().ok_or("The file has no picture")?;
        if let Some(last) = &video.last {
            // The decoder ended: everything after the last frame shows the last frame.
            if last.shows(at) || (video.pipe.eos && at >= last.pts) { return Ok(last.clone()); }
        }
        let ahead = video.last.as_ref().is_some_and(|last| at >= last.end() && at < last.end() + FORWARD);
        if !ahead {
            video.pipe.seek(at, gst::SeekFlags::KEY_UNIT | gst::SeekFlags::SNAP_BEFORE)?;
            video.reset();
            self.stats.seeks += 1;
        }
        loop {
            let Some(frame) = video.next()? else {
                return video.last.clone().ok_or_else(|| "The file has no picture to show".into());
            };
            self.stats.decoded += 1;
            self.cache.insert(self.key, frame.clone());
            let previous = video.last.replace(frame.clone());
            if frame.shows(at) { return Ok(frame); }
            // Past the time: the frame before it was still showing, unless this is the first one (a seek that
            // landed late, or a time before the picture starts).
            if frame.pts > at { return Ok(previous.filter(|p| p.pts <= at).unwrap_or(frame)); }
        }
    }

    fn audio(&mut self, at: i64, out: &mut [[f32; 2]]) -> Result<(), String> {
        out.fill([0.0; 2]);
        if !self.info.audio { return Ok(()); }
        let start = frames_at(at.max(0));
        self.open_audio()?;
        let audio = self.audio.as_mut().expect("opened above");
        let contiguous = audio.head.is_some_and(|head| {
            start >= head && start <= head + audio.queue.len() as i64 + frames_at(FORWARD)
        });
        if !contiguous {
            audio.pipe.seek(at, gst::SeekFlags::ACCURATE)?;
            audio.queue.clear();
            audio.head = None;
            audio.pending = None;
            self.stats.seeks += 1;
        }
        audio.fill(start + out.len() as i64)?;
        let end = start + out.len() as i64;
        if let Some(head) = audio.head {
            // Sound before `start` goes; sound that only begins after it leaves silence in front.
            let drop = usize::try_from(start - head).unwrap_or(0).min(audio.queue.len());
            audio.queue.drain(..drop);
            let lead = usize::try_from(head - start).unwrap_or(0).min(out.len());
            let mut taken = 0;
            for slot in out.iter_mut().skip(lead) {
                let Some(frame) = audio.queue.pop_front() else { break };
                *slot = frame;
                taken += 1;
            }
            // Where the queue now starts; past the end of the sound, where this read ended, so the next one continues.
            audio.head = Some((head.max(start) + taken).max(end));
        } else {
            audio.head = Some(end);
        }
        Ok(())
    }

    fn stats(&self) -> ReaderStats { self.stats }
}
