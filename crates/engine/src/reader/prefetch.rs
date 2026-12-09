// SPDX-License-Identifier: GPL-3.0-only

//! A reader on its own thread, filling the frame cache from a wanted time to a window ahead of it, so the render
//! loop only ever looks frames up.

use std::{
    path::Path,
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread::JoinHandle,
};

use super::{FrameCache, MediaInfo, SourceKey, VideoFrame};

#[derive(Default)]
struct State {
    /// The newest request: a time and how far past it to decode.
    want: Option<(i64, i64)>,
    stop: bool,
    info: Option<MediaInfo>,
    error: Option<String>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> { self.state.lock().unwrap_or_else(|e| e.into_inner()) }
}

/// Opens a file on a worker thread and decodes what [`Prefetcher::want`] asks for into the cache.
pub struct Prefetcher {
    shared: Arc<Shared>,
    cache: FrameCache,
    key: SourceKey,
    worker: Option<JoinHandle<()>>,
}

impl Prefetcher {
    /// Starts the worker; the file opens there, so this does not wait for it.
    pub fn spawn(path: &Path, cache: &FrameCache) -> Result<Self, String> {
        let key = SourceKey::of(path)?;
        let shared = Arc::new(Shared::default());
        let (path, worker_cache, worker_shared) = (path.to_owned(), cache.clone(), shared.clone());
        let worker = std::thread::Builder::new().name("vbash-reader".into())
            .spawn(move || run(&path, &worker_cache, &worker_shared))
            .map_err(|e| e.to_string())?;
        Ok(Self { shared, cache: cache.clone(), key, worker: Some(worker) })
    }

    /// Decode the frame at `at` and on to `at + ahead`; replaces any earlier request not yet done.
    pub fn want(&self, at: i64, ahead: i64) {
        self.shared.lock().want = Some((at, ahead.max(0)));
        self.shared.wake.notify_one();
    }

    /// The frame shown at `at`, if it is decoded; never waits.
    pub fn frame(&self, at: i64) -> Option<Arc<VideoFrame>> { self.cache.covering(self.key, at) }

    /// What the file holds, once it opened.
    pub fn info(&self) -> Option<MediaInfo> { self.shared.lock().info.clone() }

    /// Why the file could not be opened or read.
    pub fn error(&self) -> Option<String> { self.shared.lock().error.clone() }
}

impl Drop for Prefetcher {
    fn drop(&mut self) {
        self.shared.lock().stop = true;
        self.shared.wake.notify_one();
        if let Some(worker) = self.worker.take() { let _ = worker.join(); }
    }
}

fn run(path: &Path, cache: &FrameCache, shared: &Shared) {
    let mut reader = match super::open(path, cache) {
        Ok(reader) => reader,
        Err(error) => {
            shared.lock().error = Some(error);
            return;
        }
    };
    shared.lock().info = Some(reader.info().clone());
    loop {
        let (at, ahead) = {
            let mut state = shared.lock();
            loop {
                if state.stop { return; }
                if let Some(want) = state.want.take() { break want; }
                state = shared.wake.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };
        let end = at.saturating_add(ahead);
        let mut next = at;
        loop {
            let frame = match reader.frame_at(next) {
                Ok(frame) => frame,
                Err(error) => {
                    shared.lock().error = Some(error);
                    break;
                }
            };
            // The window is filled, or the picture ended (the same last frame again).
            if frame.end() > end || frame.end() <= next { break; }
            next = frame.end();
            let state = shared.lock();
            if state.stop || state.want.is_some() { break; }
        }
    }
}
