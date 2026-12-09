// SPDX-License-Identifier: GPL-3.0-only

use std::{cell::{Cell, RefCell}, path::Path, rc::Rc};

use gpui_kit::{div, prelude::*, px, relative, AnyElement, App, ClickEvent, Context, Entity, FontWeight, KeyDownEvent,
    Role, SharedString, Window};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{button::ButtonVariants, checkbox::Checkbox, input::{Input, InputState}, tooltip::Tooltip,
    ActiveTheme, Disableable, Sizable, WindowExt};
use vbash_core::{patch::Module, timeline::{Clip, Timeline, LANES, MAX_CLIP_SPEED, MIN_CLIP_SPEED, STILL_LENGTH, TIMELINE_KEY}};
use vbash_engine::MediaState;

use super::{controls::{button, dim, sender, Owner}, palette};
use crate::session::Command;

pub(super) const WIDTH: f32 = 368.0;

#[derive(Default)]
pub(super) struct TimelineOverview(RefCell<OverviewData>);

#[derive(Default)]
struct OverviewData {
    setting: String,
    timeline: Timeline,
    names: [Vec<SharedString>; LANES],
}

fn clip_label(clip: &Clip) -> SharedString {
    let name = Path::new(&clip.path).file_name().and_then(|s| s.to_str()).unwrap_or(&clip.path);
    name.to_owned().into()
}

impl TimelineOverview {
    pub fn render<V: Owner>(&self, module: &Module, bpm: f32, state: Option<MediaState>, playhead: Option<f64>, cx: &Context<V>)
        -> AnyElement
    {
        let mut data = self.0.borrow_mut();
        let setting = module.setting(TIMELINE_KEY);
        if data.setting != setting {
            let timeline = Timeline::parse(setting);
            data.names = std::array::from_fn(|k| timeline.lanes.get(k).into_iter().flat_map(|lane| &lane.clips).map(clip_label).collect());
            data.timeline = timeline;
            data.setting.clear();
            data.setting.push_str(setting);
        }
        let timeline = &data.timeline;
        let duration = state.and_then(|state| state.duration).filter(|d| d.is_finite() && *d > 0.0);
        let span = timeline.lanes.iter().take(LANES).flat_map(|lane| &lane.clips)
            .map(|clip| clip.end_at(bpm).unwrap_or_else(|| duration.unwrap_or_else(|| clip.start_at(bpm) + STILL_LENGTH)))
            .fold(duration.unwrap_or(0.0), f64::max);
        let unit = |seconds: f64| (seconds / if span > 0.0 { span } else { 1.0 }).clamp(0.0, 1.0) as f32;
        let id = module.id;
        let theme = cx.theme();
        let foreground = theme.foreground;
        let muted = theme.muted_foreground;
        let lanes = (0..LANES).map(|k| {
            let lane = timeline.lanes.get(k);
            let tint = palette::pad(k);
            let clips = lane.map_or(&[][..], |lane| lane.clips.as_slice());
            let blocks = clips.iter().zip(&data.names[k]).enumerate().map(|(j, (clip, label))| {
                let start = clip.start_at(bpm);
                let end = clip.end_at(bpm).unwrap_or_else(|| clips.get(j + 1).map_or(span, |next| next.start_at(bpm)));
                let active = playhead.is_some_and(|p| p >= start && p < end);
                let label = label.clone();
                let tip = label.clone();
                div().id(SharedString::from(format!("timeline-clip-{}-{k}-{j}", id.0))).test_support()
                    .absolute().top_0().bottom_0().left(relative(unit(start))).w(relative((unit(end) - unit(start)).max(0.0)))
                    .min_w(px(2.)).overflow_hidden().rounded_sm().border_1()
                    .bg(tint.opacity(if active { 0.35 } else { 0.13 })).border_color(tint.opacity(if active { 1.0 } else { 0.48 }))
                    .hover(|clip| clip.bg(tint.opacity(0.47))).cursor_pointer()
                    .focus_visible(|clip| clip.border_color(theme.ring))
                    .flex().items_center().px_1().text_size(px(10.)).line_height(px(12.)).text_color(foreground)
                    .role(Role::Button).aria_label(format!("Options for {label}")).tab_index(0)
                    .child(div().min_w_0().truncate().child(label))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .on_click(cx.listener(move |this: &mut V, _: &ClickEvent, window, cx| {
                        this.timeline_clip_options(id, k, j, window, cx);
                    }))
                    .on_key_down(cx.listener(move |this: &mut V, event: &KeyDownEvent, window, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") && !event.is_held {
                            cx.stop_propagation();
                            this.timeline_clip_options(id, k, j, window, cx);
                        }
                    }))
            });
            let track = div().relative().flex_1().min_w_0().h_full().rounded_sm().overflow_hidden().bg(theme.background)
                .children([0.25, 0.5, 0.75].map(|x| div().absolute().top_0().bottom_0().left(relative(x)).w(px(1.)).bg(foreground.opacity(0.07))))
                .when(clips.is_empty(), |track| track.child(div().pl_1().text_size(px(10.)).line_height(px(22.)).text_color(muted).child("Empty")))
                .children(blocks)
                .children(playhead.filter(|_| span > 0.0).map(|p| div().absolute().top_0().bottom_0().left(relative(unit(p)))
                    .ml(px(-1.)).w(px(2.)).bg(theme.ring)));
            div().id(SharedString::from(format!("timeline-lane-{}-{k}", id.0))).test_support()
                .flex().items_center().h(px(22.)).gap_1()
                .child(div().w(px(20.)).flex_none().text_size(px(10.)).font_weight(FontWeight::SEMIBOLD).text_color(muted)
                    .child(format!("L{}", k + 1)))
                .child(track)
                .child(button(format!("timeline-append-{}-{k}", id.0), "+").xsmall().w(px(22.)).flex_none()
                    .accessibility_label(format!("Append a clip to Lane {}", k + 1))
                    .tooltip(format!("Append a clip to Lane {}", k + 1))
                    .on_click(cx.listener(move |this: &mut V, _: &ClickEvent, window, cx| this.pick_timeline_clip(id, k, window, cx))))
                .child(button(format!("timeline-remove-{}-{k}", id.0), "−").xsmall().w(px(22.)).flex_none().disabled(clips.is_empty())
                    .accessibility_label(format!("Remove the last clip on Lane {}", k + 1))
                    .tooltip(format!("Remove the last clip on Lane {}", k + 1))
                    .on_click(sender(cx, move || Command::RemoveTimelineClip { module: id, lane: k })))
        });
        div().id(SharedString::from(format!("timeline-overview-{}", id.0))).test_support().w_full().flex().flex_col().gap_1()
            .child(div().text_size(px(10.)).line_height(px(14.)).font_weight(FontWeight::SEMIBOLD).child("CLIPS"))
            .children(lanes).into_any_element()
    }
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
