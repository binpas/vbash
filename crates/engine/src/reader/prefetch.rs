// SPDX-License-Identifier: GPL-3.0-only

//! A reader on its own thread. The render loop asks for upcoming video and sound, and only reads data already decoded.

use std::{
    collections::VecDeque,
    path::Path,
    sync::{atomic::{AtomicBool, Ordering}, Arc, Condvar, Mutex, MutexGuard},
};

use super::{FrameCache, MediaInfo, SourceKey, VideoFrame, frames_at};
use crate::natives::audio::RATE;

const CHUNK: usize = RATE as usize / 10;
const LEAD: usize = CHUNK * 6;
const PRIME: usize = CHUNK * 4;
const KEEP: usize = CHUNK * 2;
const MAX_LEAD: usize = RATE as usize * 2;

#[derive(Default)]
struct Sound {
    head: i64,
    want: i64,
    id: u64,
    frames: VecDeque<[f32; 2]>,
    filling: bool,
    lead: usize,
}

impl Sound {
    fn tail(&self) -> i64 { self.head + self.frames.len() as i64 }

    fn covers(&self, start: i64, len: usize) -> bool {
        start >= self.head && start + len as i64 <= self.tail()
    }

    fn advance(&mut self, want: i64) {
        let drop = (want - self.head - KEEP as i64).clamp(0, self.frames.len() as i64);
        self.frames.drain(..drop as usize);
        self.head += drop;
        self.want = want;
    }

    fn peek(&self, at: i64, out: &mut [[f32; 2]]) {
        let start = at.max(self.head);
        let end = self.tail().min(at + out.len() as i64);
        if start >= end { return; }
        let read = (start - self.head) as usize;
        let write = (start - at) as usize;
        let len = (end - start) as usize;
        for (slot, sample) in out[write..write + len].iter_mut().zip(self.frames.range(read..read + len)) { *slot = *sample; }
    }
}

/// The first and last pictures of the file, as far as the decoder has shown them. A time outside every decoded
/// frame shows the nearer end, the way [`super::MediaReader::frame_at`] answers it, for any time and not just
/// the one that was asked when the decoder found out.
#[derive(Default)]
struct Edges {
    first: Option<Arc<VideoFrame>>,
    last: Option<Arc<VideoFrame>>,
}

impl Edges {
    /// Takes in `frame`, which the reader gave for `at` without showing it: `at` lies before the picture starts or
    /// after it ends.
    fn note(&mut self, at: i64, frame: &Arc<VideoFrame>) {
        if at < frame.pts { self.first = Some(frame.clone()); }
        else if at >= frame.end() { self.last = Some(frame.clone()); }
    }

    /// The end picture standing in for `at`: the last from its start on, the first before its start.
    fn at(&self, at: i64) -> Option<&Arc<VideoFrame>> {
        self.last.as_ref().filter(|last| at >= last.pts).or_else(|| self.first.as_ref().filter(|first| at < first.pts))
    }
}

#[derive(Default)]
struct State {
    want: Option<(i64, i64)>,
    prime_video: Option<i64>,
    key: Option<SourceKey>,
    info: Option<MediaInfo>,
    error: Option<String>,
    /// Why the sound failed; the picture goes on without it, and `info` says the file has none.
    sound_error: Option<String>,
    edges: Edges,
    sound: Option<Sound>,
    prime: Option<Sound>,
    next_id: u64,
}

impl State {
    fn new_sound(&mut self, at: i64, lead: usize) -> Sound {
        self.next_id += 1;
        Sound { head: at, want: at, id: self.next_id, frames: VecDeque::new(), filling: true, lead }
    }
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    /// Set when the Prefetcher goes. The decoder's waits read it too, so it lives outside the lock.
    stop: Arc<AtomicBool>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> { self.state.lock().unwrap_or_else(|e| e.into_inner()) }
}

/// Opens a file on a worker thread and decodes upcoming video and sound.
pub struct Prefetcher {
    shared: Arc<Shared>,
    cache: FrameCache,
}

impl Prefetcher {
    /// Starts the worker. File access and decoder setup happen on that thread.
    pub fn spawn(path: &Path, cache: &FrameCache) -> Result<Self, String> {
        let shared = Arc::new(Shared::default());
        let (path, worker_cache, worker_shared) = (path.to_owned(), cache.clone(), shared.clone());
        std::thread::Builder::new().name("vbash-reader".into())
            .spawn(move || end_of(&worker_shared, || run(&path, &worker_cache, &worker_shared)))
            .map_err(|e| e.to_string())?;
        Ok(Self { shared, cache: cache.clone() })
    }

    /// Decode the frame at `at` and on to `at + ahead`; replaces any earlier request not yet done.
    pub fn want(&self, at: i64, ahead: i64) {
        let at = at.max(0);
        self.shared.lock().want = Some((at, at.saturating_add(ahead.max(0))));
        self.shared.wake.notify_one();
    }

    /// Warms the first frames at loop-in without replacing normal lookahead.
    pub fn prime_video(&self, at: i64) {
        self.shared.lock().prime_video = Some(at.max(0));
        self.shared.wake.notify_one();
    }

    /// The frame shown at `at`, if it is decoded; never waits for the decoder.
    pub fn frame(&self, at: i64) -> Option<Arc<VideoFrame>> {
        let key = self.shared.lock().key?;
        self.cache.covering(key, at).or_else(|| self.shared.lock().edges.at(at).cloned())
    }

    /// Keep a rolling window of sound ahead of this file position (nanoseconds).
    pub fn want_audio(&self, at: i64) {
        self.want_audio_span(at, 0);
    }

    /// As `want_audio`, with extra lead in nanoseconds for fast playback, capped at two seconds.
    pub fn want_audio_span(&self, at: i64, ahead: i64) {
        let lead = (frames_at(ahead.max(0)) as usize).clamp(LEAD, MAX_LEAD);
        let at = frames_at(at.max(0));
        let mut state = self.shared.lock();
        // A jump to the upcoming loop-in promotes its buffer instead of discarding valid decoded sound.
        if !state.sound.as_ref().is_some_and(|s| s.covers(at, 0)) {
            if state.prime.as_ref().is_some_and(|s| s.covers(at, 1)) {
                let prime = state.prime.take();
                state.prime = std::mem::replace(&mut state.sound, prime);
            } else if state.sound.as_ref().is_none_or(|s| at < s.head || at > s.tail() + KEEP as i64) {
                state.sound = Some(state.new_sound(at, lead));
            }
        }
        if let Some(sound) = &mut state.sound {
            if lead > sound.lead { sound.filling = true; }
            sound.lead = lead;
            sound.advance(at);
        }
        self.shared.wake.notify_one();
    }

    /// Decodes a second window at an upcoming discontinuity without replacing the main window.
    pub fn prime_audio(&self, at: i64) {
        let at = frames_at(at.max(0));
        let mut state = self.shared.lock();
        let lead = state.sound.as_ref().map_or(PRIME, |s| s.lead.saturating_sub(CHUNK * 2).max(PRIME));
        if state.sound.as_ref().is_some_and(|s| s.covers(at, lead)) { return; }
        match &mut state.prime {
            Some(prime) if prime.want == at => prime.lead = lead,
            _ => state.prime = Some(state.new_sound(at, lead)),
        }
        self.shared.wake.notify_one();
    }

    /// Whether the decoder has the first block of sound at this position. Silent files need no buffer.
    pub fn audio_ready(&self, at: i64) -> bool {
        let at = frames_at(at.max(0));
        let state = self.shared.lock();
        state.info.as_ref().is_some_and(|info| !info.audio)
            || [&state.sound, &state.prime].into_iter().flatten().any(|s| s.covers(at, CHUNK))
    }

    /// Copies sound at this file position without consuming it. Missing samples are silent; returns false if any
    /// samples were missing. The renderer can read both sides of a loop from one worker.
    pub fn audio(&self, at: i64, out: &mut [[f32; 2]]) -> bool {
        out.fill([0.0; 2]);
        let at = frames_at(at.max(0));
        let state = self.shared.lock();
        let mut complete = state.info.as_ref().is_some_and(|info| !info.audio);
        for sound in [&state.prime, &state.sound].into_iter().flatten() {
            sound.peek(at, out);
            complete |= sound.covers(at, out.len());
        }
        complete
    }

    /// What the file holds, once it opened.
    pub fn info(&self) -> Option<MediaInfo> { self.shared.lock().info.clone() }

    /// Why the file could not be opened or read.
    pub fn error(&self) -> Option<String> { self.shared.lock().error.clone() }

    /// Why the sound could not be read. The picture goes on without it, and [`Self::info`] then says the file has none.
    pub fn sound_error(&self) -> Option<String> { self.shared.lock().sound_error.clone() }
}

impl Drop for Prefetcher {
    fn drop(&mut self) {
        // Set under the lock, so a worker between its check and its wait cannot miss the wake.
        { let _state = self.shared.lock(); self.shared.stop.store(true, Ordering::Release); }
        self.shared.wake.notify_one();
        // A worker can be inside a GStreamer call. Let it shut itself down off the render thread.
    }
}

#[derive(Clone, Copy)]
struct VideoWindow {
    start: i64,
    end: i64,
    next: Option<i64>,
}

enum Work {
    Video { at: i64, prime: bool },
    Audio { id: u64, at: i64, len: usize },
}

fn audio_work(sound: Option<&Sound>, chunk: usize) -> Option<Work> {
    let sound = sound?;
    let at = sound.tail();
    let count = sound.want + sound.lead as i64 - at;
    (count > 0).then(|| Work::Audio { id: sound.id, at, len: chunk.min(count as usize) })
}

fn sound_work(sound: Option<&mut Sound>, urgent: bool) -> Option<Work> {
    let sound = sound?;
    let lead = sound.tail() - sound.want;
    if lead < (sound.lead / 2) as i64 { sound.filling = true; }
    if lead >= sound.lead as i64 { sound.filling = false; }
    if !sound.filling || (urgent && lead >= CHUNK as i64) { return None; }
    audio_work(Some(sound), CHUNK)
}

fn video_request(window: &mut Option<VideoWindow>, cache: &FrameCache, key: SourceKey, at: i64, end: i64) {
    *window = Some(match *window {
        Some(v) if v.start <= at && at <= v.end && cache.covering(key, at).is_some() => {
            let next = v.next.or_else(|| {
                if end > v.end { Some(cache.covering(key, v.end).map_or(v.end, |frame| frame.end())) } else { None }
            });
            VideoWindow { start: at, end, next: next.filter(|&next| next <= end) }
        }
        _ => VideoWindow { start: at, end, next: Some(at) },
    });
}

fn run(path: &Path, cache: &FrameCache, shared: &Shared) -> Result<(), String> {
    let key = SourceKey::of(path)?;
    if shared.stop.load(Ordering::Acquire) { return Ok(()); }
    let mut reader = super::open_key(path, cache, key, shared.stop.clone())?;
    let info = reader.info().clone();
    {
        let mut state = shared.lock();
        state.key = Some(key);
        state.info = Some(info.clone());
    }
    let mut video: Option<VideoWindow> = None;
    let mut prime_video = None;
    let mut has_sound = info.audio;
    let mut samples = Vec::new();
    loop {
        let work = {
            let mut state = shared.lock();
            loop {
                if shared.stop.load(Ordering::Acquire) { return Ok(()); }
                if let Some((at, end)) = state.want.take().filter(|_| info.video.is_some()) {
                    video_request(&mut video, cache, key, at, end);
                }
                if let Some(at) = state.prime_video.take().filter(|_| info.video.is_some()) {
                    video_request(&mut prime_video, cache, key, at, at.saturating_add(100_000_000));
                }
                // First paint the requested frame; then give audio low-water priority over video lookahead.
                if let Some(at) = video.and_then(|v| v.next.filter(|&next| next == v.start)) {
                    break Work::Video { at, prime: false };
                }
                if has_sound && let Some(work) = sound_work(state.sound.as_mut(), true) { break work; }
                if let Some(at) = video.and_then(|v| v.next) { break Work::Video { at, prime: false }; }
                if has_sound && let Some(work) = sound_work(state.sound.as_mut(), false)
                    .or_else(|| audio_work(state.prime.as_ref(), MAX_LEAD)) { break work; }
                if let Some(at) = prime_video.and_then(|v| v.next) { break Work::Video { at, prime: true }; }
                state = shared.wake.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };
        match work {
            Work::Video { at, prime } => {
                let frame = reader.frame_at(at)?;
                let window = if prime { &mut prime_video } else { &mut video };
                let window = window.as_mut().expect("video work has a window");
                if !frame.shows(at) { shared.lock().edges.note(at, &frame); }
                let end = frame.end();
                window.next = (end > at && end <= window.end).then_some(end);
            }
            Work::Audio { id, at, len } => {
                samples.resize(len, [0.0; 2]);
                let ns = (i128::from(at) * 1_000_000_000 / i128::from(RATE)) as i64;
                match reader.audio(ns, &mut samples) {
                    Ok(()) => {
                        let mut state = shared.lock();
                        let State { sound, prime, .. } = &mut *state;
                        if let Some(target) = [sound, prime].into_iter().flatten().find(|s| s.id == id) {
                            target.frames.extend(samples.iter().copied());
                        }
                    }
                    // The picture does not need the sound: say so, stop decoding it, and go on with the video.
                    Err(error) => {
                        has_sound = false;
                        let mut state = shared.lock();
                        state.sound = None;
                        state.prime = None;
                        if let Some(info) = &mut state.info { info.audio = false; }
                        state.sound_error = Some(error);
                    }
                }
            }
        }
    }
}

/// Runs the worker's `job`. However it ends, with an error or a panic, the reason is left in `shared` for the
/// render loop to read; without it a worker that dies would leave its clip waiting for ever.
fn end_of(shared: &Shared, job: impl FnOnce() -> Result<(), String>) {
    let error = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)) {
        Ok(Ok(())) => return,
        Ok(Err(error)) => error,
        Err(panic) => {
            let reason = panic.downcast_ref::<&str>().map(|s| (*s).to_owned()).or_else(|| panic.downcast_ref::<String>().cloned());
            format!("The reader stopped: {}", reason.unwrap_or_else(|| "unknown error".into()))
        }
    };
    shared.lock().error = Some(error);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(pts: i64, duration: i64) -> Arc<VideoFrame> {
        Arc::new(VideoFrame { pts, duration, width: 1, height: 1, rgba: vec![0; 4] })
    }

    /// Any file that exists will do for a key; nothing reads it.
    fn key() -> SourceKey { SourceKey::of(&Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")).unwrap() }

    /// Sound starting at frame `head` whose every sample is its own frame number.
    fn sound(head: i64, len: usize) -> Sound {
        Sound { head, frames: (0..len).map(|k| [(head + k as i64) as f32; 2]).collect(), ..Sound::default() }
    }

    fn window(window: Option<VideoWindow>) -> Option<(i64, i64, Option<i64>)> { window.map(|v| (v.start, v.end, v.next)) }

    #[test]
    fn the_end_pictures_stand_in_for_any_time_outside_the_decoded_frames() {
        let (first, last) = (frame(100, 40), frame(900, 40));
        let mut edges = Edges::default();
        assert!(edges.at(0).is_none() && edges.at(5000).is_none());
        // A frame that shows the asked time is not an edge.
        edges.note(120, &first);
        assert!(edges.at(0).is_none());
        // The reader gave the first picture for a time before it and the last for a time after it.
        edges.note(10, &first);
        edges.note(2000, &last);
        for at in [0, 10, 99] { assert_eq!(edges.at(at).map(|f| f.pts), Some(100), "at {at}"); }
        for at in [900, 939, 940, 5000] { assert_eq!(edges.at(at).map(|f| f.pts), Some(900), "at {at}"); }
        // Between them is the cache's business.
        for at in [100, 500, 899] { assert!(edges.at(at).is_none(), "at {at}"); }
    }

    #[test]
    fn sound_covers_what_it_holds_and_the_point_it_ends_at() {
        let held = sound(1000, 100);
        assert!(held.covers(1000, 100) && held.covers(1099, 1));
        assert!(!held.covers(999, 1) && !held.covers(1000, 101) && !held.covers(1100, 1));
        // A zero-length read asks whether the position is in the window, its end included.
        assert!(held.covers(1100, 0) && !held.covers(1101, 0));
    }

    #[test]
    fn peek_copies_only_the_overlap() {
        let held = sound(1000, 100);
        let mut out = [[-1.0; 2]; 8];
        held.peek(996, &mut out);
        assert_eq!(out.map(|s| s[0]), [-1.0, -1.0, -1.0, -1.0, 1000.0, 1001.0, 1002.0, 1003.0]);
        let mut out = [[-1.0; 2]; 8];
        held.peek(1096, &mut out);
        assert_eq!(out.map(|s| s[1]), [1096.0, 1097.0, 1098.0, 1099.0, -1.0, -1.0, -1.0, -1.0]);
        for at in [0, 1100, 5000] {
            let mut out = [[-1.0; 2]; 8];
            held.peek(at, &mut out);
            assert_eq!(out, [[-1.0; 2]; 8], "at {at}");
        }
        // Peeking consumes nothing.
        assert_eq!((held.head, held.frames.len()), (1000, 100));
    }

    #[test]
    fn advancing_keeps_a_margin_behind_the_wanted_position() {
        let mut held = sound(1000, CHUNK * 3);
        held.advance(1000 + KEEP as i64);
        assert_eq!((held.head, held.frames.len(), held.want), (1000, CHUNK * 3, 1000 + KEEP as i64));
        held.advance(1000 + KEEP as i64 + 500);
        assert_eq!((held.head, held.frames.len()), (1500, CHUNK * 3 - 500));
        assert_eq!(held.frames.front(), Some(&[1500.0; 2]));
        // Behind the window nothing goes, and the wanted position is still noted.
        held.advance(10);
        assert_eq!((held.head, held.want), (1500, 10));
        // Far past the end everything goes, and the window ends where the sound did.
        held.advance(1_000_000);
        assert_eq!((held.head, held.tail(), held.want), (1000 + CHUNK as i64 * 3, 1000 + CHUNK as i64 * 3, 1_000_000));
    }

    #[test]
    fn sound_is_asked_for_in_chunks_up_to_the_lead() {
        let mut held = Sound { id: 7, lead: LEAD, ..sound(0, CHUNK * 2) };
        // Short of the lead: the next chunk, from where the queue ends.
        assert!(matches!(audio_work(Some(&held), CHUNK), Some(Work::Audio { id: 7, at, len }) if at == CHUNK as i64 * 2 && len == CHUNK));
        // Close to the lead the request shrinks to what is left.
        held.want = 10 - (LEAD as i64 - CHUNK as i64 * 2);
        assert!(matches!(audio_work(Some(&held), CHUNK), Some(Work::Audio { len: 10, .. })));
        held.want -= 10;
        assert!(audio_work(Some(&held), CHUNK).is_none());
        assert!(audio_work(None, CHUNK).is_none());
    }

    #[test]
    fn sound_refills_from_half_the_lead_and_stops_at_the_lead() {
        let ahead = |frames: usize, filling: bool, urgent: bool| {
            let mut held = Sound { lead: LEAD, filling, ..sound(0, frames) };
            let work = sound_work(Some(&mut held), urgent).is_some();
            (work, held.filling)
        };
        // Below half the lead it starts filling; the pass that comes before video lookahead asks only when less than a chunk is queued.
        assert_eq!(ahead(LEAD / 2 - 1, false, false), (true, true));
        assert_eq!(ahead(LEAD / 2 - 1, false, true), (false, true));
        assert_eq!(ahead(CHUNK - 1, false, true), (true, true));
        // In between it carries on as it was: no refill when idle, more when filling.
        assert_eq!(ahead(LEAD - CHUNK, false, false), (false, false));
        assert_eq!(ahead(LEAD - CHUNK, true, false), (true, true));
        // At the lead it stops.
        assert_eq!(ahead(LEAD, true, false), (false, false));
    }

    #[test]
    fn a_request_continues_the_video_window_only_where_the_picture_is_decoded() {
        let (cache, key) = (FrameCache::new(1 << 20), key());
        // No window yet: decode from the asked time.
        let mut current = None;
        video_request(&mut current, &cache, key, 50, 150);
        assert_eq!(window(current), Some((50, 150, Some(50))));
        // The picture at the new time is not decoded: start over from it, inside the old window or not.
        let mut current = Some(VideoWindow { start: 0, end: 100, next: None });
        video_request(&mut current, &cache, key, 50, 150);
        assert_eq!(window(current), Some((50, 150, Some(50))));
        cache.insert(key, frame(0, 50));
        cache.insert(key, frame(50, 50));
        // Decoded, and the old window is done: carry on from where it ended.
        let mut current = Some(VideoWindow { start: 0, end: 100, next: None });
        video_request(&mut current, &cache, key, 50, 150);
        assert_eq!(window(current), Some((50, 150, Some(100))));
        // An unfinished window keeps its own next frame, if the new end still takes it.
        let mut current = Some(VideoWindow { start: 0, end: 100, next: Some(70) });
        video_request(&mut current, &cache, key, 50, 150);
        assert_eq!(window(current), Some((50, 150, Some(70))));
        video_request(&mut current, &cache, key, 50, 60);
        assert_eq!(window(current), Some((50, 60, None)));
        // A time outside the old window starts over even where it is decoded.
        let mut current = Some(VideoWindow { start: 0, end: 40, next: None });
        video_request(&mut current, &cache, key, 50, 150);
        assert_eq!(window(current), Some((50, 150, Some(50))));
        // Where the old window ended the next frame is decoded already: the one after it is next.
        cache.insert(key, frame(100, 60));
        let mut current = Some(VideoWindow { start: 0, end: 100, next: None });
        video_request(&mut current, &cache, key, 50, 170);
        assert_eq!(window(current), Some((50, 170, Some(160))));
    }

    #[test]
    fn a_worker_that_fails_or_panics_leaves_its_reason() {
        let shared = Shared::default();
        end_of(&shared, || Ok(()));
        assert_eq!(shared.lock().error, None);
        end_of(&shared, || Err("no such file".into()));
        assert_eq!(shared.lock().error.as_deref(), Some("no such file"));
        end_of(&shared, || panic!("decoder broke"));
        assert!(shared.lock().error.as_deref().is_some_and(|e| e.contains("decoder broke")));
        end_of(&shared, || panic!("{}", String::from("formatted break")));
        assert!(shared.lock().error.as_deref().is_some_and(|e| e.contains("formatted break")));
    }
}
