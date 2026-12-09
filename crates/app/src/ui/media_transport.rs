// SPDX-License-Identifier: GPL-3.0-only

//! Loop and restart controls for the rack Timeline. The editor owns play and scrub.

use gpui_kit::{div, prelude::*, Context, SharedString};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable};
use gpui_kit::TestSupportExt as _;
use vbash_core::patch::ModuleId;
use vbash_engine::{MediaAction, MediaState};

use super::controls::{button, sender, Owner};
use crate::session::Command;

// Match the minimum accepted by the Timeline playback engine.
const MIN_LOOP: f64 = 0.020;

pub(super) struct MediaTransport {
    module: ModuleId,
    id: SharedString,
    restart_id: SharedString,
    in_id: SharedString,
    out_id: SharedString,
    reset_id: SharedString,
}

impl MediaTransport {
    pub fn new(module: ModuleId) -> Self {
        let id = |control| SharedString::from(format!("timeline-{control}-{}", module.0));
        Self { module, id: id("transport"), restart_id: id("restart"), in_id: id("mark-in"),
            out_id: id("mark-out"), reset_id: id("loop-reset") }
    }

    pub fn render<V: Owner>(&self, state: Option<MediaState>, saved_range: bool, cx: &Context<V>) -> impl IntoElement + use<V> {
        let (mark_in, mark_out) = state.and_then(|state| {
            let duration = state.duration.filter(|d| d.is_finite() && *d > 0.0)?;
            let at = state.position.clamp(0.0, duration);
            Some((
                (state.loop_end.unwrap_or(duration) - at >= MIN_LOOP).then_some((at, state.loop_end)),
                (at - state.loop_start >= MIN_LOOP).then_some((state.loop_start, Some(at))),
            ))
        }).unwrap_or_default();
        let module = self.module;
        let range = move |start, end| Command::MediaLoop { module, start, end };
        div().id(self.id.clone()).test_support().flex_none().flex().items_center().gap_1()
            .child(div().text_xs().text_color(cx.theme().muted_foreground).child("Loop"))
            .child(button(self.in_id.clone(), "In").xsmall().disabled(mark_in.is_none())
                .tooltip("Mark Loop In at the playhead")
                .when_some(mark_in, |button, (start, end)| button.on_click(sender(cx, move || range(start, end)))))
            .child(button(self.out_id.clone(), "Out").xsmall().disabled(mark_out.is_none())
                .tooltip("Mark Loop Out at the playhead")
                .when_some(mark_out, |button, (start, end)| button.on_click(sender(cx, move || range(start, end)))))
            .child(button(self.reset_id.clone(), "Reset").xsmall().disabled(!saved_range)
                .tooltip("Loop the entire timeline")
                .on_click(sender(cx, move || range(0.0, None))))
            .child(button(self.restart_id.clone(), "Restart").xsmall().disabled(state.is_none())
                .tooltip("Play from Loop In")
                .on_click(sender(cx, move || Command::Media { module, action: MediaAction::Restart })))
    }
}
