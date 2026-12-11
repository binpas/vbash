// SPDX-License-Identifier: GPL-3.0-only

//! Decoded frames shared by every reader, within a byte budget; the least recently used go first.

use std::{
    collections::{hash_map::DefaultHasher, BTreeMap, HashMap},
    hash::{Hash, Hasher},
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
};

use super::VideoFrame;

/// A file as it is now: its path, length and modification time, so a file saved again is a new source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SourceKey(u64);

impl SourceKey {
    pub fn of(path: &Path) -> Result<Self, String> {
        let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut hasher = DefaultHasher::new();
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned()).hash(&mut hasher);
        meta.len().hash(&mut hasher);
        meta.modified().ok().hash(&mut hasher);
        Ok(Self(hasher.finish()))
    }
}

/// The cache's budget unless the caller picks one: about 129 frames of 1080p.
pub const DEFAULT_BUDGET: usize = 1 << 30;

/// Decoded frames by source and time. Clones share one cache.
#[derive(Clone)]
pub struct FrameCache(Arc<Mutex<Inner>>);

struct Inner {
    budget: usize,
    bytes: usize,
    /// Counts uses, to find the least recently used frame.
    tick: u64,
    frames: HashMap<SourceKey, BTreeMap<i64, Slot>>,
}

struct Slot {
    frame: Arc<VideoFrame>,
    used: u64,
}

impl FrameCache {
    pub fn new(budget: usize) -> Self {
        Self(Arc::new(Mutex::new(Inner { budget, bytes: 0, tick: 0, frames: HashMap::new() })))
    }

    fn lock(&self) -> MutexGuard<'_, Inner> { self.0.lock().unwrap_or_else(|e| e.into_inner()) }

    /// Keeps `frame` of `key`, replacing one at the same time, and makes room within the budget.
    pub fn insert(&self, key: SourceKey, frame: Arc<VideoFrame>) {
        let mut inner = self.lock();
        inner.tick += 1;
        let (pts, bytes, used) = (frame.pts, frame.rgba.len(), inner.tick);
        let old = inner.frames.entry(key).or_default().insert(pts, Slot { frame, used });
        inner.bytes += bytes;
        if let Some(old) = &old { inner.bytes -= old.frame.rgba.len(); }
        let evicted = inner.evict((key, pts));
        // Freed after the lock goes: dropping an eighth of the budget takes long enough to stall every lookup.
        drop(inner);
        drop((old, evicted));
    }

    /// The frame of `key` shown at `at`, if the cache has it.
    pub fn covering(&self, key: SourceKey, at: i64) -> Option<Arc<VideoFrame>> {
        let mut inner = self.lock();
        inner.tick += 1;
        let tick = inner.tick;
        let (_, slot) = inner.frames.get_mut(&key)?.range_mut(..=at).next_back()?;
        if !slot.frame.shows(at) { return None; }
        slot.used = tick;
        Some(slot.frame.clone())
    }

    /// Bytes of pixels held.
    pub fn bytes(&self) -> usize { self.lock().bytes }

    /// Frames held.
    pub fn count(&self) -> usize { self.lock().frames.values().map(BTreeMap::len).sum() }
}

impl Inner {
    /// Over budget, takes out the least recently used frames down to 7/8 of it, so a full cache does not sort on
    /// every insert, and hands them back to be dropped outside the lock. `keep` (the frame just inserted) stays.
    fn evict(&mut self, keep: (SourceKey, i64)) -> Vec<Slot> {
        if self.bytes <= self.budget { return Vec::new(); }
        let mut slots: Vec<(u64, SourceKey, i64)> = self.frames.iter()
            .flat_map(|(key, frames)| frames.iter().map(move |(pts, slot)| (slot.used, *key, *pts)))
            .filter(|(_, key, pts)| (*key, *pts) != keep)
            .collect();
        slots.sort_unstable_by_key(|(used, _, _)| *used);
        let target = self.budget / 8 * 7;
        let mut evicted = Vec::new();
        for (_, key, pts) in slots {
            if self.bytes <= target { break; }
            let Some(frames) = self.frames.get_mut(&key) else { continue };
            if let Some(slot) = frames.remove(&pts) {
                self.bytes -= slot.frame.rgba.len();
                evicted.push(slot);
            }
            if frames.is_empty() { self.frames.remove(&key); }
        }
        evicted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(pts: i64, bytes: usize) -> Arc<VideoFrame> {
        Arc::new(VideoFrame { pts, duration: 10, width: 1, height: 1, rgba: vec![0; bytes] })
    }

    #[test]
    fn covering_finds_the_frame_shown_at_a_time() {
        let cache = FrameCache::new(1000);
        let (a, b) = (SourceKey(1), SourceKey(2));
        cache.insert(a, frame(0, 4));
        cache.insert(a, frame(10, 4));
        cache.insert(a, frame(30, 4));
        assert_eq!(cache.covering(a, 15).map(|f| f.pts), Some(10));
        assert_eq!(cache.covering(a, 10).map(|f| f.pts), Some(10));
        // A gap between frames, before the first, and another source's frames are misses.
        assert_eq!(cache.covering(a, 25), None);
        assert_eq!(cache.covering(a, -1), None);
        assert_eq!(cache.covering(b, 15), None);
        cache.insert(a, frame(10, 8));
        assert_eq!((cache.count(), cache.bytes()), (3, 16));
    }

    #[test]
    fn a_full_cache_drops_the_least_recently_used_frames() {
        let cache = FrameCache::new(40);
        let key = SourceKey(1);
        for k in 0..4 { cache.insert(key, frame(k * 10, 10)); }
        // Frame 0 was used last, so 10 and 20 go to make room for 40, down to 7/8 of the budget.
        assert!(cache.covering(key, 0).is_some());
        cache.insert(key, frame(40, 10));
        let held: Vec<i64> = (0..5).filter_map(|k| cache.covering(key, k * 10).map(|f| f.pts)).collect();
        assert_eq!(held, [0, 30, 40]);
        assert_eq!(cache.bytes(), 30);
        // A frame bigger than the whole budget is still kept until the next insert.
        cache.insert(key, frame(50, 100));
        assert!(cache.covering(key, 50).is_some());
    }
}
