// SPDX-License-Identifier: GPL-3.0-only

//! Small, demand-driven timeline pictures and audio peaks. Poll `generation` to redraw after a result,
//! and repeat `request` for the visible range to fill it incrementally.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, VecDeque},
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Weak, mpsc},
    time::{Duration, Instant},
};

use super::{FrameCache, MediaInfo, MediaReader, SourceKey, frames_at, gst_reader::GstReader, is_still, still::StillReader};
use crate::natives::audio::RATE;

const WIDTH: u32 = 128;
const HEIGHT: u32 = 80;
const QUEUE: usize = 8;
const SOURCES: usize = 16;
const THUMBS: usize = 64;
const THUMBS_PER_JOB: usize = 8;
const BLOCKS_PER_JOB: usize = 4;
const FRAMES_PER_PEAK: i64 = 256;
const PEAKS_PER_BLOCK: i64 = 256;
const FRAMES_PER_BLOCK: i64 = FRAMES_PER_PEAK * PEAKS_PER_BLOCK;
const DETAIL_BLOCKS: usize = 64;
const SUMMARY_BLOCKS: usize = 1024;
const RECHECK: Duration = Duration::from_secs(1);

/// A tightly packed, display-size BGRA image.
#[derive(Debug)]
pub struct Thumbnail {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Artwork retained by a timeline. All file IO and decoding happen on the shared worker.
pub struct ArtworkCache {
    life: Arc<()>,
    tx: mpsc::Sender<ResultSet>,
    rx: mpsc::Receiver<ResultSet>,
    state: RefCell<State>,
}

#[derive(Default)]
struct State {
    sources: HashMap<PathBuf, Source>,
    generation: u64,
    pending: usize,
}

struct Source {
    key: Option<SourceKey>,
    used: Instant,
    checked: Option<Instant>,
    pending: bool,
    info: Option<MediaInfo>,
    thumbs_failed: bool,
    audio_failed: bool,
    thumbs: HashMap<i64, (Instant, Arc<Thumbnail>)>,
    wave: BTreeMap<i64, WaveBlock>,
    details: VecDeque<i64>,
    summaries: VecDeque<i64>,
}

type Peak = [f32; 2];

struct WaveBlock {
    summary: Peak,
    detail: Option<Box<[Peak]>>,
}

struct Job {
    life: Weak<()>,
    reply: mpsc::Sender<ResultSet>,
    path: PathBuf,
    key: Option<SourceKey>,
    info: Option<MediaInfo>,
    times: Vec<i64>,
    blocks: Vec<i64>,
    detail: bool,
}

struct ResultSet {
    path: PathBuf,
    key: Option<SourceKey>,
    opened: Option<MediaInfo>,
    thumbs_failed: bool,
    audio_failed: bool,
    thumbs: Vec<(i64, Arc<Thumbnail>)>,
    blocks: Vec<(i64, WaveBlock)>,
}

impl Default for ArtworkCache {
    fn default() -> Self { Self::new() }
}

impl ArtworkCache {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { life: Arc::new(()), tx, rx, state: RefCell::new(State::default()) }
    }

    /// Schedule missing artwork in a visible file-time range (nanoseconds). A saturated worker
    /// queue leaves work for a later request; painting never waits for it.
    pub fn request(&mut self, path: &Path, times: &[i64], audio: Range<i64>) {
        self.receive();
        let state = self.state.get_mut();
        let now = Instant::now();
        if !state.sources.contains_key(path) {
            if state.sources.len() == SOURCES {
                let oldest = state.sources.iter().filter(|(_, s)| !s.pending)
                    .min_by_key(|(_, s)| s.used).map(|(path, _)| path.clone());
                let Some(oldest) = oldest else { return };
                state.sources.remove(&oldest);
                state.generation += 1;
            }
            state.sources.insert(path.to_owned(), Source::new(now));
        }
        let source = state.sources.get_mut(path).unwrap();
        source.used = now;
        if source.pending || state.pending == QUEUE { return; }
        let recheck = source.checked.is_none_or(|at| now.duration_since(at) >= RECHECK);
        let available = source.checked.is_none() || source.info.is_some();
        let mut missing = Vec::new();
        let mut blocks = Vec::new();
        let mut detail = false;
        if available {
            if !source.thumbs_failed && source.info.as_ref().is_none_or(|info| info.video.is_some()) {
                let stride = times.len().div_ceil(THUMBS).max(1);
                for &at in times.iter().step_by(stride) {
                    let at = thumb_time(path, at, source.info.as_ref());
                    if let Some((used, _)) = source.thumbs.get_mut(&at) { *used = now; }
                    else if missing.len() < THUMBS_PER_JOB && !missing.contains(&at) { missing.push(at); }
                }
            }
            if !source.audio_failed && source.info.as_ref().is_none_or(|info| info.audio) && !is_still(path) {
                let end = source.info.as_ref().and_then(|i| i.duration).map_or(audio.end, |d| d.min(audio.end));
                let frames = frames_at(audio.start.max(0))..frames_at(end.max(0));
                if !frames.is_empty() {
                    let first = frames.start / FRAMES_PER_BLOCK;
                    let last = (frames.end - 1) / FRAMES_PER_BLOCK;
                    let count = (last - first + 1) as usize;
                    detail = count <= DETAIL_BLOCKS;
                    // Very long files are progressively sampled across the view, not fully decoded and
                    // evicted over and over. Keep headroom for summaries already used at another zoom.
                    let stride = count.div_ceil(SUMMARY_BLOCKS / 2).max(1) as i64;
                    let mut block = first;
                    while block <= last && blocks.len() < BLOCKS_PER_JOB {
                        if source.wave.get(&block).is_none_or(|b| detail && b.detail.is_none()) { blocks.push(block); }
                        block += stride;
                    }
                }
            }
        }
        if !recheck && missing.is_empty() && blocks.is_empty() { return; }
        let job = Job { life: Arc::downgrade(&self.life), reply: self.tx.clone(), path: path.to_owned(),
            key: source.key, info: source.info.clone(), times: missing, blocks, detail };
        if worker().is_some_and(|tx| tx.try_send(job).is_ok()) {
            source.pending = true;
            state.pending += 1;
        }
    }

    pub fn thumbnail(&self, path: &Path, at: i64) -> Option<Arc<Thumbnail>> {
        self.receive();
        let state = self.state.borrow();
        let source = state.sources.get(path)?;
        source.thumbs.get(&thumb_time(path, at, source.info.as_ref())).map(|(_, thumb)| thumb.clone())
    }

    /// Per-bin low/high values across both channels. Bins without any decoded samples are `None`.
    pub fn waveform(&self, path: &Path, range: Range<i64>, bins: usize) -> Vec<Option<[f32; 2]>> {
        self.receive();
        let state = self.state.borrow();
        let mut out = Vec::with_capacity(bins);
        let wave = state.sources.get(path).map(|s| &s.wave).filter(|w| !w.is_empty());
        if let Some(wave) = wave.filter(|_| !range.is_empty()) {
            let start = i128::from(range.start);
            let span = i128::from(range.end) - start;
            let edge = |k: usize| (start + span * k as i128 / bins as i128) as i64;
            for k in 0..bins {
                let end = edge(k + 1);
                if end <= 0 { out.push(None); continue; }
                let lo = frames_at(edge(k).max(0));
                let hi = frames_at(end).max(lo + 1);
                out.push(aggregate(wave, lo..hi));
            }
        } else { out.resize(bins, None); }
        out
    }

    pub fn info(&self, path: &Path) -> Option<MediaInfo> {
        self.receive();
        self.state.borrow().sources.get(path)?.info.clone()
    }

    pub fn generation(&self) -> u64 {
        self.receive();
        self.state.borrow().generation
    }

    fn receive(&self) {
        let mut state = self.state.borrow_mut();
        for result in self.rx.try_iter() {
            state.pending -= 1;
            let changed = state.sources.get_mut(&result.path).is_some_and(|source| source.apply(result));
            state.generation += u64::from(changed);
        }
    }
}

impl Source {
    fn new(now: Instant) -> Self {
        Self { key: None, used: now, checked: None, pending: false, info: None,
            thumbs_failed: false, audio_failed: false, thumbs: HashMap::new(), wave: BTreeMap::new(),
            details: VecDeque::new(), summaries: VecDeque::new() }
    }

    fn apply(&mut self, result: ResultSet) -> bool {
        let now = Instant::now();
        let different = self.key != result.key;
        if different {
            *self = Self::new(self.used);
            self.key = result.key;
        }
        self.checked = Some(now);
        self.pending = false;
        let changed = different || self.info != result.opened || !result.thumbs.is_empty() || !result.blocks.is_empty();
        self.info = result.opened;
        self.thumbs_failed |= result.thumbs_failed;
        self.audio_failed |= result.audio_failed;
        for (at, image) in result.thumbs {
            if self.thumbs.len() == THUMBS && let Some(old) = self.thumbs.iter().min_by_key(|(_, (used, _))| *used).map(|(&at, _)| at) {
                self.thumbs.remove(&old);
            }
            self.thumbs.insert(at, (now, image));
        }
        for (at, block) in result.blocks {
            if block.detail.is_some() {
                if self.details.len() == DETAIL_BLOCKS && let Some(old) = self.details.pop_front() {
                    self.wave.get_mut(&old).unwrap().detail = None;
                }
                self.details.push_back(at);
            }
            if !self.wave.contains_key(&at) {
                if self.summaries.len() == SUMMARY_BLOCKS && let Some(old) = self.summaries.pop_front() {
                    if self.wave.remove(&old).is_some_and(|b| b.detail.is_some()) {
                        self.details.retain(|&at| at != old);
                    }
                }
                self.summaries.push_back(at);
            } else {
                // Recently promoted detail cannot be the summary that gets evicted next.
                self.summaries.retain(|&old| old != at);
                self.summaries.push_back(at);
            }
            self.wave.insert(at, block);
        }
        changed
    }
}

fn thumb_time(path: &Path, at: i64, info: Option<&MediaInfo>) -> i64 {
    if is_still(path) { return 0; }
    info.and_then(|i| i.duration).map_or(at.max(0), |d| at.clamp(0, d.saturating_sub(1).max(0)))
}

pub(super) fn thumbnail_size(width: u32, height: u32) -> (u32, u32) {
    let scale = (f64::from(WIDTH) / f64::from(width)).min(f64::from(HEIGHT) / f64::from(height)).min(1.0);
    let scaled = |d| (f64::from(d) * scale).round().max(1.0) as u32;
    (scaled(width), scaled(height))
}

fn worker() -> Option<&'static mpsc::SyncSender<Job>> {
    static WORKER: LazyLock<Option<mpsc::SyncSender<Job>>> = LazyLock::new(|| {
        let (tx, rx) = mpsc::sync_channel::<Job>(QUEUE);
        std::thread::Builder::new().name("timeline-artwork".into()).spawn(move || {
            let cache = FrameCache::new(4 << 20);
            let mut readers = VecDeque::new();
            loop {
                match rx.recv_timeout(Duration::from_secs(2)) {
                    Ok(job) => if job.life.strong_count() != 0 { process(job, &cache, &mut readers); },
                    Err(mpsc::RecvTimeoutError::Timeout) => readers.clear(),
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        }).ok()?;
        Some(tx)
    });
    WORKER.as_ref()
}

type Readers = VecDeque<(SourceKey, Option<Box<dyn MediaReader>>)>;

fn process(job: Job, cache: &FrameCache, readers: &mut Readers) {
    let Job { life, reply, path, key: previous, info, times, blocks, detail } = job;
    let key = SourceKey::of(&path).ok();
    let mut result = ResultSet { path, key, opened: None, thumbs_failed: false, audio_failed: false,
        thumbs: Vec::new(), blocks: Vec::new() };
    // A health check against an unchanged identity does not need to reopen an idle decoder.
    if key == previous && times.is_empty() && blocks.is_empty() {
        result.opened = info;
        let _ = reply.send(result);
        return;
    }
    if let Some(key) = key {
        let existing = readers.iter().position(|(k, _)| *k == key).and_then(|k| readers.remove(k));
        let (_, mut reader) = existing.unwrap_or_else(|| {
            let path = &result.path;
            let reader: Option<Box<dyn MediaReader>> = if is_still(path) {
                StillReader::open_size(path, cache.clone(), key, true).ok().map(|r| Box::new(r) as _)
            } else {
                GstReader::open_size(path, cache.clone(), key, true, Arc::default()).ok().map(|r| Box::new(r) as _)
            };
            (key, reader)
        });
        if let Some(reader) = &mut reader {
            let info = reader.info().clone();
            // A replacement is reprobed, but work selected against the old duration is discarded.
            if previous.is_none() || previous == Some(key) {
                for at in times.into_iter().take_while(|_| info.video.is_some() && life.strong_count() != 0) {
                    let at = thumb_time(&result.path, at, Some(&info));
                    if result.thumbs.iter().any(|(t, _)| *t == at) { continue; }
                    let Ok(frame) = reader.frame_at(at) else { result.thumbs_failed = true; break };
                    let mut bgra = Vec::with_capacity(frame.rgba.len());
                    for &[r, g, b, a] in frame.rgba.as_chunks::<4>().0 { bgra.extend_from_slice(&[b, g, r, a]); }
                    result.thumbs.push((at, Arc::new(Thumbnail { width: frame.width, height: frame.height, bgra })));
                }
                if info.audio && !blocks.is_empty() && life.strong_count() != 0 {
                    let mut scratch = vec![[0.0; 2]; FRAMES_PER_BLOCK as usize];
                    for block in blocks.into_iter().take_while(|_| life.strong_count() != 0) {
                        let frames = block * FRAMES_PER_BLOCK;
                        let at = (i128::from(frames) * 1_000_000_000 / i128::from(RATE)) as i64;
                        if info.duration.is_some_and(|d| at >= d) { break; }
                        if reader.audio(at, &mut scratch).is_err() { result.audio_failed = true; break; }
                        result.blocks.push((block, wave_block(&scratch, detail)));
                    }
                }
            }
            result.opened = Some(info);
        }
        // Keep adjacent jobs on the same decoder without leaving a pipeline open for every file.
        if readers.len() == 2 { readers.pop_back(); }
        readers.push_front((key, reader));
    }
    let _ = reply.send(result);
}

fn wave_block(samples: &[[f32; 2]], detail: bool) -> WaveBlock {
    let mut summary = [f32::INFINITY, f32::NEG_INFINITY];
    let mut peaks = detail.then(|| Vec::with_capacity(samples.len().div_ceil(FRAMES_PER_PEAK as usize)));
    for chunk in samples.chunks(FRAMES_PER_PEAK as usize) {
        let mut peak = [f32::INFINITY, f32::NEG_INFINITY];
        for &sample in chunk {
            for x in sample.into_iter().filter(|x| x.is_finite()) { merge(&mut peak, [x, x]); }
        }
        if peak[0] > peak[1] { peak = [0.0, 0.0]; }
        merge(&mut summary, peak);
        if let Some(peaks) = &mut peaks { peaks.push(peak); }
    }
    WaveBlock { summary, detail: peaks.map(Vec::into_boxed_slice) }
}

fn aggregate(blocks: &BTreeMap<i64, WaveBlock>, frames: Range<i64>) -> Option<Peak> {
    let first = frames.start / FRAMES_PER_BLOCK;
    let last = (frames.end - 1) / FRAMES_PER_BLOCK;
    let mut peak = [f32::INFINITY, f32::NEG_INFINITY];
    for (&at, block) in blocks.range(first..=last) {
        let base = at * FRAMES_PER_BLOCK;
        let start = (frames.start - base).max(0) / FRAMES_PER_PEAK;
        let end = 1 + (frames.end - 1 - base) / FRAMES_PER_PEAK;
        if start == 0 && end >= PEAKS_PER_BLOCK {
            merge(&mut peak, block.summary);
        } else if let Some(detail) = &block.detail {
            for &p in &detail[start as usize..(end as usize).min(detail.len())] { merge(&mut peak, p); }
        } else {
            merge(&mut peak, block.summary);
        }
    }
    (peak[0] <= peak[1]).then_some(peak)
}

fn merge(peak: &mut Peak, [lo, hi]: Peak) {
    peak[0] = peak[0].min(lo);
    peak[1] = peak[1].max(hi);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peaks_preserve_both_channels_and_aggregate_only_overlapping_blocks() {
        let mut samples = vec![[0.25, 0.5]; FRAMES_PER_BLOCK as usize];
        samples[255] = [-0.75, 0.0];
        samples[256] = [0.0, 0.875];
        let mut blocks = BTreeMap::from([(2, wave_block(&samples, true))]);
        blocks.insert(3, wave_block(&vec![[0.1, 0.2]; FRAMES_PER_BLOCK as usize], false));
        let start = 2 * FRAMES_PER_BLOCK;
        assert_eq!(aggregate(&blocks, 0..start), None);
        assert_eq!(aggregate(&blocks, start..start + 256), Some([-0.75, 0.5]));
        assert_eq!(aggregate(&blocks, start + 255..start + 257), Some([-0.75, 0.875]));
        assert_eq!(aggregate(&blocks, start + FRAMES_PER_BLOCK - 1..start + FRAMES_PER_BLOCK + 10), Some([0.1, 0.5]));
        assert_eq!(aggregate(&blocks, start..start + 2 * FRAMES_PER_BLOCK), Some([-0.75, 0.875]));
    }
}
