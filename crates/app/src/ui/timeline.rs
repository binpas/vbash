// SPDX-License-Identifier: GPL-3.0-only

use std::{cell::{Cell, RefCell}, path::Path, rc::Rc};

use gpui_kit::{div, prelude::*, px, App, Entity, SharedString, Window};
use gpui_kit::component::{button::ButtonVariants, checkbox::Checkbox, input::{Input, InputState},
    ActiveTheme, Sizable, WindowExt};
use vbash_core::timeline::{Clip, Timeline, MAX_CLIP_SPEED, MIN_CLIP_SPEED};

use super::controls::{button, dim};

fn clip_label(clip: &Clip) -> SharedString {
    let name = Path::new(&clip.path).file_name().and_then(|s| s.to_str()).unwrap_or(&clip.path);
    name.to_owned().into()
}

/// Clip options commit together so each Apply is one undo step.
pub(super) fn clip_options(
    timeline: Timeline, lane: usize, index: usize, window: &mut Window, cx: &mut App,
    commit: impl Fn(Timeline, &mut Window, &mut App) + 'static,
) {
    let Some(clip) = timeline.lanes.get(lane).and_then(|lane| lane.clips.get(index)) else { return };
    let label = clip_label(clip);
    let optional = |value: Option<f64>| value.map(|n| n.to_string()).unwrap_or_default();
    let values = [clip.offset.to_string(), optional(clip.source_out), clip.speed.to_string(), optional(clip.start_beat),
        optional(clip.length), timeline.lanes[lane].opacity.to_string()];
    let fields = values.map(|value| cx.new(|cx| InputState::new(window, cx).default_value(value)));
    let repeat = Rc::new(Cell::new(clip.loop_source));
    let error = Rc::new(RefCell::new(None::<String>));
    let timeline = Rc::new(timeline);
    let commit = Rc::new(commit);
    window.open_dialog(cx, move |dialog, _, cx| {
        let rows = ["Source In (s)", "Source Out (s)", "Speed (×)", "Start beat", "Clip length (s)", "Lane opacity (0–1)"]
            .into_iter().zip(&fields).map(|(name, field)| div().flex().items_center().gap_3()
                .child(div().w(px(140.)).flex_none().text_sm().child(name))
                .child(div().flex_1().min_w_0().child(Input::new(field).small().aria_label(name))));
        let current_repeat = repeat.get();
        let toggle = repeat.clone();
        let repeat = repeat.clone();
        let current_error = error.borrow().clone();
        let (commit, fields, error, timeline) = (commit.clone(), fields.clone(), error.clone(), timeline.clone());
        let apply = button("timeline-options-apply", "Apply").primary().on_click(move |_, window, cx| {
            let result = edited_clip(&timeline, lane, index, &fields, repeat.get(), cx);
            match result {
                Ok(edited) => {
                    window.close_dialog(cx);
                    if edited != *timeline { commit(edited, window, cx); }
                }
                Err(message) => {
                    *error.borrow_mut() = Some(message);
                    window.refresh();
                }
            }
        });
        dialog.title(format!("Lane {} · {label}", lane + 1)).width(px(438.)).child(
            div().flex().flex_col().gap_2().children(rows)
                .child(Checkbox::new("timeline-options-repeat").label("Repeat source within the clip").checked(current_repeat)
                    .on_change(move |value, window, _| { toggle.set(*value); window.refresh(); }))
                .child(dim("Leave Source Out and Clip length blank to play to the end of the file. Leave Start beat blank to keep the original start in seconds. Beat 0 is the start of the timeline.", cx))
                .children(current_error.map(|message| div().text_sm().text_color(cx.theme().danger).child(message)))
                .child(div().flex().justify_end().child(apply)))
    });
}

fn edited_clip(timeline: &Timeline, lane: usize, index: usize, fields: &[Entity<InputState>; 6], repeat: bool, cx: &App)
    -> Result<Timeline, String>
{
    let number = |i: usize, label: &str, required: bool| {
        let text = fields[i].read(cx).value();
        let text = text.trim();
        if !required && text.is_empty() { return Ok(None); }
        text.parse::<f64>().ok().filter(|x| x.is_finite() && *x >= 0.0).map(Some)
            .ok_or_else(|| format!("Enter a nonnegative number for {label}"))
    };
    let offset = number(0, "Source In", true)?.unwrap_or_default();
    let source_out = number(1, "Source Out", false)?;
    if source_out.is_some_and(|out| out <= offset) { return Err("Source Out must be after Source In".into()); }
    let speed = number(2, "Speed", true)?.filter(|x| (MIN_CLIP_SPEED..=MAX_CLIP_SPEED).contains(x))
        .ok_or_else(|| format!("Speed must be between {MIN_CLIP_SPEED} and {MAX_CLIP_SPEED}"))?;
    let start_beat = number(3, "Start beat", false)?;
    let length = number(4, "Clip length", false)?;
    if length == Some(0.0) { return Err("Clip length must be greater than zero".into()); }
    let opacity = number(5, "Lane opacity", true)?.filter(|x| *x <= 1.0).ok_or("Lane opacity must be between 0 and 1")?;
    let mut result = timeline.clone();
    let lane = &mut result.lanes[lane];
    lane.opacity = opacity as f32;
    let clip = &mut lane.clips[index];
    if clip.offset != offset || clip.source_out != source_out || clip.loop_source != repeat {
        clip.loop_phase = 0.0;
    }
    clip.offset = offset;
    clip.source_out = source_out;
    clip.speed = speed;
    clip.start_beat = start_beat;
    clip.length = length;
    clip.loop_source = repeat;
    Ok(result)
}
