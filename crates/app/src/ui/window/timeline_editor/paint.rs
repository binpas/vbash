// SPDX-License-Identifier: GPL-3.0-only

//! Draw only the visible ruler, lanes and artwork. The engine reader owns decoding and file IO.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use gpui_kit::{App, Bounds, ContentMask, Hsla, Pixels, Point, RenderImage, SharedString, TextAlign, Window, fill, point, px, size};
use gpui_kit::component::ActiveTheme;
use vbash_engine::reader::{self, artwork::{ArtworkCache, Thumbnail}};

use crate::ui::{images::convert, palette};
use super::{Area, CLIP_INSET, Clip, ClipDrag, ClipId, Document, EPS, Ghost, LANES, MediaInfo, MediaState, SourceTime,
    STILL_LENGTH, TrimEdge, View, extent, fitted_view, nanos, seconds, value, viewport::{beat_seconds, ticks}};

const MIN_CLIP_PIXELS: f64 = 3.0;
const MAX_THUMBS: usize = 48;
const TILE_WIDTH: f64 = 58.0;
const LANE_LABELS: [&str; LANES] = ["Lane 1", "Lane 2", "Lane 3", "Lane 4"];

type Wave = Rc<Vec<Option<[f32; 2]>>>;

struct MemoWave {
    range: Range<i64>,
    bins: usize,
    generation: u64,
    wave: Wave,
}

struct Image {
    thumb: Weak<Thumbnail>,
    image: Arc<RenderImage>,
}

pub(super) struct Artwork {
    cache: ArtworkCache,
    /// Metadata lives with placements, even if artwork for offscreen sources is evicted.
    info: HashMap<PathBuf, MediaInfo>,
    images: HashMap<*const Thumbnail, Image>,
    waves: HashMap<PathBuf, Vec<MemoWave>>,
    next_probe: Option<Instant>,
    probe_cursor: usize,
    generation: u64,
}

impl Artwork {
    pub(super) fn new() -> Self {
        Self { cache: ArtworkCache::new(), info: HashMap::new(), images: HashMap::new(), waves: HashMap::new(),
            next_probe: None, probe_cursor: 0, generation: 0 }
    }

    pub(super) fn document_changed(&mut self, doc: &Document) {
        let keep: HashSet<&Path> = doc.sources.iter().flatten().map(|source| source.path.as_path()).collect();
        self.info.retain(|path, _| keep.contains(path.as_path()));
        self.waves.retain(|path, _| keep.contains(path.as_path()));
        self.probe_cursor = 0;
        self.next_probe = None;
    }

    pub(super) fn info(&self, path: &Path) -> Option<MediaInfo> {
        self.cache.info(path).or_else(|| self.info.get(path).cloned())
    }

    pub(super) fn duration(&self, path: &Path) -> Option<f64> {
        self.info(path)?.duration.filter(|&ns| ns > 0).map(seconds)
    }

    fn begin(&mut self, doc: &Document, window: &mut Window) {
        self.generation = self.cache.generation();
        self.images.retain(|_, image| {
            if image.thumb.strong_count() > 0 { return true; }
            let _ = window.drop_image(image.image.clone());
            false
        });
        if self.next_probe.is_some_and(|next| Instant::now() < next) { return; }
        self.next_probe = Some(Instant::now() + Duration::from_millis(160));
        let count = doc.sources.iter().map(Vec::len).sum::<usize>();
        if count == 0 { return; }
        // Probe one offscreen placement at a time; decoding slots primarily serve visible artwork.
        let sources = || doc.sources.iter().flatten();
        let cursor = self.probe_cursor % count;
        for (n, source) in sources().skip(cursor).chain(sources().take(cursor)).enumerate() {
            if self.cache.info(&source.path).is_some() || self.info.contains_key(&source.path) { continue; }
            self.cache.request(&source.path, &[], 0..0);
            self.probe_cursor = (cursor + n + 1) % count;
            break;
        }
        for source in sources() {
            if let Some(info) = self.cache.info(&source.path) {
                if let Some(known) = self.info.get_mut(&source.path) { *known = info; }
                else { self.info.insert(source.path.clone(), info); }
            }
        }
    }

    fn image(&mut self, path: &Path, at: i64) -> Option<Arc<RenderImage>> {
        let thumb = self.cache.thumbnail(path, at)?;
        let key = Arc::as_ptr(&thumb);
        if let Some(image) = self.images.get(&key).filter(|image| image.thumb.strong_count() > 0) {
            return Some(image.image.clone());
        }
        let bitmap = image::RgbaImage::from_raw(thumb.width, thumb.height, thumb.bgra.clone())?;
        let image = convert(bitmap);
        self.images.insert(key, Image { thumb: Arc::downgrade(&thumb), image: image.clone() });
        Some(image)
    }

    fn waveform(&mut self, path: &Path, range: Range<i64>, bins: usize) -> Wave {
        let memo = self.waves.get_mut(path);
        if let Some(memo) = memo.as_ref()
            && let Some(hit) = memo.iter().find(|hit| hit.range == range && hit.bins == bins && hit.generation == self.generation)
        {
            return hit.wave.clone();
        }
        let wave = Rc::new(self.cache.waveform(path, range.clone(), bins));
        let entry = MemoWave { range, bins, generation: self.generation, wave: wave.clone() };
        if let Some(memo) = memo {
            if memo.len() >= 8 { memo.remove(0); }
            memo.push(entry);
        } else { self.waves.insert(path.to_owned(), vec![entry]); }
        wave
    }
}

pub(super) struct Scene {
    pub doc: Rc<Document>,
    pub bpm: f32,
    pub bars: bool,
    pub view: View,
    pub state: Option<MediaState>,
    pub head: f64,
    pub lane: usize,
    pub selected: Option<ClipId>,
    pub ghost: Option<Ghost>,
    pub insert_at: Option<f64>,
    pub rack: bool,
    pub fit_all: bool,
}

impl Scene {
    pub fn extent(&self, area: Area, art: &Artwork) -> f64 {
        let duration = self.state.and_then(|state| state.duration).unwrap_or(0.0);
        extent(self.doc.extent(self.bpm, art).max(duration), self.head, area.width(), self.rack)
    }

    pub fn clip_at(&self, area: Area, view: View, p: Point<Pixels>, art: &Artwork) -> Option<(ClipId, f64, Option<f64>, ClipDrag)> {
        let lane = area.lane(p)?;
        let x = area.x(p);
        let below_top = p.y - area.lane_top(lane);
        if !(0.0..area.width()).contains(&x) || below_top < px(CLIP_INSET) || below_top > px(area.lane_height() - CLIP_INSET) {
            return None;
        }
        self.doc.clips(lane).iter().enumerate().rev().find_map(|(index, clip)| {
            let id = ClipId { lane, index };
            let start = clip.start_at(self.bpm);
            let end = self.doc.end(id, clip, self.bpm, art);
            let left = view.x(start);
            let right = view.x(end.unwrap_or(start + STILL_LENGTH)).max(left + MIN_CLIP_PIXELS);
            if !(left..right).contains(&x) { return None; }
            let edge = ((right - left) / 4.0).min(7.0);
            let mode = if x < left + edge { ClipDrag::Trim(TrimEdge::In) }
                else if x >= right - edge { ClipDrag::Trim(TrimEdge::Out) } else { ClipDrag::Move };
            Some((id, start, end, mode))
        })
    }

    pub fn paint(&self, area: Area, focused: bool, art: &mut Artwork, window: &mut Window, cx: &mut App) -> (View, f64) {
        art.begin(&self.doc, window);
        let extent = self.extent(area, art);
        let view = fitted_view(self.view, area.width(), extent, self.fit_all);
        let colors = Colors::new(cx);
        let coords = Coordinates { area, view };
        let mut p = Painter { window, cx, colors };
        p.rect(area.0, colors.background);
        for (lane, label) in LANE_LABELS.into_iter().enumerate() {
            let y = area.lane_top(lane);
            let tint = palette::pad(lane);
            let active = lane == self.lane;
            let fill = if active { tint.opacity(if focused { 0.10 } else { 0.06 }) }
                else { colors.foreground.opacity(if lane % 2 == 0 { 0.026 } else { 0.045 }) };
            p.rect(rect(area.0.left(), y, area.0.size.width, px(area.lane_height())), fill);
            if active { p.rect(rect(area.0.left(), y, px(2.0), px(area.lane_height())), tint); }
            p.rect(rect(area.0.left(), y, area.0.size.width, px(1.0)), colors.border);
            p.text(point(area.0.left() + px(8.0), y + px(area.lane_height() / 2.0 - 7.0)), label.into(), colors.muted);
        }
        p.rect(rect(area.left() - px(1.0), area.0.top(), px(1.0), area.0.size.height), colors.border);
        p.paint_ruler(coords, self.bpm, self.bars);
        let track = coords.track();
        for (id, clip) in self.doc.iter() {
            let source = self.doc.source(id);
            let start = clip.start_at(self.bpm);
            let end = self.doc.end(id, clip, self.bpm, art);
            let bounds = coords.clip_bounds(id.lane, start, end);
            let visible = bounds.intersect(&track);
            if !positive(visible) { continue; }
            let style = if self.ghost.is_some_and(|ghost| ghost.id == id) { ClipStyle::Original }
                else if self.selected == Some(id) { ClipStyle::Selected } else { ClipStyle::Normal };
            p.clip(visible, bounds, &source.name, id.lane, end.is_none(), style);
            if !matches!(style, ClipStyle::Original) {
                p.artwork(art, coords, clip, &source.path, start, bounds, visible);
            }
        }
        if let Some(ghost) = self.ghost {
            let bounds = coords.clip_bounds(ghost.lane, ghost.start, ghost.end);
            let visible = bounds.intersect(&track);
            if positive(visible) {
                let style = if ghost.valid { ClipStyle::Ghost } else { ClipStyle::Blocked };
                p.clip(visible, bounds, &self.doc.source(ghost.id).name, ghost.lane, ghost.end.is_none(), style);
            }
        }
        if let Some(time) = self.insert_at.filter(|_| self.selected.is_none()) {
            let x = coords.at(time);
            let top = area.lane_top(self.lane) + px(CLIP_INSET);
            if x >= track.left() && x < track.right() {
                let tint = palette::pad(self.lane);
                p.rect(rect(x, top, px(1.0), px(area.lane_height() - CLIP_INSET * 2.0)), tint.opacity(0.55));
                p.rect(rect(x - px(2.0), top, px(5.0), px(2.0)), tint);
            }
        }
        if let Some(guide) = self.ghost.and_then(|ghost| ghost.guide) {
            let x = coords.at(guide);
            if x >= track.left() && x <= track.right() {
                p.rect(rect(x - px(1.0), track.top(), px(2.0), track.size.height), colors.foreground);
            }
        }
        if let Some(state) = self.state {
            for (lane, at) in state.lane_positions.into_iter().enumerate() {
                let Some(at) = at else { continue };
                let x = coords.at(at);
                if (x - coords.at(self.head)).abs() <= px(3.0) || x < track.left() || x >= track.right() { continue; }
                let y = area.lane_top(lane);
                let tint = palette::pad(lane);
                p.rect(rect(x, y, px(2.0), px(area.lane_height())), tint);
                p.rect(rect((x - px(2.0)).max(track.left()), y, px(6.0), px(3.0)), tint);
            }
            for (at, label) in [(Some(state.loop_start), "IN"), (state.loop_end, "OUT")] {
                let Some(at) = at else { continue };
                let x = coords.at(at);
                if x < track.left() || x >= track.right() { continue; }
                p.rect(rect(x, area.0.top() + px(17.0), px(1.0), area.nav_y() - area.0.top() - px(17.0)), colors.primary.opacity(0.53));
                if x + px(28.0) < track.right() {
                    p.text(point(x + px(4.0), area.0.top() + px(12.0)), label.into(), colors.primary);
                }
            }
            let x = coords.at(self.head);
            if x >= track.left() && x <= track.right() {
                p.rect(rect(x - px(0.5), area.0.top(), px(1.5), area.nav_y() - area.0.top()), colors.playhead);
                p.rect(rect((x - px(4.0)).max(track.left()), area.0.top(), px(9.0), px(7.0)), colors.playhead);
            }
        }
        p.navigation(coords, extent, self.head, self.state.is_some());
        (view, extent)
    }
}

#[derive(Clone, Copy)]
struct Coordinates { area: Area, view: View }

impl Coordinates {
    fn at(self, time: f64) -> Pixels { self.area.left() + px(self.view.x(time) as f32) }
    fn track(self) -> Bounds<Pixels> {
        Bounds::from_corners(point(self.area.left(), self.area.0.top()), point(self.area.0.right(), self.area.nav_y()))
    }
    fn clip_bounds(self, lane: usize, start: f64, end: Option<f64>) -> Bounds<Pixels> {
        let left = self.at(start);
        let right = self.at(end.unwrap_or(start + STILL_LENGTH)).max(left + px(MIN_CLIP_PIXELS as f32));
        rect(left, self.area.lane_top(lane) + px(CLIP_INSET), right - left, px(self.area.lane_height() - CLIP_INSET * 2.0))
    }
}

#[derive(Clone, Copy)]
struct Colors { background: Hsla, foreground: Hsla, muted: Hsla, border: Hsla, primary: Hsla, playhead: Hsla, danger: Hsla }

impl Colors {
    fn new(cx: &App) -> Self {
        let theme = cx.theme();
        Self { background: theme.background, foreground: theme.foreground, muted: theme.muted_foreground,
            border: theme.border, primary: theme.primary, playhead: palette::orange(theme), danger: theme.danger }
    }
}

#[derive(Clone, Copy)]
enum ClipStyle { Normal, Selected, Original, Ghost, Blocked }

struct Painter<'a> { window: &'a mut Window, cx: &'a mut App, colors: Colors }

impl Painter<'_> {
    fn rect(&mut self, bounds: Bounds<Pixels>, color: Hsla) {
        if positive(bounds) { self.window.paint_quad(fill(bounds, color)); }
    }

    fn text(&mut self, origin: Point<Pixels>, label: SharedString, color: Hsla) {
        paint_text(self.window, self.cx, origin, label, color);
    }

    fn paint_ruler(&mut self, coords: Coordinates, bpm: f32, bars: bool) {
        let Coordinates { area, view } = coords;
        let top = area.0.top();
        let bottom = area.lane_top(0);
        self.text(point(area.0.left() + px(8.0), top + px(5.0)), if bars { "BAR" } else { "SEC" }.into(), self.colors.muted);
        let (major, minor) = ticks(view.scale, bpm, bars);
        let right = view.time(area.width());
        let first = (view.left / minor).ceil() as u64;
        let last = (right / minor).floor() as u64;
        let subdivisions = (major / minor).round() as u64;
        for i in first..=last {
            let time = i as f64 * minor;
            let x = coords.at(time);
            if i % subdivisions == 0 {
                self.rect(rect(x, bottom - px(8.0), px(1.0), px(8.0)), self.colors.muted.opacity(0.85));
                self.rect(rect(x, bottom, px(1.0), area.nav_y() - bottom), self.colors.foreground.opacity(0.085));
                if x + px(48.0) < area.0.right() {
                    let label = if bars {
                        let n = (time / beat_seconds(bpm)).round() as u64;
                        format!("{}:{}", n / 4 + 1, n % 4 + 1)
                    } else {
                        let decimals = (-major.log10().floor()).max(0.0) as usize;
                        format!("{time:.decimals$}")
                    };
                    self.text(point(x + px(4.0), top + px(2.0)), label.into(), self.colors.muted);
                }
            } else {
                self.rect(rect(x, bottom - px(4.0), px(1.0), px(4.0)), self.colors.muted.opacity(0.54));
            }
        }
    }

    fn clip(&mut self, visible: Bounds<Pixels>, bounds: Bounds<Pixels>, name: &SharedString, lane: usize, open: bool, style: ClipStyle) {
        let tint = if matches!(style, ClipStyle::Blocked) { self.colors.danger } else { palette::pad(lane) };
        let selected = matches!(style, ClipStyle::Selected | ClipStyle::Ghost | ClipStyle::Blocked);
        let faded = matches!(style, ClipStyle::Original);
        self.rect(visible, self.colors.background);
        self.rect(visible, tint.opacity(if selected { 0.28 } else if faded { 0.06 } else { 0.16 }));
        let edge = tint.opacity(if selected { 0.98 } else if faded { 0.28 } else { 0.65 });
        self.rect(rect(visible.left(), visible.top(), visible.size.width, px(if selected { 2.0 } else { 1.0 })), edge);
        self.rect(rect(visible.left(), visible.bottom() - px(1.0), visible.size.width, px(1.0)), edge);
        let grip = (bounds.size.width / 4.0).min(px(3.0));
        self.rect(visible.intersect(&rect(bounds.left(), bounds.top(), grip, bounds.size.height)), edge);
        self.rect(visible.intersect(&rect(bounds.right() - grip, bounds.top(), grip, bounds.size.height)), edge);
        if visible.size.width >= px(22.0) && visible.size.height > px(15.0) {
            let left = visible.left() + px(6.0);
            let label_bounds = rect(left, visible.top() + px(1.0), visible.size.width - px(10.0), px(15.0));
            let (window, cx, color) = (&mut *self.window, &mut *self.cx, if faded { self.colors.muted } else { self.colors.foreground });
            window.with_content_mask(Some(ContentMask { bounds: label_bounds }), |window| {
                paint_text(window, cx, label_bounds.origin, name.clone(), color);
            });
        }
        if open && visible.right() == bounds.right() && visible.size.width >= px(48.0) {
            let mark = rect(visible.right() - px(17.0), visible.top() + px(2.0), px(14.0), px(13.0));
            self.rect(mark, self.colors.background);
            self.text(mark.origin + point(px(1.0), -px(1.0)), "∞".into(), self.colors.muted);
        }
    }

    fn navigation(&mut self, coords: Coordinates, extent: f64, head: f64, show_head: bool) {
        let Coordinates { area, view } = coords;
        let y = area.nav_y();
        let x = |time: f64| area.left() + px((time / extent * area.width()) as f32);
        self.rect(rect(area.0.left(), y, area.0.size.width, area.0.bottom() - y), self.colors.background);
        self.rect(rect(area.0.left(), y, area.0.size.width, px(1.0)), self.colors.border);
        self.text(point(area.0.left() + px(8.0), y + px(4.0)), "VIEW".into(), self.colors.muted);
        let bar = rect(area.left(), y + px(5.0), px(area.width() as f32), px(13.0));
        self.rect(bar, self.colors.foreground.opacity(0.12));
        let (left, right) = (x(view.left), x(view.time(area.width())));
        let thumb = rect(left, bar.top(), (right - left).max(px(1.0)), bar.size.height);
        self.rect(thumb.intersect(&bar), self.colors.primary.opacity(0.33));
        if show_head { self.rect(rect(x(head), bar.top(), px(1.0), bar.size.height).intersect(&bar), self.colors.playhead); }
        let grip = (thumb.size.width / 3.0).min(px(3.0));
        self.rect(rect(left, bar.top(), grip, bar.size.height).intersect(&bar), self.colors.primary);
        self.rect(rect(right - grip, bar.top(), grip, bar.size.height).intersect(&bar), self.colors.primary);
    }

    #[allow(clippy::too_many_arguments)]
    fn artwork(&mut self, artwork: &mut Artwork, coords: Coordinates, clip: &Clip, path: &Path, start: f64,
        bounds: Bounds<Pixels>, visible: Bounds<Pixels>)
    {
        if visible.size.width < px(12.0) || visible.size.height < px(22.0) { return; }
        let layout = artwork.info(path);
        let video = layout.as_ref().is_none_or(|info| info.video.is_some());
        let audio = layout.as_ref().is_none_or(|info| info.audio);
        let source = SourceTime::new(clip, layout.as_ref());
        let draw = visible.intersect(&rect(bounds.left() + px(3.0), bounds.top() + px(16.0), bounds.size.width - px(6.0), bounds.size.height - px(18.0)));
        if !positive(draw) { return; }
        let scale = coords.view.scale;
        let elapsed = |x| (coords.view.time(value(x - coords.area.left())) - start).max(0.0);
        let mut time = elapsed(draw.left());
        let finish = if source.phase.is_some() { elapsed(draw.right()) }
            else { elapsed(draw.right()).min((source.end - source.offset) / source.rate) };
        let stride = TILE_WIDTH.max(value(draw.size.width) / (MAX_THUMBS - 1) as f64);
        let quant = 2.0_f64.powf((stride / scale * source.rate * 0.5).log2().floor());
        let still = reader::is_still(path);
        let mut times = [0_i64; MAX_THUMBS];
        let mut paint_tiles = [None; MAX_THUMBS];
        let mut count = 0;
        let first_x = bounds.left() + px((value(draw.left() - bounds.left()) / stride).floor() as f32 * stride as f32);
        let video_height = if audio && draw.size.height >= px(18.0) { draw.size.height * 0.58 } else { draw.size.height };
        if video {
            for (k, tile) in paint_tiles.iter_mut().enumerate() {
                let left = first_x + px((k as f64 * stride) as f32);
                let right = left + px(stride as f32);
                if left >= draw.right() || elapsed(left) >= finish { break; }
                let at = elapsed(left + px((0.5 * stride) as f32)).min(finish - EPS).max(elapsed(left));
                let source_at = source.at(at);
                let quantized = ((source_at / quant).floor() * quant).max(source.offset);
                times[count] = if still { 0 } else { nanos(quantized) };
                let tile_area = rect(left + px(1.0), draw.top(), right - left - px(1.0), video_height);
                *tile = Some(tile_area);
                count += 1;
            }
        }
        // A repeat crossing the viewport can visit the whole trim; request that source range once,
        // then paint each visible repeat segment with its own time mapping.
        let audio_range = if audio && finish > time {
            let lo = source.at(time);
            let hi = lo + (finish - time) * source.rate;
            if source.phase.is_some() && hi > source.end { nanos(source.offset)..nanos(source.end) }
            else { nanos(lo)..nanos(hi) }
        } else { 0..0 };
        artwork.cache.request(path, &times[..count], audio_range);
        let thumbnail_bounds = if finish < elapsed(draw.right()) {
            Bounds::from_corners(draw.origin, point(coords.at(start + finish), draw.bottom()))
        } else { draw };
        for (tile, at) in paint_tiles.into_iter().zip(times).take(count) {
            let Some(tile) = tile else { continue };
            let Some(image) = artwork.image(path, at) else { continue };
            let _ = self.window.paint_image(thumbnail_bounds, tile, Default::default(), image, 0, false);
        }
        if !audio || finish <= time { return; }
        let wave_h = if video { (draw.size.height - video_height).max(px(4.0)) } else { draw.size.height };
        let baseline = draw.bottom() - wave_h * 0.5;
        let color = self.colors.primary.opacity(0.80);
        while time + EPS < finish {
            let lo = source.at(time);
            let until = finish.min(time + (source.end - lo) / source.rate);
            // Subpixel loops can't be shown separately; condense them into a single envelope.
            let (range, until) = if source.phase.is_some() && (until - time) * scale < 1.0 {
                (nanos(source.offset)..nanos(source.end), finish)
            } else { (nanos(lo)..nanos(lo + (until - time) * source.rate), until) };
            if range.is_empty() || until <= time { break; }
            let left = coords.at(start + time).max(draw.left());
            let right = coords.at(start + until).min(draw.right());
            let bins = ((value(right - left) / 3.0).ceil() as usize).max(1);
            let peaks = artwork.waveform(path, range, bins);
            let dx = (right - left) / bins as f32;
            for (bin, peak) in peaks.iter().enumerate() {
                let Some([low, high]) = *peak else { continue };
                let high = high.clamp(-1.0, 1.0);
                let low = low.clamp(-1.0, 1.0);
                let y = baseline - wave_h * (high * 0.5);
                let h = (wave_h * ((high - low) * 0.5)).max(px(1.0));
                self.rect(draw.intersect(&rect(left + dx * bin as f32, y, (dx - px(1.0)).max(px(1.0)), h)), color);
            }
            time = until;
            if source.phase.is_none() { break; }
        }
    }
}

fn positive(area: Bounds<Pixels>) -> bool { area.size.width > px(0.0) && area.size.height > px(0.0) }

fn rect(x: Pixels, y: Pixels, width: Pixels, height: Pixels) -> Bounds<Pixels> {
    Bounds { origin: point(x, y), size: size(width, height) }
}

fn paint_text(window: &mut Window, cx: &mut App, origin: Point<Pixels>, label: SharedString, color: Hsla) {
    let mut style = window.text_style();
    style.color = color;
    let len = label.len();
    let line = window.text_system().shape_line(label, px(11.0), &[style.to_run(len)], None);
    let _ = line.paint(origin, px(14.0), TextAlign::Left, None, window, cx);
}
