// SPDX-License-Identifier: GPL-3.0-only

//! A reader on its own thread. The render loop asks for upcoming video and sound, and only reads data already decoded.

use std::{
    collections::VecDeque,
    path::Path,
    sync::{Arc, Condvar, Mutex, MutexGuard},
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

#[derive(Default)]
struct State {
    want: Option<(i64, i64)>,
    prime_video: Option<i64>,
    stop: bool,
    key: Option<SourceKey>,
    info: Option<MediaInfo>,
    error: Option<String>,
    /// Nearest picture for a request just outside the available video timestamps.
    edge: Option<(i64, Arc<VideoFrame>)>,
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
            .spawn(move || {
                if let Err(error) = run(&path, &worker_cache, &worker_shared) {
                    worker_shared.lock().error = Some(error);
                }
            }).map_err(|e| e.to_string())?;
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
        let state = self.shared.lock();
        let key = state.key?;
        let edge = state.edge.as_ref().filter(|(asked, _)| *asked == at).map(|(_, frame)| frame.clone());
        drop(state);
        self.cache.covering(key, at).or(edge)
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
}

impl Drop for Prefetcher {
    fn drop(&mut self) {
        self.shared.lock().stop = true;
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
    if shared.lock().stop { return Ok(()); }
    let mut reader = super::open_key(path, cache, key)?;
    let info = reader.info().clone();
    {
        let mut state = shared.lock();
        state.key = Some(key);
        state.info = Some(info.clone());
    }
    let mut video: Option<VideoWindow> = None;
    let mut prime_video = None;
    let mut samples = Vec::new();
    loop {
        let work = {
            let mut state = shared.lock();
            loop {
                if state.stop { return Ok(()); }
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
                if info.audio && let Some(work) = sound_work(state.sound.as_mut(), true) { break work; }
                if let Some(at) = video.and_then(|v| v.next) { break Work::Video { at, prime: false }; }
                if info.audio && let Some(work) = sound_work(state.sound.as_mut(), false)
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
                if !prime && at == window.start && !frame.shows(at) { shared.lock().edge = Some((at, frame.clone())); }
                let end = frame.end();
                window.next = (end > at && end <= window.end).then_some(end);
            }
            Work::Audio { id, at, len } => {
                samples.resize(len, [0.0; 2]);
                let ns = (i128::from(at) * 1_000_000_000 / i128::from(RATE)) as i64;
                reader.audio(ns, &mut samples)?;
                let mut state = shared.lock();
                let State { sound, prime, .. } = &mut *state;
                if let Some(target) = [sound, prime].into_iter().flatten().find(|s| s.id == id) {
                    target.frames.extend(samples.iter().copied());
                }
            }
        }
    }
}
