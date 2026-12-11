// SPDX-License-Identifier: GPL-3.0-only

use std::{cell::{Cell, RefCell}, path::Path, rc::Rc};

use gpui_kit::{div, prelude::*, px, App, Entity, SharedString, Window};
use gpui_kit::component::{button::ButtonVariants, checkbox::Checkbox, input::{Input, InputState},
    ActiveTheme, Sizable, WindowExt};
use vbash_core::timeline::{Clip, Timeline, TimelineEdit, MAX_CLIP_SPEED, MIN_CLIP_SPEED};

use super::controls::{button, dim};

fn clip_label(clip: &Clip) -> SharedString {
    let name = Path::new(&clip.path).file_name().and_then(|s| s.to_str()).unwrap_or(&clip.path);
    name.to_owned().into()
}

/// Clip options commit together so each Apply is one undo step.
pub(super) fn clip_options(
    timeline: Timeline, lane: usize, index: usize, bpm: f32, window: &mut Window, cx: &mut App,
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
            let result = edited_clip(&timeline, lane, index, bpm, &fields, repeat.get(), cx);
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

/// What the clip options dialog sets on one clip and its lane.
struct ClipForm { offset: f64, source_out: Option<f64>, speed: f64, start_beat: Option<f64>, length: Option<f64>, opacity: f32, repeat: bool }

fn edited_clip(timeline: &Timeline, lane: usize, index: usize, bpm: f32, fields: &[Entity<InputState>; 6], repeat: bool, cx: &App)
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
    apply_form(timeline, lane, index, bpm, ClipForm { offset, source_out, speed, start_beat, length, opacity: opacity as f32, repeat })
}

/// The timeline with the form applied through the same validated edit as every other clip change: no overlap, lane in order.
fn apply_form(timeline: &Timeline, lane: usize, index: usize, bpm: f32, form: ClipForm) -> Result<Timeline, String> {
    let mut clip = timeline.lanes.get(lane).and_then(|lane| lane.clips.get(index)).ok_or("The clip no longer exists")?.clone();
    if clip.offset != form.offset || clip.source_out != form.source_out || clip.loop_source != form.repeat {
        clip.loop_phase = 0.0;
    }
    clip.offset = form.offset;
    clip.source_out = form.source_out;
    clip.speed = form.speed;
    clip.start_beat = form.start_beat;
    clip.length = form.length;
    clip.loop_source = form.repeat;
    let mut result = timeline.clone();
    TimelineEdit::SetClip { lane, index, clip }.apply(&mut result, bpm)?;
    result.lanes[lane].opacity = form.opacity;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(path: &str, start: f64) -> Clip { Clip { start, length: Some(2.0), ..Clip::new(path.into()) } }

    /// `a.mp4` at 0 to 2 s and `b.mp4` at 4 to 6 s, at 120 BPM (half a second a beat).
    fn lane() -> Timeline {
        let mut timeline = Timeline::default();
        for clip in [clip("a.mp4", 0.0), clip("b.mp4", 4.0)] {
            TimelineEdit::Insert { lane: 0, clip }.apply(&mut timeline, 120.0).unwrap();
        }
        timeline
    }

    fn form(start_beat: Option<f64>) -> ClipForm {
        ClipForm { offset: 0.0, source_out: None, speed: 1.0, start_beat, length: Some(2.0), opacity: 0.5, repeat: false }
    }

    #[test]
    fn a_start_beat_that_lands_on_the_next_clip_is_refused() {
        let timeline = lane();
        // Beat 6 is 3 s: the clip would cover 3 to 5 s, over `b.mp4`.
        assert_eq!(apply_form(&timeline, 0, 0, 120.0, form(Some(6.0))).unwrap_err(), "Clips on the same lane cannot overlap");
    }

    #[test]
    fn an_accepted_edit_keeps_the_lane_sorted_and_sets_its_opacity() {
        let timeline = lane();
        // Beat 14 is 7 s: past `b.mp4`, so the edited clip moves to the end of the lane.
        let edited = apply_form(&timeline, 0, 0, 120.0, form(Some(14.0))).unwrap();
        let paths: Vec<_> = edited.lanes[0].clips.iter().map(|clip| clip.path.as_str()).collect();
        assert_eq!(paths, ["b.mp4", "a.mp4"]);
        assert_eq!(edited.lanes[0].opacity, 0.5);
        assert_eq!(timeline.lanes[0].opacity, 1.0);
    }
}
