// SPDX-License-Identifier: GPL-3.0-only

//! The pull-model media reader on a generated clip with short groups of pictures and B-frames (`make test-media`
//! writes `gop.mp4`: 90 frames of a moving ball at 30 fps, a keyframe every 15, and a 440 Hz tone).

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    path::PathBuf,
    time::{Duration, Instant},
};

use vbash_engine::reader::{self, FrameCache, MediaReader, Prefetcher, DEFAULT_BUDGET};

mod common;

const SECOND: i64 = 1_000_000_000;

fn fixture() -> PathBuf {
    let path = common::media_dir().join("gop.mp4");
    assert!(path.exists(), "missing {}", path.display());
    path
}

#[test]
#[ignore = "needs gop.mp4 and GStreamer plugins"]
fn timeline_artwork_scales_video_without_changing_playback_and_reads_stereo_peaks() {
    let path = fixture();
    let mut artwork = reader::artwork::ArtworkCache::new();
    let times = [SECOND / 5, 6 * SECOND / 5];
    let range = SECOND / 5..2 * SECOND;
    let deadline = Instant::now() + Duration::from_secs(5);
    let (first, second, wave) = loop {
        artwork.request(&path, &times, range.clone());
        let wave = artwork.waveform(&path, range.clone(), 32);
        if let (Some(first), Some(second)) = (artwork.thumbnail(&path, times[0]), artwork.thumbnail(&path, times[1]))
            && wave.iter().all(Option::is_some) {
            break (first, second, wave);
        }
        assert!(Instant::now() < deadline, "timed out waiting for artwork: {:?}", artwork.info(&path));
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!((first.width, first.height, first.bgra.len()), (128, 72, 128 * 72 * 4));
    assert_ne!(first.bgra, second.bgra, "the moving ball changes position between thumbnails");
    assert!(wave.into_iter().all(|peak| matches!(peak, Some([lo, hi]) if lo < -0.1 && hi > 0.1)));
    let frame = open(&FrameCache::new(1 << 20)).frame_at(times[0]).unwrap();
    assert_eq!((frame.width, frame.height), (160, 90));
    let info = artwork.info(&path).unwrap();
    assert_eq!(info.video.map(|v| (v.width, v.height)), Some((160, 90)));
}

fn open(cache: &FrameCache) -> Box<dyn MediaReader> { reader::open(&fixture(), cache).unwrap() }

/// Each frame's pts, duration and pixel hash, decoding straight through from the start.
fn sequential() -> Vec<(i64, i64, u64)> {
    let mut reader = open(&FrameCache::new(DEFAULT_BUDGET));
    let mut frames = Vec::new();
    let mut at = 0;
    loop {
        let frame = reader.frame_at(at).unwrap();
        if frame.end() <= at { break; }
        let mut hasher = DefaultHasher::new();
        frame.rgba.hash(&mut hasher);
        frames.push((frame.pts, frame.duration, hasher.finish()));
        at = frame.end();
    }
    assert_eq!(reader.stats().seeks, 1, "a straight decode seeks only to start");
    frames
}

#[test]
#[ignore = "needs gop.mp4 and GStreamer plugins"]
fn random_access_matches_a_sequential_decode() {
    let frames = sequential();
    assert_eq!(frames.len(), 90);
    // Room for ten frames only, so jumping back has to seek and decode again.
    let mut reader = open(&FrameCache::new(10 * 160 * 90 * 4));
    let info = reader.info().clone();
    assert_eq!(info.video.map(|v| (v.width, v.height, v.frame_duration)), Some((160, 90, Some(SECOND / 30))));
    assert!(info.audio && info.duration.is_some_and(|d| d >= 3 * SECOND - SECOND / 30));
    // Every frame once, in an order that jumps back and forth across groups of pictures.
    let started = Instant::now();
    for k in (0..frames.len()).map(|k| k * 37 % frames.len()) {
        let (pts, duration, hash) = frames[k];
        let frame = reader.frame_at(pts + duration / 2).unwrap();
        let mut hasher = DefaultHasher::new();
        frame.rgba.hash(&mut hasher);
        assert_eq!((frame.pts, hasher.finish()), (pts, hash), "frame {k}");
    }
    let stats = reader.stats();
    println!("random access: {:.2} ms a frame, {stats:?}", started.elapsed().as_secs_f64() * 1000.0 / frames.len() as f64);
    assert!(stats.seeks > 1 && stats.seeks < frames.len() as u64, "{stats:?}");
}

#[test]
#[ignore = "needs gop.mp4 and GStreamer plugins"]
fn stepping_back_inside_a_group_of_pictures_is_a_cache_hit() {
    let mut reader = open(&FrameCache::new(DEFAULT_BUDGET));
    let frame = |k: i64| k * SECOND / 30 + SECOND / 60;
    // Frame 20 decodes from the keyframe at 15; 18 was decoded on the way.
    assert_eq!(reader.frame_at(frame(20)).unwrap().pts / (SECOND / 30), 20);
    let before = reader.stats();
    assert_eq!(reader.frame_at(frame(18)).unwrap().pts / (SECOND / 30), 18);
    let after = reader.stats();
    assert_eq!((after.seeks, after.decoded, after.hits), (before.seeks, before.decoded, before.hits + 1));
    // Stepping on continues the decoder.
    reader.frame_at(frame(21)).unwrap();
    assert_eq!((reader.stats().seeks, reader.stats().decoded), (after.seeks, after.decoded + 1));
}

#[test]
#[ignore = "needs gop.mp4 and GStreamer plugins"]
fn past_the_end_shows_the_last_frame_and_is_silent() {
    let frames = sequential();
    let mut reader = open(&FrameCache::new(DEFAULT_BUDGET));
    let last = reader.frame_at(10 * SECOND).unwrap();
    assert_eq!(last.pts, frames.last().unwrap().0);
    let mut sound = vec![[1.0; 2]; 4800];
    reader.audio(10 * SECOND, &mut sound).unwrap();
    assert!(sound.iter().all(|s| *s == [0.0; 2]));
}

#[test]
#[ignore = "needs gop.mp4 and GStreamer plugins"]
fn contiguous_sound_reads_match_one_long_read() {
    let rms = |s: &[[f32; 2]]| (s.iter().map(|[l, _]| l * l).sum::<f32>() / s.len() as f32).sqrt();
    let mut whole = vec![[0.0; 2]; 48_000];
    let mut reader = open(&FrameCache::new(DEFAULT_BUDGET));
    reader.audio(SECOND / 2, &mut whole).unwrap();
    assert!(rms(&whole) > 0.1, "the tone is there");
    let mut pieces = vec![[0.0; 2]; 48_000];
    let mut reader = open(&FrameCache::new(DEFAULT_BUDGET));
    for (k, chunk) in pieces.chunks_mut(4_800).enumerate() {
        reader.audio(SECOND / 2 + k as i64 * SECOND / 10, chunk).unwrap();
    }
    assert_eq!(reader.stats().seeks, 1, "only the first read seeks");
    // Two decodes of the same file, each after its own seek, can start a few samples apart: the reader takes buffer
    // times within its 1 ms jitter (48 samples) as they come, and the resampler starts from a slightly different
    // phase. That offset is the same all the way through. A sample dropped or inserted where one read ends and the
    // next begins moves the pieces a whole sample against the long read from there on. So measure the offset over
    // each read on its own, to a fraction of a sample, and require one offset throughout.
    const READ: usize = 4_800;
    const JITTER: usize = 48;
    let lags: Vec<(f32, f32)> = (0..whole.len() / READ).map(|k| lag(&whole, &pieces, k * READ..(k + 1) * READ, JITTER)).collect();
    let offsets = lags.iter().map(|(lag, _)| *lag);
    let spread = offsets.clone().fold(f32::MIN, f32::max) - offsets.fold(f32::MAX, f32::min);
    assert!(spread < 0.5, "the pieces drift against the long read; (lag in samples, difference) per read: {lags:?}");
    // Lined up, the two are the same tone: what is left is the phase within a sample and coding noise.
    assert!(lags.iter().all(|(_, residual)| *residual < 0.03), "the pieces differ from the long read: {lags:?}");
    // Past the few samples the resampler rings after a seek, the pieces have no click.
    const SETTLE: usize = 16;
    let step = pieces[SETTLE..].windows(2).map(|w| (w[1][0] - w[0][0]).abs()).fold(0.0, f32::max);
    assert!(step < 0.04, "a jump of {step} between samples");
}

/// How many samples `b` runs behind `a` over `range`, within `±max_lag`, and the RMS difference left at the nearest
/// whole lag. The lag is the one with the least squared difference, refined between samples by the parabola through
/// it and its neighbours.
fn lag(a: &[[f32; 2]], b: &[[f32; 2]], range: std::ops::Range<usize>, max_lag: usize) -> (f32, f32) {
    let inner = range.start.max(max_lag)..range.end.min(a.len().min(b.len()) - max_lag);
    let error = |lag: isize| inner.clone().map(|i| {
        let (x, y) = (a[i], b[(i as isize + lag) as usize]);
        (x[0] - y[0]).powi(2) + (x[1] - y[1]).powi(2)
    }).sum::<f32>();
    let max = max_lag as isize;
    let errors: Vec<f32> = (-max..=max).map(error).collect();
    let k = (0..errors.len()).min_by(|&x, &y| errors[x].total_cmp(&errors[y])).expect("a lag");
    let fine = if k == 0 || k == errors.len() - 1 { 0.0 } else {
        let (before, at, after) = (errors[k - 1], errors[k], errors[k + 1]);
        let curve = before - 2.0 * at + after;
        if curve > 0.0 { 0.5 * (before - after) / curve } else { 0.0 }
    };
    ((k as isize - max) as f32 + fine, (errors[k] / inner.len() as f32).sqrt())
}

#[test]
#[ignore = "needs gop.mp4 and GStreamer plugins"]
fn the_prefetcher_fills_its_window_without_blocking() {
    let cache = FrameCache::new(DEFAULT_BUDGET);
    let prefetcher = Prefetcher::spawn(&fixture(), &cache).unwrap();
    let asked = Instant::now();
    prefetcher.want(SECOND, SECOND / 2);
    let cached = prefetcher.frame(SECOND);
    let blocked = asked.elapsed();
    // Opening and decoding belong to the reader thread: asking for frames returns at once, cached or not.
    assert!(blocked < Duration::from_millis(50), "want and frame took {blocked:?} ({})", if cached.is_some() { "cached" } else { "not cached" });
    let deadline = Instant::now() + Duration::from_secs(5);
    while prefetcher.frame(SECOND).is_none() || prefetcher.frame(SECOND + SECOND * 4 / 10).is_none() {
        assert!(Instant::now() < deadline, "window not filled: {:?}", prefetcher.error());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(prefetcher.info().is_some_and(|info| info.video.is_some()));
    // Nothing far ahead was decoded.
    assert!(prefetcher.frame(SECOND * 5 / 2).is_none());

    prefetcher.want(10 * SECOND, 0);
    let deadline = Instant::now() + Duration::from_secs(5);
    let last = loop {
        if let Some(frame) = prefetcher.frame(10 * SECOND) { break frame; }
        assert!(Instant::now() < deadline, "last frame not ready: {:?}", prefetcher.error());
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(last.pts, sequential().last().unwrap().0);
}

#[test]
#[ignore = "needs gop.mp4 and GStreamer plugins"]
fn priming_a_loop_in_keeps_sound_on_both_sides_of_the_jump() {
    let reader = Prefetcher::spawn(&fixture(), &FrameCache::new(DEFAULT_BUDGET)).unwrap();
    let (from, to) = (SECOND * 2, SECOND / 4);
    reader.want_audio_span(from, SECOND);
    reader.prime_audio(to);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut fast = [[0.0; 2]; 256];
    while !reader.audio_ready(from) || !reader.audio_ready(to)
        || !reader.audio(from + SECOND * 9 / 10, &mut fast)
        || !reader.audio(to + SECOND * 7 / 10, &mut fast)
    {
        assert!(Instant::now() < deadline, "sound not ready: {:?}", reader.error());
        std::thread::sleep(Duration::from_millis(2));
    }
    let mut tail = [[0.0; 2]; 256];
    let mut head = [[0.0; 2]; 256];
    assert!(reader.audio(from, &mut tail));
    assert!(reader.audio(to, &mut head));
    assert!(head.iter().any(|[l, _]| l.abs() > 0.1));
    assert!(tail.iter().any(|[l, _]| l.abs() > 0.1));

    reader.want_audio(to);
    let mut after_jump = [[0.0; 2]; 256];
    assert!(reader.audio(to, &mut after_jump));
    assert_eq!(after_jump, head, "the jump uses the same buffered samples");
    assert!(reader.audio(from, &mut after_jump));
    assert_eq!(after_jump, tail, "the old window is still available to finish mixing the wrap");
}
