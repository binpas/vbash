// SPDX-License-Identifier: GPL-3.0-only

//! The Timeline panel's transport. Scrubbing previews a position locally and seeks once on release.

use std::{cell::Cell, rc::Rc};

use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    canvas, div, fill, point, prelude::*, px, transparent_black, App, Bounds, Context, DispatchPhase, FocusHandle, HitboxBehavior,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Role, SharedString, Window,
};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, Theme};
use vbash_core::patch::ModuleId;
use vbash_engine::{MediaAction, MediaState};

use super::controls::{button, sender, Owner};
use crate::session::Command;

// Match the minimum accepted by the Timeline playback engine.
const MIN_LOOP: f64 = 0.020;

pub(super) struct MediaTransport {
    module: ModuleId,
    id: SharedString,
    play_id: SharedString,
    restart_id: SharedString,
    seek_id: SharedString,
    time_id: SharedString,
    in_id: SharedString,
    out_id: SharedString,
    reset_id: SharedString,
    scrub: Rc<Cell<Option<f64>>>,
    focus: FocusHandle,
}

impl MediaTransport {
    pub const WIDTH: f32 = 236.0;

    pub fn new(module: ModuleId, cx: &App) -> Self {
        let id = |control| SharedString::from(format!("timeline-{control}-{}", module.0));
        Self {
            id: id("transport"),
            module, play_id: id("play"), restart_id: id("restart"), seek_id: id("seek"), time_id: id("time"),
            in_id: id("mark-in"), out_id: id("mark-out"), reset_id: id("loop-reset"),
            scrub: Rc::default(), focus: cx.focus_handle(),
        }
    }

    pub fn cancel_scrub(&self) { self.scrub.set(None); }

    /// The position shown while scrubbing, before the user commits the seek.
    pub fn shown(&self, state: MediaState) -> f64 {
        self.scrub.get().unwrap_or_else(|| usable_duration(state).map_or(state.position, |d| state.position.clamp(0.0, d)))
    }

    pub fn render<V: Owner>(&self, state: MediaState, saved_range: bool, window: &Window, cx: &Context<V>)
        -> impl IntoElement + use<V>
    {
        let theme = cx.theme();
        let duration = usable_duration(state);
        let position = duration.map_or(state.position, |d| state.position.clamp(0.0, d));
        if duration.is_none() { self.cancel_scrub(); }
        let shown = self.shown(state);
        let can_mark_in = duration.is_some_and(|d| state.loop_end.unwrap_or(d) - position >= MIN_LOOP);
        let can_mark_out = duration.is_some() && position - state.loop_start >= MIN_LOOP;
        let loop_end = state.loop_end;
        let loop_start = state.loop_start;
        let playing = state.playing;
        let module = self.module;
        let transport = move |action| Command::Media { module, action };
        let loop_range = move |start, end| Command::MediaLoop { module, start, end };
        let bar = div().id(self.seek_id.clone())
            .h(px(18.)).w_full().rounded_sm().border_1()
            .border_color(if duration.is_some() && self.focus.is_focused(window) { theme.ring } else { transparent_black() })
            .when_some(duration, |bar, duration| bar
                .track_focus(&self.focus).tab_index(0).cursor_pointer()
                .role(Role::Slider).aria_label("Timeline playhead")
                .aria_description("Left and Right seek by one second. Home and End seek to the timeline boundaries.")
                .on_key_down(cx.listener(move |this: &mut V, event: &KeyDownEvent, window, cx| {
                    let target = match event.keystroke.key.as_str() {
                        "left" => position - 1.0,
                        "right" => position + 1.0,
                        "home" => 0.0,
                        "end" => duration,
                        _ => return,
                    };
                    cx.stop_propagation();
                    if !event.is_held {
                        this.send(Command::Media { module, action: MediaAction::Seek(target.clamp(0.0, duration)) }, window, cx);
                    }
                })))
            .child(self.track(duration, shown, state, cx)).test_support();
        div().id(self.id.clone()).test_support().w(px(Self::WIDTH)).flex_none().flex().flex_col()
            .child(div().flex().items_center().justify_between().gap_1()
                .child(div().flex().gap_1()
                    .child(button(self.play_id.clone(), if playing { "Pause" } else { "Play" }).xsmall()
                        .on_click(sender(cx, move || transport(MediaAction::SetPlaying(!playing)))))
                    .child(button(self.restart_id.clone(), "Restart").xsmall().tooltip("Play from Loop In")
                        .on_click(sender(cx, move || transport(MediaAction::Restart)))))
                .child(div().id(self.time_id.clone()).test_support()
                    .min_w_0().truncate().text_xs().text_color(theme.muted_foreground).child(timecode(shown, duration))))
            .child(bar)
            .child(div().flex().items_center().justify_between().gap_1()
                .child(div().text_xs().text_color(theme.muted_foreground).child("Loop"))
                .child(div().flex().gap_1()
                    .child(button(self.in_id.clone(), "In").xsmall().disabled(!can_mark_in)
                        .tooltip("Mark Loop In at the playhead")
                        .on_click(sender(cx, move || loop_range(position, loop_end))))
                    .child(button(self.out_id.clone(), "Out").xsmall().disabled(!can_mark_out)
                        .tooltip("Mark Loop Out at the playhead")
                        .on_click(sender(cx, move || loop_range(loop_start, Some(position)))))
                    .child(button(self.reset_id.clone(), "Reset").xsmall().disabled(!saved_range)
                        .tooltip("Loop the entire timeline")
                        .on_click(sender(cx, move || loop_range(0.0, None))))))
    }

    fn track<V: Owner>(&self, duration: Option<f64>, shown: f64, state: MediaState, cx: &Context<V>)
        -> impl IntoElement + use<V>
    {
        let (scrub, focus, view) = (self.scrub.clone(), self.focus.clone(), cx.entity().downgrade());
        let module = self.module;
        canvas(move |bounds, window, _| duration.map(|_| window.insert_hitbox(bounds, HitboxBehavior::Normal)),
            move |bounds, hitbox, window, cx| {
                let track = bounds.inset(px(2.));
                paint_track(track, duration, shown, state, cx.theme(), window);
                let (Some(hitbox), Some(duration)) = (hitbox, duration) else { return; };
                let time_at = move |x: Pixels| {
                    let fraction = f64::from(f32::from(x - track.left())) / f64::from(f32::from(track.size.width));
                    fraction.clamp(0.0, 1.0) * duration
                };
                let start = scrub.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble && event.button == MouseButton::Left && hitbox.is_hovered(window) {
                        start.set(Some(time_at(event.position.x)));
                        window.focus(&focus, cx);
                        window.refresh();
                        cx.stop_propagation();
                    }
                });
                // Capture moves and release even when the pointer leaves the seek bar.
                let moving = scrub.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                    if phase == DispatchPhase::Capture && moving.get().is_some() {
                        let next = event.dragging().then(|| time_at(event.position.x));
                        if moving.replace(next) != next { window.refresh(); }
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left && scrub.take().is_some() {
                        let action = MediaAction::Seek(time_at(event.position.x));
                        let _ = view.update(cx, |this, cx| this.send(Command::Media { module, action }, window, cx));
                        cx.stop_propagation();
                        window.refresh();
                    }
                });
            }).size_full()
    }
}

fn usable_duration(state: MediaState) -> Option<f64> { state.duration.filter(|d| d.is_finite() && *d > 0.0) }

fn paint_track(track: Bounds<Pixels>, duration: Option<f64>, shown: f64, state: MediaState, theme: &Theme, window: &mut Window) {
    let y = track.center().y;
    let segment = |a, b, half: Pixels| Bounds::from_corners(point(a, y - half), point(b, y + half));
    window.paint_quad(fill(segment(track.left(), track.right(), px(2.)), theme.foreground.opacity(0.18)));
    if let Some(duration) = duration {
        let at = |t: f64| track.left() + track.size.width * (t / duration).clamp(0.0, 1.0) as f32;
        let left = at(state.loop_start);
        let right = at(state.loop_end.unwrap_or(duration));
        let head = at(shown);
        window.paint_quad(fill(segment(left, right, px(2.)), theme.primary.opacity(0.6)));
        for mark in [left, right] {
            window.paint_quad(fill(segment(mark - px(0.5), mark + px(0.5), px(4.)), theme.primary));
        }
        window.paint_quad(fill(segment(head - px(1.), head + px(1.), px(6.)), theme.foreground));
    }
}

fn timecode(position: f64, duration: Option<f64>) -> String {
    let split = |seconds: f64| {
        let tenths = (seconds * 10.0) as u64;
        (tenths / 600, tenths / 10 % 60, tenths % 10)
    };
    let (m, s, t) = split(position);
    match duration {
        Some(duration) => {
            let (dm, ds, dt) = split(duration);
            format!("{m:02}:{s:02}.{t} / {dm:02}:{ds:02}.{dt}")
        }
        None => format!("{m:02}:{s:02}.{t} / —"),
    }
}
