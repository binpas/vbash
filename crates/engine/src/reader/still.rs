// SPDX-License-Identifier: GPL-3.0-only

//! A still image as media: the same picture at every time, and no sound.

use std::{path::Path, sync::Arc};

use super::{FrameCache, MediaInfo, MediaReader, SourceKey, VideoFrame, VideoInfo};

pub(super) struct StillReader {
    info: MediaInfo,
    frame: Arc<VideoFrame>,
    cache: FrameCache,
    key: SourceKey,
}

impl StillReader {
    pub(super) fn open(path: &Path, cache: FrameCache, key: SourceKey) -> Result<Self, String> {
        Self::open_size(path, cache, key, false)
    }

    pub(super) fn open_size(path: &Path, cache: FrameCache, key: SourceKey, scaled: bool) -> Result<Self, String> {
        let image = image::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let (original_width, original_height) = (image.width(), image.height());
        let (width, height) = if scaled { super::artwork::thumbnail_size(original_width, original_height) }
            else { (original_width, original_height) };
        let image = if (width, height) != (original_width, original_height) {
            image.thumbnail_exact(width, height)
        } else { image };
        let frame = Arc::new(VideoFrame { pts: 0, duration: i64::MAX, width, height, rgba: image.into_rgba8().into_raw() });
        let video = Some(VideoInfo { width: original_width, height: original_height, frame_duration: None });
        let info = MediaInfo { duration: None, video, audio: false };
        cache.insert(key, frame.clone());
        Ok(Self { info, frame, cache, key })
    }
}

impl MediaReader for StillReader {
    fn info(&self) -> &MediaInfo { &self.info }

    fn frame_at(&mut self, _: i64) -> Result<Arc<VideoFrame>, String> {
        // Back into the cache if it was dropped, for a Prefetcher's lookups.
        if self.cache.covering(self.key, 0).is_none() { self.cache.insert(self.key, self.frame.clone()); }
        Ok(self.frame.clone())
    }

    fn audio(&mut self, _: i64, out: &mut [[f32; 2]]) -> Result<(), String> {
        out.fill([0.0; 2]);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_still_shows_its_picture_at_every_time_and_is_silent() {
        let dir = std::env::temp_dir().join(format!("vbash-still-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("red.png");
        image::RgbaImage::from_pixel(3, 2, image::Rgba([255, 0, 0, 255])).save(&path).unwrap();
        let cache = FrameCache::new(1 << 20);
        let mut reader = crate::reader::open(&path, &cache).unwrap();
        let key = SourceKey::of(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(reader.info().video.map(|v| (v.width, v.height)), Some((3, 2)));
        for at in [0, 5_000_000_000, i64::MAX - 1] {
            let frame = reader.frame_at(at).unwrap();
            assert_eq!((frame.width, &frame.rgba[..4]), (3, &[255, 0, 0, 255][..]));
        }
        assert!(cache.covering(key, 1_000_000_000).is_some());
        let mut sound = [[1.0; 2]; 8];
        reader.audio(0, &mut sound).unwrap();
        assert_eq!(sound, [[0.0; 2]; 8]);
    }
}
