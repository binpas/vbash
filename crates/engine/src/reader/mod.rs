// SPDX-License-Identifier: GPL-3.0-only

//! Media files read on demand: ask for the frame shown at a time, or the sound from a time, and get it, decoded
//! now or from the frame cache. Nothing here runs on a clock; the caller decides what time it is.
//!
//! Times are file positions in nanoseconds. [`open`] picks a reader: stills through the image crate, everything
//! else through GStreamer (`GstReader`). [`Prefetcher`] runs a reader on its own thread and keeps the
//! [`FrameCache`] filled ahead of a wanted time, so a render loop never waits on a decoder.

pub mod artwork;
mod cache;
mod gst_reader;
mod prefetch;
mod still;

use std::{path::Path, sync::Arc};

pub use cache::{FrameCache, SourceKey, DEFAULT_BUDGET};
pub use prefetch::Prefetcher;

/// One decoded picture: RGBA rows without padding, shown from `pts` for `duration` (nanoseconds).
#[derive(Debug, PartialEq)]
pub struct VideoFrame {
    pub pts: i64,
    pub duration: i64,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl VideoFrame {
    /// When the next frame takes over.
    pub fn end(&self) -> i64 { self.pts.saturating_add(self.duration) }

    /// Whether this is the frame shown at `at`.
    pub fn shows(&self, at: i64) -> bool { (self.pts..self.end()).contains(&at) }
}

/// What a file holds.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaInfo {
    /// `None` for stills and streams that don't say.
    pub duration: Option<i64>,
    pub video: Option<VideoInfo>,
    pub audio: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    /// `None` for stills and variable frame rates.
    pub frame_duration: Option<i64>,
}

/// What a reader did so far, for tests and benchmarks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReaderStats {
    /// Jumps of the decoder to a keyframe.
    pub seeks: u64,
    /// Frames the decoder produced.
    pub decoded: u64,
    /// Requests the frame cache answered.
    pub hits: u64,
}

/// A media file to pull pictures and sound from. One thread at a time; calls block while decoding.
pub trait MediaReader: Send {
    fn info(&self) -> &MediaInfo;
    /// The frame shown at `at`: the first frame before the picture starts, the last after it ends.
    fn frame_at(&mut self, at: i64) -> Result<Arc<VideoFrame>, String>;
    /// Fills `out` with stereo sound at [`crate::natives::audio::RATE`] from `at`; silence where the file has none.
    /// A read that starts where the last one ended continues without seeking.
    fn audio(&mut self, at: i64, out: &mut [[f32; 2]]) -> Result<(), String>;
    fn stats(&self) -> ReaderStats { ReaderStats::default() }
}

/// The still image formats, read without GStreamer.
pub const STILLS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];

pub fn is_still(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| STILLS.contains(&e.to_ascii_lowercase().as_str()))
}

/// A reader for `path` whose frames go into `cache`.
pub fn open(path: &Path, cache: &FrameCache) -> Result<Box<dyn MediaReader>, String> {
    open_key(path, cache, SourceKey::of(path)?)
}

fn open_key(path: &Path, cache: &FrameCache, key: SourceKey) -> Result<Box<dyn MediaReader>, String> {
    if is_still(path) {
        Ok(Box::new(still::StillReader::open(path, cache.clone(), key)?))
    } else {
        Ok(Box::new(gst_reader::GstReader::open(path, cache.clone(), key)?))
    }
}

/// Probes the file's duration in seconds for a new Timeline clip. Blocks while opening the source.
pub fn clip_length(path: &Path) -> Result<f64, String> {
    let reader = open(path, &FrameCache::new(0))?;
    if is_still(path) { return Ok(vbash_core::timeline::STILL_LENGTH); }
    reader.info().duration.filter(|&ns| ns > 0).map(|ns| ns as f64 / 1e9)
        .ok_or_else(|| format!("{}: no duration reported", path.display()))
}

/// Nanoseconds as frames at [`crate::natives::audio::RATE`], to the nearest frame.
fn frames_at(ns: i64) -> i64 {
    ((i128::from(ns) * i128::from(crate::natives::audio::RATE) + 500_000_000) / 1_000_000_000) as i64
}
