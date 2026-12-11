// SPDX-License-Identifier: GPL-3.0-only

//! Shared docked and floating timeline editor. Pointer motion changes only view state;
//! placement edits reach the session once, when the gesture finishes.

mod paint;
mod viewport;

use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use gpui_kit::{
    App, Bounds, ClickEvent, Context, CursorStyle, DispatchPhase, ExternalPaths, FocusHandle, HitboxBehavior, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Role, ScrollEvent, SharedString, Subscription,
    Task, TestSupportExt as _, Window, WindowId, canvas, div, prelude::*, px,
};
use gpui_kit::component::{ActiveTheme, Disableable, Selectable, Sizable};
use vbash_core::{
    patch::{DEFAULT_BPM, ModuleId},
    timeline::{Clip, LANES, STILL_LENGTH, Timeline, TimelineEdit, TrimEdge},
};
use vbash_engine::{MediaAction, MediaState, reader::MediaInfo};

use super::{MainWindow, Owner};
use crate::{session::Command, ui::controls::button};
use paint::Artwork;
use viewport::{DEFAULT_SCALE, Snap, View, Zoom, beat_seconds, snap, snap_bypassed};

pub(crate) const GUTTER: f32 = 54.0;
pub(crate) const RULER: f32 = 28.0;
pub(crate) const NAV: f32 = 23.0;
const CLIP_INSET: f32 = 3.0;
const ZOOM_TIME: Duration = Duration::from_millis(150);
const ACK_TIME: Duration = Duration::from_millis(450);
const ART_POLL: Duration = Duration::from_millis(160);
const EPS: f64 = 1e-8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ClipId { lane: usize, index: usize }

struct Source {
    path: PathBuf,
    name: SharedString,
}

#[derive(Default)]
struct Document {
    timeline: Timeline,
    sources: [Vec<Source>; LANES],
}

impl Document {
    fn new(setting: &str, asset_dir: Option<&Path>) -> Self {
        let timeline = Timeline::parse(setting);
        let sources = std::array::from_fn(|lane| timeline.lanes.get(lane).into_iter().flat_map(|lane| &lane.clips).map(|clip| {
            let path = Path::new(&clip.path);
            let name = path.file_name().and_then(|name| name.to_str()).unwrap_or(&clip.path).replace(['\r', '\n'], " ").into();
            let path = asset_dir.filter(|_| path.is_relative()).map_or_else(|| path.to_owned(), |dir| dir.join(path));
            Source { path, name }
        }).collect());
        Self { timeline, sources }
    }

    fn clips(&self, lane: usize) -> &[Clip] { self.timeline.lanes.get(lane).map_or(&[], |lane| &lane.clips) }
    fn clip(&self, id: ClipId) -> Option<&Clip> { self.clips(id.lane).get(id.index) }
    fn source(&self, id: ClipId) -> &Source { &self.sources[id.lane][id.index] }

    fn iter(&self) -> impl Iterator<Item = (ClipId, &Clip)> {
        (0..LANES).flat_map(|lane| self.clips(lane).iter().enumerate().map(move |(index, clip)| (ClipId { lane, index }, clip)))
    }

    fn end(&self, id: ClipId, clip: &Clip, bpm: f32, art: &Artwork) -> Option<f64> {
        clip.end_at(bpm).or_else(|| clip.end_with_source(bpm, art.duration(&self.source(id).path)))
    }

    fn extent(&self, bpm: f32, art: &Artwork) -> f64 {
        self.iter().map(|(id, clip)| self.end(id, clip, bpm, art)
            .unwrap_or_else(|| clip.start_at(bpm) + STILL_LENGTH)).fold(0.0, f64::max)
    }

    fn lengths(&self, bpm: f32, art: &Artwork) -> Vec<(String, f64)> {
        let mut lengths = Vec::<(String, f64)>::new();
        for (id, clip) in self.iter() {
            if clip.end_at(bpm).is_none() && !lengths.iter().any(|(path, _)| *path == clip.path)
                && let Some(duration) = art.duration(&self.source(id).path)
            {
                lengths.push((clip.path.clone(), duration));
            }
        }
        lengths
    }

    fn clear_at(&self, lane: usize, skip: ClipId, start: f64, end: Option<f64>, bpm: f32, art: &Artwork) -> bool {
        let end = end.unwrap_or(f64::INFINITY);
        end > start + EPS && self.clips(lane).iter().enumerate().all(|(index, clip)| {
            let id = ClipId { lane, index };
            id == skip || end <= clip.start_at(bpm) + 1e-9
                || start >= self.end(id, clip, bpm, art).unwrap_or(f64::INFINITY) - 1e-9
        })
    }
}

#[derive(Clone, Copy)]
struct Area(Bounds<Pixels>);

impl Area {
    fn left(self) -> Pixels { self.0.left() + px(GUTTER) }
    fn width(self) -> f64 { value((self.0.right() - self.left()).max(px(1.0))) }
    fn x(self, p: Point<Pixels>) -> f64 { value(p.x - self.left()) }
    fn y(self, p: Point<Pixels>) -> f32 { f32::from(p.y - self.0.top()) }
    fn lane_height(self) -> f32 { (f32::from(self.0.size.height) - RULER - NAV).max(0.0) / LANES as f32 }
    fn lane_top(self, lane: usize) -> Pixels { self.0.top() + px(RULER + lane as f32 * self.lane_height()) }
    fn nav_y(self) -> Pixels { self.0.bottom() - px(NAV) }
    fn lane(self, p: Point<Pixels>) -> Option<usize> {
        (p.y >= self.lane_top(0) && p.y < self.nav_y()).then(|| self.clamped_lane(p))
    }
    fn clamped_lane(self, p: Point<Pixels>) -> usize {
        (((self.y(p) - RULER) / self.lane_height().max(1.0)) as usize).min(LANES - 1)
    }

    fn ruler_or_head(self, p: Point<Pixels>, head_x: f64) -> bool {
        let x = self.x(p);
        (0.0..=self.width()).contains(&x) && p.y < self.nav_y()
            && (p.y < self.lane_top(0) || (x - head_x).abs() <= 4.0)
    }
}

fn value(pixels: Pixels) -> f64 { f64::from(f32::from(pixels)) }
fn seconds(ns: i64) -> f64 { ns as f64 * 1e-9 }
fn nanos(time: f64) -> i64 { (time * 1e9).round() as i64 }

/// Native source-time mapping, including the repeat phase after an in-trim or split.
#[derive(Clone, Copy)]
struct SourceTime { offset: f64, rate: f64, end: f64, phase: Option<f64> }

impl SourceTime {
    fn new(clip: &Clip, info: Option<&MediaInfo>) -> Self {
        let offset = clip.offset.max(0.0);
        let duration = info.and_then(|info| info.duration).map_or(f64::INFINITY, seconds);
        let end = clip.source_out.unwrap_or(duration).min(duration).max(offset);
        let phase = (clip.loop_source && end.is_finite() && end > offset).then_some(clip.loop_phase);
        Self { offset, rate: clip.rate(), end, phase }
    }

    fn at(self, elapsed: f64) -> f64 {
        let progress = elapsed * self.rate;
        self.offset + self.phase.map_or(progress, |phase| {
            let period = self.end - self.offset;
            let position = (phase + progress).rem_euclid(period);
            if period - position < 1e-10 { 0.0 } else { position }
        })
    }

    fn active(self, elapsed: f64) -> bool { elapsed >= 0.0 && self.at(elapsed) < self.end }
}

#[derive(Clone, Copy)]
enum ClipDrag { Move, Trim(TrimEdge) }

#[derive(Clone, Copy)]
struct DraggedClip {
    id: ClipId,
    mode: ClipDrag,
    pointer: Point<Pixels>,
    mouse_time: f64,
    start: f64,
    end: Option<f64>,
}

#[derive(Clone, Copy)]
struct Ghost { id: ClipId, lane: usize, start: f64, end: Option<f64>, guide: Option<f64>, valid: bool }

#[derive(Clone, Copy)]
enum RangePart { Pan, Left, Right }

#[derive(Clone, Copy)]
struct RangeDrag { part: RangePart, pointer: f64, left: f64, right: f64, extent: f64 }

#[derive(Clone, Copy)]
enum Gesture { Clip(DraggedClip), Scrub, Range(RangeDrag) }

#[derive(Clone, Copy)]
struct SeekPreview { at: f64, sent: Instant }

#[derive(Clone, Copy)]
struct SelectionHint { lane: usize, start: f64 }

#[derive(Clone, Copy)]
struct Magnet { shift: bool, scale: f64, playhead: bool }

#[derive(Clone, Copy)]
enum Dialog { Pick { lane: usize, time: f64 }, Options(ClipId) }

pub(in crate::ui) struct TimelineEditor {
    main: MainWindow,
    focus: FocusHandle,
    _keys: Subscription,
    module: Option<ModuleId>,
    setting: String,
    doc: Rc<Document>,
    asset_dir: Option<PathBuf>,
    bpm: f32,
    fps: u32,
    state: Option<MediaState>,
    bars: bool,
    rack: bool,
    fit_all: bool,
    magnetic: bool,
    view: View,
    zoom: Option<(Zoom, Instant)>,
    area: Rc<Cell<Bounds<Pixels>>>,
    window: Option<WindowId>,
    selected: Option<ClipId>,
    selection_hint: Option<SelectionHint>,
    lane: usize,
    insert_at: Option<f64>,
    gesture: Option<Gesture>,
    pointer_active: Rc<Cell<bool>>,
    ghost: Option<Ghost>,
    seek: Option<SeekPreview>,
    artwork: Rc<RefCell<Artwork>>,
    art_timer: Option<Task<()>>,
}

impl TimelineEditor {
    pub(super) fn new(main: MainWindow, cx: &mut Context<Self>) -> Self {
        Self::with_layout(main, false, cx)
    }

    pub(in crate::ui) fn new_rack(main: MainWindow, cx: &mut Context<Self>) -> Self {
        Self::with_layout(main, true, cx)
    }

    fn with_layout(main: MainWindow, rack: bool, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let keys_focus = focus.clone();
        let view = cx.weak_entity();
        // Intercept only timeline shortcuts, before the rack can interpret Delete as Delete Module.
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if !keys_focus.contains_focused(window, cx) { return; }
            let key = &event.keystroke;
            let m = key.modifiers;
            let command = (if cfg!(target_os = "macos") { m.platform } else { m.control }) && m.number_of_modifiers() == 1;
            let bare = m.number_of_modifiers() == 0;
            let delete = matches!(key.key.as_str(), "delete" | "backspace") && (bare || (key.key == "backspace" && command));
            let cancel = key.key == "escape" && bare;
            if !delete && !cancel { return; }
            let _ = view.update(cx, |this: &mut Self, cx| {
                if this.module.is_none() { return; }
                if delete { this.delete(cx); } else if this.gesture.is_some() || this.selected.is_some() {
                    this.cancel_gesture();
                    this.selected = None;
                    cx.notify();
                } else {
                    // Nothing to cancel here: Escape belongs to whoever else wants it, such as MIDI learn.
                    return;
                }
                cx.stop_propagation();
            });
        });
        Self {
            main, focus, _keys: keys, module: None, setting: String::new(), doc: Rc::default(), asset_dir: None,
            bpm: DEFAULT_BPM, fps: 60, state: None, bars: false, view: View::default(), zoom: None, area: Rc::default(),
            window: None, selected: None, selection_hint: None, lane: 0, insert_at: None, gesture: None, ghost: None,
            rack, fit_all: rack, magnetic: true, pointer_active: Rc::default(),
            seek: None, artwork: Rc::new(RefCell::new(Artwork::new())), art_timer: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::ui) fn set_snapshot(&mut self, module: Option<ModuleId>, setting: &str, bpm: f32, state: Option<MediaState>,
        asset_dir: Option<&Path>, fps: u32, cx: &mut Context<Self>)
    {
        let changed_module = module != self.module;
        let changed_document = changed_module || setting != self.setting || asset_dir != self.asset_dir.as_deref();
        if changed_document {
            let doc = Document::new(setting, asset_dir);
            self.selected = if changed_module { None } else {
                self.selected.and_then(|id| self.doc.clip(id).and_then(|old| {
                    let exact = doc.clips(id.lane).iter().position(|clip| clip == old).map(|index| ClipId { index, ..id });
                    let moved = self.selection_hint.and_then(|hint| doc.clips(hint.lane).iter()
                        .position(|clip| clip.path == old.path && (clip.start_at(bpm) - hint.start).abs() <= EPS)
                        .map(|index| ClipId { lane: hint.lane, index }));
                    exact.or(moved)
                }))
            };
            if let Some(id) = self.selected { self.lane = id.lane; }
            self.selection_hint = None;
            self.setting.clear();
            self.setting.push_str(setting);
            self.artwork.borrow_mut().document_changed(&doc);
            self.doc = Rc::new(doc);
            self.asset_dir = asset_dir.map(Path::to_owned);
            self.gesture = None;
            self.ghost = None;
            self.pointer_active.set(false);
        }
        if changed_module {
            self.view = View::default();
            self.fit_all = self.rack;
            self.zoom = None;
            self.seek = None;
            self.insert_at = None;
            self.lane = 0;
        }
        if self.bpm != bpm && matches!(self.gesture, Some(Gesture::Clip(_))) {
            self.gesture = None;
            self.ghost = None;
            self.pointer_active.set(false);
        }
        let acknowledged = self.seek.is_some_and(|seek| state.is_some_and(|state| !state.playing && (state.position - seek.at).abs() < EPS));
        if acknowledged { self.seek = None; }
        let changed = changed_document || acknowledged || self.bpm != bpm || self.fps != fps
            || self.state != state;
        self.module = module;
        self.state = state;
        self.bpm = bpm;
        self.fps = fps;
        if changed { cx.notify(); }
    }

    fn position(&self) -> f64 {
        self.seek.filter(|seek| matches!(self.gesture, Some(Gesture::Scrub)) || seek.sent.elapsed() < ACK_TIME)
            .map_or_else(|| self.state.map_or(0.0, |state| state.position), |seek| seek.at)
    }

    fn extent(&self, area: Area, art: &Artwork) -> f64 {
        let duration = self.state.and_then(|state| state.duration).unwrap_or(0.0);
        extent(self.doc.extent(self.bpm, art).max(duration), self.position(), area.width(), self.rack)
    }

    fn geometry(&self) -> (Area, View, f64) {
        let area = Area(self.area.get());
        let extent = self.extent(area, &self.artwork.borrow());
        (area, fitted_view(self.view, area.width(), extent, self.fit_all), extent)
    }

    fn start_zoom(&mut self, target: f64, x: f64, cx: &mut Context<Self>) {
        let (area, view, extent) = self.geometry();
        let zoom = Zoom::new(view, target, x, area.width(), extent);
        if zoom.target() == view.scale { self.zoom = None; return; }
        self.fit_all = false;
        self.zoom = Some((zoom, Instant::now()));
        cx.notify();
    }

    fn wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if self.gesture.is_some() { return; }
        let delta = event.delta.pixel_delta(px(32.0));
        let (area, view, extent) = self.geometry();
        if event.modifiers.shift || delta.x.abs() > delta.y.abs() {
            self.fit_all = false;
            self.zoom = None;
            let dx = if delta.x.abs() > px(0.0) { delta.x } else { delta.y };
            self.view = View { left: view.left - value(dx) / view.scale, ..view }.fit(area.width(), extent);
            cx.notify();
        } else if delta.y != px(0.0) {
            let scale = self.zoom.map_or(view.scale, |(zoom, _)| zoom.target());
            let target = scale * (value(delta.y).clamp(-240.0, 240.0) / 160.0).exp();
            self.start_zoom(target, area.x(event.position).clamp(0.0, area.width()), cx);
        }
    }

    fn snap(&self, at: f64, length: Option<f64>, skip: Option<ClipId>, magnet: Magnet, allowed: impl Fn(f64) -> bool) -> Snap {
        if snap_bypassed(self.magnetic, magnet.shift) { return Snap { time: at.max(0.0), guide: None }; }
        let art = self.artwork.borrow();
        let markers = self.state.into_iter().flat_map(|state| [Some(state.loop_start), state.loop_end.or(state.duration)].into_iter().flatten());
        let edges = self.doc.iter().filter(|(id, _)| Some(*id) != skip).flat_map(|(id, clip)| {
            [Some(clip.start_at(self.bpm)), self.doc.end(id, clip, self.bpm, &art)].into_iter().flatten()
        });
        let beat = beat_seconds(self.bpm);
        let grid = self.bars.then_some(if beat * magnet.scale >= 16.0 { beat } else { beat * 4.0 })
            .filter(|step| step * magnet.scale >= 16.0);
        snap(at, length, magnet.scale, grid, markers.chain(magnet.playhead.then(|| self.position())).chain(edges), allowed)
    }

    fn send_media(&self, action: MediaAction, cx: &mut App) {
        if let Some(module) = self.module { self.main.defer_send(Command::Media { module, action }, cx); }
    }

    fn send_edit(&self, edit: TimelineEdit, cx: &mut App) {
        if let Some(module) = self.module {
            let lengths = self.doc.lengths(self.bpm, &self.artwork.borrow());
            self.main.defer_send(Command::TimelineEdit { module, edit, lengths }, cx);
        }
    }

    fn scrub(&mut self, at: f64, cx: &mut Context<Self>) {
        let at = self.state.and_then(|state| state.duration).map_or(at.max(0.0), |end| at.clamp(0.0, (end - 1e-9).max(0.0)));
        if self.seek.map_or_else(
            || self.state.is_some_and(|state| !state.playing && (state.position - at).abs() < EPS),
            |seek| (seek.at - at).abs() < EPS,
        ) { return; }
        self.seek = Some(SeekPreview { at, sent: Instant::now() });
        self.send_media(MediaAction::Scrub(at), cx);
        cx.notify();
    }

    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.state.is_none() { return; }
        let dir = if forward { 1.0 } else { -1.0 };
        let at = self.position();
        let probe = (at + dir * EPS).max(0.0);
        let art = self.artwork.borrow();
        // Lane 1 covers the others. Among overlapping legacy placements, the last start wins, as in the player.
        let delta = (0..LANES).find_map(|lane| {
            if self.doc.timeline.lanes.get(lane)?.opacity <= 0.0 { return None; }
            self.doc.clips(lane).iter().enumerate().filter_map(|(index, clip)| {
                let id = ClipId { lane, index };
                let info = art.info(&self.doc.source(id).path)?;
                let video = info.video?;
                let start = clip.start_at(self.bpm);
                let source = SourceTime::new(clip, Some(&info));
                if probe >= clip.end_with_source(self.bpm, info.duration.map(seconds)).unwrap_or(f64::INFINITY)
                    || !source.active(probe - start) { return None; }
                Some((start, video.frame_duration.map(|frame| seconds(frame) / source.rate)))
            }).max_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, delta)| delta)
        }).flatten().unwrap_or_else(|| 1.0 / f64::from(self.fps.max(1)));
        drop(art);
        self.scrub(at + dir * delta, cx);
    }

    fn toggle_play(&mut self, cx: &mut Context<Self>) {
        if let Some(state) = self.state {
            let playing = state.playing && self.seek.is_none();
            self.seek = None;
            self.send_media(MediaAction::SetPlaying(!playing), cx);
            cx.notify();
        }
    }

    fn split_target(&self) -> Option<ClipId> {
        let art = self.artwork.borrow();
        let at = self.position();
        let inside = |id: ClipId, clip: &Clip| at > clip.start_at(self.bpm) + EPS
            && self.doc.end(id, clip, self.bpm, &art).is_none_or(|end| at < end - EPS);
        if let Some(id) = self.selected { return self.doc.clip(id).filter(|clip| inside(id, clip)).map(|_| id); }
        self.doc.iter().find(|(id, clip)| inside(*id, clip)).map(|(id, _)| id)
    }

    fn split(&mut self, cx: &mut Context<Self>) {
        self.cancel_gesture();
        let Some(id) = self.split_target() else { return; };
        let source_length = self.artwork.borrow().duration(&self.doc.source(id).path);
        self.send_edit(TimelineEdit::Split { lane: id.lane, index: id.index, at: self.position(), source_length }, cx);
        cx.notify();
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        self.cancel_gesture();
        if let Some(id) = self.selected.take() {
            self.send_edit(TimelineEdit::Delete { lane: id.lane, index: id.index }, cx);
            cx.notify();
        }
    }

    fn cancel_gesture(&mut self) {
        self.gesture = None;
        self.pointer_active.set(false);
        self.ghost = None;
        self.selection_hint = None;
    }

    pub(in crate::ui) fn cancel_pointer(&mut self, cx: &mut Context<Self>) {
        self.art_timer = None;
        if self.gesture.is_some() {
            self.cancel_gesture();
            cx.notify();
        }
    }

    fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.number_of_modifiers() != 0 { return; }
        match event.keystroke.key.as_str() {
            "l" | "left" => self.step(false, cx),
            "r" | "right" => self.step(true, cx),
            "space" => { if !event.is_held { self.toggle_play(cx); } }
            "s" => { if !event.is_held { self.split(cx); } }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn insertion(&self, point: Point<Pixels>, shift: bool) -> Option<(usize, f64)> {
        let (area, view, _) = self.geometry();
        if area.x(point) < 0.0 { return None; }
        let magnet = Magnet { shift, scale: view.scale, playhead: true };
        Some((area.lane(point)?, self.snap(view.time(area.x(point)), None, None, magnet, |_| true).time))
    }

    fn start_gesture(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) -> Option<Dialog> {
        let (area, view, extent) = self.geometry();
        let pixel = area.x(event.position).clamp(0.0, area.width());
        let time = view.time(pixel);
        let art = self.artwork.borrow();
        let moving_head = self.state.is_some() && area.ruler_or_head(event.position, view.x(self.position()));
        let scene = self.scene();
        let hit = scene.clip_at(area, view, event.position, &art);
        drop(art);
        if event.button == MouseButton::Right || (!moving_head && event.button == MouseButton::Left && event.click_count == 2) {
            if let Some((id, _, _, _)) = hit {
                self.cancel_gesture();
                self.selected = Some(id);
                self.lane = id.lane;
                cx.notify();
                return Some(Dialog::Options(id));
            }
            if event.button == MouseButton::Left && let Some((lane, time)) = self.insertion(event.position, event.modifiers.shift) {
                self.cancel_gesture();
                return Some(Dialog::Pick { lane, time });
            }
        }
        if event.button != MouseButton::Left { return None; }
        self.cancel_gesture();
        self.zoom = None;
        let magnet = Magnet { shift: event.modifiers.shift, scale: view.scale, playhead: false };
        self.view = view;
        if event.position.y >= area.nav_y() && area.x(event.position) >= 0.0 {
            let target = pixel / area.width() * extent;
            let mut left = view.left;
            let mut right = view.time(area.width());
            let part = range_part(target, left, right, extent / area.width());
            if (target < left || target > right) && matches!(part, RangePart::Pan) {
                self.view = View { left: target - (right - left) / 2.0, ..view }.fit(area.width(), extent);
                left = self.view.left;
                right = self.view.time(area.width());
            }
            self.gesture = Some(Gesture::Range(RangeDrag { part, pointer: target, left, right, extent }));
        } else if moving_head {
            self.insert_at = None;
            self.gesture = Some(Gesture::Scrub);
            self.scrub(self.snap(time, None, None, magnet, |_| true).time, cx);
        } else if let Some(lane) = area.lane(event.position) {
            self.lane = lane;
            let empty_track = area.x(event.position) >= 0.0 && hit.is_none();
            self.insert_at = empty_track.then(|| self.snap(time, None, None, magnet, |_| true).time);
            self.selected = hit.map(|(id, _, _, _)| id);
            if let Some((id, start, end, mode)) = hit {
                self.gesture = Some(Gesture::Clip(DraggedClip { id, mode, pointer: event.position, mouse_time: time, start, end }));
            } else if let Some(at) = self.insert_at.filter(|_| self.state.is_some()) {
                self.gesture = Some(Gesture::Scrub);
                self.scrub(at, cx);
            }
        }
        if self.gesture.is_some() { self.fit_all = false; }
        self.pointer_active.set(self.gesture.is_some());
        cx.notify();
        None
    }

    fn drag(&mut self, position: Point<Pixels>, shift: bool, cx: &mut Context<Self>) {
        let Some(gesture) = self.gesture else { return };
        let (area, view, _) = self.geometry();
        let pixel = area.x(position).clamp(0.0, area.width());
        let magnet = Magnet { shift, scale: view.scale, playhead: true };
        match gesture {
            Gesture::Scrub => {
                let at = self.snap(view.time(pixel), None, None, Magnet { playhead: false, ..magnet }, |_| true).time;
                if self.insert_at.is_some() { self.insert_at = Some(at); }
                self.scrub(at, cx);
            }
            Gesture::Range(range) => {
                let delta = pixel / area.width() * range.extent - range.pointer;
                let min = View::min_span(area.width());
                self.view = match range.part {
                    RangePart::Pan => View { left: range.left + delta, ..view }.fit(area.width(), range.extent),
                    RangePart::Left => View::range((range.left + delta).clamp(0.0, (range.right - min).max(0.0)), range.right, area.width(), range.extent),
                    RangePart::Right => View::range(range.left, (range.right + delta).clamp((range.left + min).min(range.extent), range.extent), area.width(), range.extent),
                };
                cx.notify();
            }
            Gesture::Clip(drag) => {
                if self.ghost.is_none() && (position.x - drag.pointer.x).abs().max((position.y - drag.pointer.y).abs()) < px(3.0) { return; }
                let delta = view.time(pixel) - drag.mouse_time;
                let art = self.artwork.borrow();
                let clearance = |lane, start, end| self.doc.clear_at(lane, drag.id, start, end, self.bpm, &art);
                let (lane, start, end, guide, valid) = match drag.mode {
                    ClipDrag::Move => {
                        let length = drag.end.map(|end| end - drag.start);
                        let lane = area.clamped_lane(position);
                        let allowed = |start| clearance(lane, start, length.map(|len| start + len));
                        let snapped = self.snap(drag.start + delta, length, Some(drag.id), magnet, allowed);
                        (lane, snapped.time, length.map(|len| snapped.time + len), snapped.guide,
                            allowed(snapped.time) && area.lane(position).is_some() && (0.0..=area.width()).contains(&area.x(position)))
                    }
                    ClipDrag::Trim(TrimEdge::In) => {
                        let allowed = |start| clearance(drag.id.lane, start, drag.end);
                        let snapped = self.snap(drag.start + delta, None, Some(drag.id), magnet, allowed);
                        (drag.id.lane, snapped.time, drag.end, snapped.guide, allowed(snapped.time))
                    }
                    ClipDrag::Trim(TrimEdge::Out) => {
                        let allowed = |end| clearance(drag.id.lane, drag.start, Some(end));
                        let snapped = self.snap(drag.end.unwrap_or(drag.start + STILL_LENGTH) + delta, None, Some(drag.id), magnet, allowed);
                        (drag.id.lane, drag.start, Some(snapped.time), snapped.guide, allowed(snapped.time))
                    }
                };
                drop(art);
                self.ghost = Some(Ghost { id: drag.id, lane, start, end, guide: guide.filter(|_| valid), valid });
                cx.notify();
            }
        }
    }

    fn finish_gesture(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        self.drag(event.position, event.modifiers.shift, cx);
        self.pointer_active.set(false);
        if let (Some(Gesture::Clip(drag)), Some(ghost)) = (self.gesture.take(), self.ghost.take()) && ghost.valid {
            let ClipId { lane, index } = drag.id;
            let source_length = || self.artwork.borrow().duration(&self.doc.source(drag.id).path);
            let edit = match drag.mode {
                ClipDrag::Move if ghost.lane != lane || (drag.start - ghost.start).abs() > EPS =>
                    Some(TimelineEdit::Move { lane, index, to_lane: ghost.lane, start: ghost.start }),
                ClipDrag::Trim(TrimEdge::In) if (drag.start - ghost.start).abs() > EPS =>
                    Some(TimelineEdit::Trim { lane, index, edge: TrimEdge::In, at: ghost.start, source_length: source_length() }),
                ClipDrag::Trim(TrimEdge::Out) => ghost.end.filter(|&at| drag.end.is_none_or(|end| (at - end).abs() > EPS))
                    .map(|at| TimelineEdit::Trim { lane, index, edge: TrimEdge::Out, at, source_length: source_length() }),
                _ => None,
            };
            if let Some(edit) = edit {
                self.selection_hint = Some(SelectionHint { lane: ghost.lane, start: ghost.start });
                self.send_edit(edit, cx);
            }
        }
        cx.notify();
    }

    fn scene(&self) -> paint::Scene {
        paint::Scene { doc: self.doc.clone(), bpm: self.bpm, bars: self.bars, view: self.view, state: self.state,
            head: self.position(), lane: self.lane, selected: self.selected, ghost: self.ghost, insert_at: self.insert_at,
            rack: self.rack, fit_all: self.fit_all }
    }
}

/// The longest timeline the editor lays out, in seconds: a clip near `f64::MAX` would make the scale zero and the ruler degenerate.
const MAX_EXTENT: f64 = 1.0e9;

fn extent(clip_end: f64, head: f64, width: f64, rack: bool) -> f64 {
    let extent = if rack { (clip_end.max(head) * 1.15).max(6.0) }
        else { (clip_end.max(head) + (clip_end * 0.05).max(4.0)).max(16.0).max(width / DEFAULT_SCALE) };
    extent.min(MAX_EXTENT)
}

fn fitted_view(view: View, width: f64, extent: f64, fit_all: bool) -> View {
    if fit_all { View::range(0.0, extent, width, extent) } else { view.fit(width, extent) }
}

fn range_part(at: f64, left: f64, right: f64, seconds_per_pixel: f64) -> RangePart {
    let edge = 6.0 * seconds_per_pixel;
    if (right - left) / seconds_per_pixel < 14.0 && (left..=right).contains(&at) { return RangePart::Pan; }
    let (a, b) = ((left - at).abs(), (right - at).abs());
    if a <= edge && a <= b { RangePart::Left } else if b <= edge { RangePart::Right } else { RangePart::Pan }
}

fn dialog(main: &MainWindow, module: ModuleId, dialog: Dialog, window: &mut Window, cx: &mut App) {
    // Route through the actual main window only after releasing the editor's entity borrow.
    main.update(window, cx, |main, window, cx| match dialog {
        Dialog::Pick { lane, time } => main.pick_timeline_at(module, lane, time, window, cx),
        Dialog::Options(id) => main.timeline_clip_options(module, id.lane, id.index, window, cx),
    });
}

impl Render for TimelineEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (background, border, ring, muted) = (theme.background, theme.border, theme.ring, theme.muted_foreground);
        let Some(module) = self.module else {
            return div().flex_1().flex().items_center().justify_center().text_sm().text_color(muted)
                .child("Open a Timeline module’s editor to arrange clips.").into_any_element();
        };
        let window_id = window.window_handle().window_id();
        if self.window.replace(window_id).is_some_and(|id| id != window_id) { self.cancel_gesture(); }
        if let Some((zoom, start)) = self.zoom {
            let elapsed = start.elapsed().as_secs_f64() / ZOOM_TIME.as_secs_f64();
            let (area, _, extent) = self.geometry();
            self.view = zoom.at(elapsed, area.width(), extent);
            if elapsed >= 1.0 { self.zoom = None; } else { cx.on_next_frame(window, |_, _, cx| cx.notify()); }
        }
        if self.art_timer.is_none() && (self.doc.iter().next().is_some() || self.seek.is_some()) {
            self.art_timer = Some(cx.spawn(async move |view, cx| {
                cx.background_executor().timer(ART_POLL).await;
                let _ = view.update(cx, |this, cx| { this.art_timer = None; cx.notify(); });
            }));
        }
        if self.seek.is_some_and(|seek| seek.sent.elapsed() >= ACK_TIME) && !matches!(self.gesture, Some(Gesture::Scrub)) {
            self.seek = None;
        }

        let can_scrub = self.state.is_some();
        let playing = self.state.is_some_and(|state| state.playing) && self.seek.is_none();
        let selected = self.selected;
        let main = self.main.clone();
        let view = cx.weak_entity();
        let pick = move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            let args = view.update(cx, |this, _| {
                (this.lane, this.insert_at.unwrap_or_else(|| this.position()))
            });
            if let Ok((lane, time)) = args { dialog(&main, module, Dialog::Pick { lane, time }, window, cx); }
        };
        let toolbar = div().flex_none().flex().flex_wrap().items_center().gap_1().px_2().py_1()
            .child(button("timeline-editor-play", if playing { "Pause" } else { "Play" }).xsmall().disabled(!can_scrub)
                .tooltip("Play or pause (Space)").on_click(cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus, cx); this.toggle_play(cx);
                })))
            .child(button("timeline-editor-prev", "‹").xsmall().disabled(!can_scrub).tooltip("Previous frame (L)")
                .on_click(cx.listener(|this, _, window, cx| { window.focus(&this.focus, cx); this.step(false, cx); })))
            .child(button("timeline-editor-next", "›").xsmall().disabled(!can_scrub).tooltip("Next frame (R)")
                .on_click(cx.listener(|this, _, window, cx| { window.focus(&this.focus, cx); this.step(true, cx); })))
            .child(div().w(px(72.0)).text_xs().text_color(muted).child(format!("{:.3} s", self.position())))
            .child(button("timeline-editor-add", "+ Clip").xsmall().tooltip("Add a file at the lane cursor or playhead").on_click(pick))
            .child(button("timeline-editor-split", "Split").xsmall().disabled(self.split_target().is_none()).tooltip("Split at the playhead (S)")
                .on_click(cx.listener(|this, _, window, cx| { window.focus(&this.focus, cx); this.split(cx); })))
            .child(button("timeline-editor-delete", "Delete").xsmall().disabled(selected.is_none()).tooltip("Delete the selected clip (Delete)")
                .on_click(cx.listener(|this, _, window, cx| { window.focus(&this.focus, cx); this.delete(cx); })))
            .child(button("timeline-editor-snap", "Snap").xsmall().selected(self.magnetic)
                .tooltip("Magnetic snapping to clip edges, the playhead and loop marks. Hold Shift to bypass.")
                .on_click(cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus, cx); this.magnetic = !this.magnetic; cx.notify();
                })))
            .when(!self.rack, |bar| bar.child(button("timeline-editor-ruler", if self.bars { "Bars:Beats" } else { "Seconds" }).xsmall().tooltip("Switch ruler units")
                .on_click(cx.listener(|this, _, window, cx| { window.focus(&this.focus, cx); this.bars = !this.bars; cx.notify(); }))))
            .child(button("timeline-editor-fit", "Fit").xsmall().tooltip("Show the whole timeline")
                .on_click(cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    if this.rack {
                        this.fit_all = true;
                        this.zoom = None;
                        cx.notify();
                        return;
                    }
                    let (area, _, extent) = this.geometry();
                    this.start_zoom(area.width() / extent, area.width() / 2.0, cx);
                })))
            .when(!self.rack, |bar| bar.child(div().ml_1().text_xs().text_color(muted)
                .child("Wheel: zoom · Shift+wheel: scroll · Shift: no snap")));

        let scene = self.scene();
        let art = self.artwork.clone();
        let area = self.area.clone();
        let focus = self.focus.clone();
        let view = cx.weak_entity();
        let main = self.main.clone();
        let pointer_active = self.pointer_active.clone();
        let surface = canvas(move |bounds, window, _| {
            if area.replace(bounds) != bounds { window.on_next_frame(|window, _| window.refresh()); }
            window.insert_hitbox(bounds, HitboxBehavior::Normal)
        }, move |bounds, hitbox, window, cx| {
            let area = Area(bounds);
            let mut art = art.borrow_mut();
            let (view_pos, extent) = scene.paint(area, focus.contains_focused(window, cx), &mut art, window, cx);
            let mouse = window.mouse_position();
            let cursor = if mouse.y >= area.nav_y() && area.x(mouse) >= 0.0 {
                let part = range_part(area.x(mouse) / area.width() * extent, view_pos.left, view_pos.time(area.width()), extent / area.width());
                if matches!(part, RangePart::Pan) { CursorStyle::PointingHand } else { CursorStyle::ResizeLeftRight }
            } else if scene.state.is_some() && area.ruler_or_head(mouse, view_pos.x(scene.head)) {
                CursorStyle::ResizeLeftRight
            } else if let Some((_, _, _, mode)) = scene.clip_at(area, view_pos, mouse, &art) {
                match mode { ClipDrag::Move => CursorStyle::OpenHand, ClipDrag::Trim(_) => CursorStyle::ResizeLeftRight }
            } else if area.lane(mouse).is_some() && area.x(mouse) >= 0.0 {
                CursorStyle::PointingHand
            } else {
                CursorStyle::Arrow
            };
            window.set_cursor_style(cursor, &hitbox);
            drop(art);

            let (down, moving, up) = (view.clone(), view.clone(), view.clone());
            let (focus, main) = (focus.clone(), main.clone());
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || !hitbox.is_hovered(window) { return; }
                window.focus(&focus, cx);
                let result = down.update(cx, |this, cx| this.start_gesture(event, cx));
                if let Ok(Some(request)) = result { dialog(&main, module, request, window, cx); }
                cx.stop_propagation();
            });
            let moving_active = pointer_active.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase != DispatchPhase::Capture || !moving_active.get() || cx.has_active_drag() { return; }
                let _ = moving.update(cx, |this, cx| {
                    if event.pressed_button == Some(MouseButton::Left) {
                        this.drag(event.position, event.modifiers.shift, cx);
                    } else if this.gesture.is_some() {
                        this.cancel_gesture();
                        cx.notify();
                    }
                });
            });
            // Capture release even outside the board, but don't consume a platform file drop.
            let release_active = pointer_active.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && event.button == MouseButton::Left && release_active.get() && !cx.has_active_drag() {
                    let _ = up.update(cx, |this, cx| {
                        if this.gesture.is_some() { this.finish_gesture(event, cx); cx.stop_propagation(); }
                    });
                }
            });
        }).size_full();

        let art_view = cx.weak_entity();
        let main = self.main.clone();
        div().id("timeline-editor").test_support().track_focus(&self.focus).tab_index(0).flex_1().min_h_0().min_w_0().flex().flex_col()
            .overflow_hidden().bg(background).border_1().rounded_sm()
            .border_color(if self.focus.contains_focused(window, cx) { ring } else { border })
            .on_key_down(cx.listener(|this, event, window, cx| {
                if this.focus.is_focused(window) { this.key(event, cx); }
            }))
            .child(toolbar)
            .child(div().id(if self.rack { SharedString::from(format!("timeline-rack-canvas-{}", module.0)) }
                    else { SharedString::from("timeline-editor-canvas") })
                .test_support().flex_1().min_h(px(130.0)).overflow_hidden().role(Role::Region)
                .aria_label("Timeline lanes and ruler")
                .aria_description("Drag clips between lanes or drag a clip edge to trim. Drag the playhead or ruler to scrub.")
                .on_scroll(cx.listener(|this, event, _, cx| this.wheel(event, cx)))
                .on_drop(move |paths: &ExternalPaths, window, cx| {
                    let at = art_view.update(cx, |this, _| this.insertion(window.mouse_position(), window.modifiers().shift));
                    if let Ok(Some((lane, start))) = at {
                        main.update(window, cx, |main, window, cx| {
                            main.import_timeline_at(module, lane, start, paths.paths().to_vec(), window, cx);
                        });
                        cx.stop_propagation();
                    }
                })
                .child(surface))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clip_that_ends_at_infinity_still_gives_a_finite_fit_with_a_nonzero_scale() {
        for rack in [true, false] {
            let extent = extent(f64::INFINITY, 0.0, 600.0, rack);
            assert!(extent.is_finite());
            let view = fitted_view(View::default(), 600.0, extent, true);
            assert!(view.scale > 0.0 && view.scale.is_finite(), "rack {rack}: {view:?}");
        }
    }
}
