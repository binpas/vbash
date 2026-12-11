// SPDX-License-Identifier: GPL-3.0-only

use super::{Clip, Lane, Timeline, LANES};

const EDGE_EPSILON: f64 = 1e-9;

#[derive(Clone, Copy, Debug)]
pub enum TrimEdge { In, Out }

/// One edit of a saved Timeline. A gesture submits exactly one of these when it finishes.
#[derive(Clone, Debug)]
pub enum TimelineEdit {
    Move { lane: usize, index: usize, to_lane: usize, start: f64 },
    Trim { lane: usize, index: usize, edge: TrimEdge, at: f64, source_length: Option<f64> },
    Split { lane: usize, index: usize, at: f64, source_length: Option<f64> },
    Delete { lane: usize, index: usize },
    Insert { lane: usize, clip: Clip },
    /// Replaces a clip with an edited copy of it, as the clip options dialog does.
    SetClip { lane: usize, index: usize, clip: Clip },
}

impl TimelineEdit {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Move { .. } => "Move clip",
            Self::Trim { .. } => "Trim clip",
            Self::Split { .. } => "Split clip",
            Self::Delete { .. } => "Delete clip",
            Self::Insert { .. } => "Insert clip",
            Self::SetClip { .. } => "Edit clip",
        }
    }

    /// Applies an edit, leaving the Timeline unchanged if the destination or source range is invalid.
    pub fn apply(self, timeline: &mut Timeline, bpm: f32) -> Result<(), String> {
        self.apply_with_lengths(timeline, bpm, &[])
    }

    /// As [`Self::apply`], with transient source durations for overlap checks on legacy clips.
    pub fn apply_with_lengths(self, timeline: &mut Timeline, bpm: f32, lengths: &[(String, f64)]) -> Result<(), String> {
        match self {
            Self::Move { lane, index, to_lane, start } => {
                check_time(start)?;
                let prev = get_clip(timeline, lane, index)?;
                if lane == to_lane && (prev.start_at(bpm) - start).abs() <= EDGE_EPSILON { return Ok(()); }
                let mut clip = prev.clone();
                place(&mut clip, start, bpm);
                let ignore = (lane == to_lane).then_some(index);
                check_clear(timeline, to_lane, &clip, ignore, bpm, lengths)?;
                timeline.lanes[lane].clips.remove(index);
                insert(timeline, to_lane, clip, bpm);
                timeline.prune_empty_lanes();
            }
            Self::Trim { lane, index, edge, at, source_length } => {
                check_time(at)?;
                let mut clip = get_clip(timeline, lane, index)?.clone();
                let start = clip.start_at(bpm);
                let end = clip.end_with_source(bpm, source_length);
                let source_out = source_end(&clip, source_length);
                match edge {
                    TrimEdge::In => {
                        if end.is_some_and(|end| at >= end - EDGE_EPSILON) { return Err("In must be before Out".into()); }
                        shift_source(&mut clip, at - start, source_out)?;
                        place(&mut clip, at, bpm);
                        clip.length = end.map(|end| end - at);
                    }
                    TrimEdge::Out => {
                        if at <= start + EDGE_EPSILON { return Err("Out must be after In".into()); }
                        let source_at_cut = clip.offset + (at - start) * clip.rate();
                        if !clip.loop_source && source_length.or(source_out).is_some_and(|out| source_at_cut > out + EDGE_EPSILON) {
                            return Err("Out is past the end of the source".into());
                        }
                        if !clip.loop_source && clip.source_out.is_some_and(|out| source_at_cut > out) {
                            clip.source_out = Some(source_at_cut);
                        }
                        clip.length = Some(at - start);
                    }
                }
                check_clear(timeline, lane, &clip, Some(index), bpm, lengths)?;
                timeline.lanes[lane].clips[index] = clip;
                sort(&mut timeline.lanes[lane], bpm);
            }
            Self::Split { lane, index, at, source_length } => {
                check_time(at)?;
                let mut right = get_clip(timeline, lane, index)?.clone();
                let start = right.start_at(bpm);
                let end = right.end_with_source(bpm, source_length);
                if at <= start + EDGE_EPSILON || end.is_some_and(|end| at >= end - EDGE_EPSILON) {
                    return Err("Put the playhead inside the clip to split it".into());
                }
                let source_out = source_end(&right, source_length);
                shift_source(&mut right, at - start, source_out)?;
                place(&mut right, at, bpm);
                right.length = end.map(|end| end - at);
                timeline.lanes[lane].clips[index].length = Some(at - start);
                insert(timeline, lane, right, bpm);
            }
            Self::Delete { lane, index } => {
                get_clip(timeline, lane, index)?;
                timeline.lanes[lane].clips.remove(index);
                timeline.prune_empty_lanes();
            }
            Self::Insert { lane, clip } => {
                check_clip(&clip, bpm)?;
                check_clear(timeline, lane, &clip, None, bpm, lengths)?;
                insert(timeline, lane, clip, bpm);
            }
            Self::SetClip { lane, index, clip } => {
                get_clip(timeline, lane, index)?;
                check_clip(&clip, bpm)?;
                check_time(clip.start)?;
                check_clear(timeline, lane, &clip, Some(index), bpm, lengths)?;
                timeline.lanes[lane].clips[index] = clip;
                sort(&mut timeline.lanes[lane], bpm);
            }
        }
        Ok(())
    }
}

/// Checks a clip that enters the Timeline: a source, a finite start and length, and finite source and speed fields.
fn check_clip(clip: &Clip, bpm: f32) -> Result<(), String> {
    check_time(clip.start_at(bpm))?;
    if clip.path.is_empty() || clip.length.is_some_and(|len| !len.is_finite() || len <= EDGE_EPSILON) {
        return Err("The clip has no source or length".into());
    }
    let non_negative = [Some(clip.offset), clip.source_out];
    if !clip.loop_phase.is_finite() || non_negative.into_iter().flatten().any(|seconds| !seconds.is_finite() || seconds < 0.0) {
        return Err("The clip's source range is invalid".into());
    }
    if !clip.speed.is_finite() || clip.speed <= 0.0 { return Err("The clip's speed must be above zero".into()); }
    Ok(())
}

fn get_clip(timeline: &Timeline, lane: usize, index: usize) -> Result<&Clip, String> {
    timeline.lanes.get(lane).and_then(|lane| lane.clips.get(index)).ok_or_else(|| "The clip no longer exists".into())
}

fn check_time(at: f64) -> Result<(), String> {
    if !at.is_finite() || at < 0.0 { return Err("The clip must stay on the timeline".into()); }
    Ok(())
}

fn place(clip: &mut Clip, at: f64, bpm: f32) {
    clip.start = at;
    if clip.start_beat.is_some() { clip.start_beat = Some(at * f64::from(bpm) / 60.0); }
}

fn source_end(clip: &Clip, file_end: Option<f64>) -> Option<f64> {
    match (clip.source_out, file_end) {
        (Some(trim), Some(file)) => Some(trim.min(file)),
        (trim, file) => trim.or(file),
    }
}

fn shift_source(clip: &mut Clip, delta: f64, source_out: Option<f64>) -> Result<(), String> {
    let delta = delta * clip.rate();
    if clip.loop_source {
        // Keep the original repeat window. Only the phase changes at the new cut.
        let phase = clip.loop_phase + delta;
        clip.loop_phase = source_out.filter(|&out| out > clip.offset).map_or(phase, |out| phase.rem_euclid(out - clip.offset));
    } else {
        let offset = clip.offset + delta;
        if offset < -EDGE_EPSILON || source_out.is_some_and(|out| offset >= out - EDGE_EPSILON) {
            return Err("In is outside the source".into());
        }
        clip.offset = offset.max(0.0);
    }
    Ok(())
}

fn check_clear(timeline: &Timeline, lane: usize, clip: &Clip, ignore: Option<usize>, bpm: f32, lengths: &[(String, f64)]) -> Result<(), String> {
    if lane >= LANES { return Err(format!("A Timeline has {LANES} lanes")); }
    let start = clip.start_at(bpm);
    let end_of = |clip: &Clip| clip.end_at(bpm).or_else(|| {
        let file = lengths.iter().find_map(|(path, length)| (path == &clip.path).then_some(*length));
        clip.end_with_source(bpm, file)
    }).unwrap_or(f64::INFINITY);
    let end = end_of(clip);
    if timeline.lanes.get(lane).into_iter().flat_map(|lane| &lane.clips).enumerate().any(|(index, other)| {
        ignore != Some(index) && start < end_of(other) - EDGE_EPSILON
            && other.start_at(bpm) < end - EDGE_EPSILON
    }) {
        return Err("Clips on the same lane cannot overlap".into());
    }
    Ok(())
}

fn insert(timeline: &mut Timeline, lane: usize, clip: Clip, bpm: f32) {
    if timeline.lanes.len() <= lane { timeline.lanes.resize_with(lane + 1, Lane::default); }
    timeline.lanes[lane].clips.push(clip);
    sort(&mut timeline.lanes[lane], bpm);
}

fn sort(lane: &mut Lane, bpm: f32) {
    lane.clips.sort_by(|a, b| a.start_at(bpm).total_cmp(&b.start_at(bpm)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_probed_legacy_clip_accepts_an_adjacent_clip_without_freezing_its_length() {
        let mut timeline = Timeline::single("legacy.mov");
        TimelineEdit::Insert { lane: 1, clip: Clip { length: Some(1.0), ..Clip::new("new.mp4".into()) } }
            .apply(&mut timeline, 120.0).unwrap();
        let edit = TimelineEdit::Move { lane: 1, index: 0, to_lane: 0, start: 2.5 };
        edit.apply_with_lengths(&mut timeline, 120.0, &[("legacy.mov".into(), 2.5)]).unwrap();
        let clips = &timeline.lanes[0].clips;
        assert_eq!((clips[0].length, clips[1].start), (None, 2.5));
    }

    #[test]
    fn a_clip_moves_between_lanes_but_cannot_overlap_a_neighbour() {
        let mut timeline = Timeline::default();
        for (lane, path) in [(0, "a.mp4"), (1, "b.mp4")] {
            TimelineEdit::Insert { lane, clip: Clip { length: Some(2.0), ..Clip::new(path.into()) } }
                .apply(&mut timeline, 120.0).unwrap();
        }
        let old = timeline.clone();
        let move_clip = |start| TimelineEdit::Move { lane: 0, index: 0, to_lane: 1, start };
        assert!(move_clip(1.0).apply(&mut timeline, 120.0).is_err());
        assert_eq!(timeline, old);
        move_clip(2.0).apply(&mut timeline, 120.0).unwrap();
        assert!(timeline.lanes[0].clips.is_empty());
        assert_eq!(timeline.lanes[1].clips.iter().map(|clip| (&*clip.path, clip.start)).collect::<Vec<_>>(), [("b.mp4", 0.0), ("a.mp4", 2.0)]);
    }

    #[test]
    fn split_preserves_a_fast_repeat_window_and_its_phase() {
        let mut timeline = Timeline::single("a.mp4");
        let clip = &mut timeline.lanes[0].clips[0];
        clip.offset = 1.0;
        clip.source_out = Some(3.0);
        clip.speed = 2.0;
        clip.length = Some(4.0);
        clip.loop_source = true;
        TimelineEdit::Split { lane: 0, index: 0, at: 1.25, source_length: Some(4.0) }.apply(&mut timeline, 120.0).unwrap();
        let clips = &timeline.lanes[0].clips;
        assert_eq!((clips[0].length, clips[1].start, clips[1].length), (Some(1.25), 1.25, Some(2.75)));
        assert_eq!((clips[1].offset, clips[1].source_out, clips[1].loop_phase), (1.0, Some(3.0), 0.5));
    }

    #[test]
    fn trim_in_keeps_sync_and_preserves_a_beat_pin() {
        let mut timeline = Timeline::single("a.mp4");
        let clip = &mut timeline.lanes[0].clips[0];
        clip.start_beat = Some(4.0);
        clip.speed = 2.0;
        TimelineEdit::Trim { lane: 0, index: 0, edge: TrimEdge::In, at: 2.5, source_length: Some(4.0) }
            .apply(&mut timeline, 120.0).unwrap();
        let clip = &timeline.lanes[0].clips[0];
        assert_eq!((clip.start_beat, clip.offset, clip.end_at(120.0)), (Some(5.0), 1.0, Some(4.0)));
    }

    fn clip_at(path: &str, start: f64, length: f64) -> Clip { Clip { start, length: Some(length), ..Clip::new(path.into()) } }

    /// `a.mp4` at 0..2 trimmed to the first 2 s of its file, `b.mp4` at 4..6.
    fn lane_of_two() -> Timeline {
        let mut timeline = Timeline::default();
        for clip in [Clip { source_out: Some(2.0), ..clip_at("a.mp4", 0.0, 2.0) }, clip_at("b.mp4", 4.0, 2.0)] {
            TimelineEdit::Insert { lane: 0, clip }.apply(&mut timeline, 120.0).unwrap();
        }
        timeline
    }

    fn trim_out(timeline: &mut Timeline, at: f64, source_length: f64) -> Result<(), String> {
        TimelineEdit::Trim { lane: 0, index: 0, edge: TrimEdge::Out, at, source_length: Some(source_length) }.apply(timeline, 120.0)
    }

    #[test]
    fn trim_out_extends_into_the_file_but_not_past_it() {
        let mut timeline = lane_of_two();
        trim_out(&mut timeline, 3.5, 3.5).unwrap();
        let clip = &timeline.lanes[0].clips[0];
        assert_eq!((clip.length, clip.source_out), (Some(3.5), Some(3.5)));
        let mut timeline = lane_of_two();
        let old = timeline.clone();
        assert_eq!(trim_out(&mut timeline, 3.6, 3.5).unwrap_err(), "Out is past the end of the source");
        assert_eq!(timeline, old);
        // A cut inside the trim leaves the trim alone.
        trim_out(&mut timeline, 1.0, 3.5).unwrap();
        let clip = &timeline.lanes[0].clips[0];
        assert_eq!((clip.length, clip.source_out), (Some(1.0), Some(2.0)));
    }

    #[test]
    fn trim_out_stays_after_in_and_clear_of_the_next_clip() {
        let mut timeline = lane_of_two();
        let old = timeline.clone();
        assert_eq!(trim_out(&mut timeline, 0.0, 10.0).unwrap_err(), "Out must be after In");
        assert_eq!(trim_out(&mut timeline, 5.0, 10.0).unwrap_err(), "Clips on the same lane cannot overlap");
        assert_eq!(timeline, old);
        trim_out(&mut timeline, 4.0, 10.0).unwrap();
        assert_eq!(timeline.lanes[0].clips[0].length, Some(4.0));
    }

    #[test]
    fn split_shifts_the_source_offset_of_a_non_looping_clip() {
        let mut timeline = Timeline::default();
        let clip = Clip { offset: 1.0, speed: 2.0, ..clip_at("a.mp4", 0.0, 4.0) };
        TimelineEdit::Insert { lane: 0, clip }.apply(&mut timeline, 120.0).unwrap();
        let split = |at| TimelineEdit::Split { lane: 0, index: 0, at, source_length: Some(20.0) };
        let old = timeline.clone();
        for at in [0.0, 4.0] {
            assert_eq!(split(at).apply(&mut timeline, 120.0).unwrap_err(), "Put the playhead inside the clip to split it");
        }
        assert_eq!(timeline, old);
        split(1.5).apply(&mut timeline, 120.0).unwrap();
        let clips = &timeline.lanes[0].clips;
        assert_eq!((clips[0].length, clips[0].offset), (Some(1.5), 1.0));
        assert_eq!((clips[1].start, clips[1].length, clips[1].offset, clips[1].loop_phase), (1.5, Some(2.5), 4.0, 0.0));
    }

    #[test]
    fn a_split_past_the_trimmed_source_is_refused_and_changes_nothing() {
        let mut timeline = Timeline::default();
        let clip = Clip { offset: 1.0, source_out: Some(3.0), ..clip_at("a.mp4", 0.0, 5.0) };
        TimelineEdit::Insert { lane: 0, clip }.apply(&mut timeline, 120.0).unwrap();
        let old = timeline.clone();
        let split = TimelineEdit::Split { lane: 0, index: 0, at: 3.0, source_length: Some(20.0) };
        assert_eq!(split.apply(&mut timeline, 120.0).unwrap_err(), "In is outside the source");
        assert_eq!(timeline, old);
    }

    #[test]
    fn insert_refuses_fields_that_would_not_survive_a_save() {
        let mut timeline = Timeline::default();
        let bad = [
            Clip { offset: f64::NAN, ..clip_at("a.mp4", 0.0, 1.0) },
            Clip { offset: -1.0, ..clip_at("a.mp4", 0.0, 1.0) },
            Clip { source_out: Some(f64::INFINITY), ..clip_at("a.mp4", 0.0, 1.0) },
            Clip { source_out: Some(-0.5), ..clip_at("a.mp4", 0.0, 1.0) },
            Clip { loop_phase: f64::NAN, ..clip_at("a.mp4", 0.0, 1.0) },
            Clip { speed: f64::NAN, ..clip_at("a.mp4", 0.0, 1.0) },
            Clip { speed: 0.0, ..clip_at("a.mp4", 0.0, 1.0) },
            Clip { speed: -1.0, ..clip_at("a.mp4", 0.0, 1.0) },
        ];
        for clip in bad {
            assert!(TimelineEdit::Insert { lane: 0, clip: clip.clone() }.apply(&mut timeline, 120.0).is_err(), "{clip:?}");
        }
        assert_eq!(timeline, Timeline::default());
        // A loop phase can be negative after an In trim of a looping clip with no known source end.
        let fast = Clip { speed: 8.0, offset: 1.0, source_out: Some(9.0), loop_phase: -0.5, ..clip_at("a.mp4", 0.0, 1.0) };
        TimelineEdit::Insert { lane: 0, clip: fast }.apply(&mut timeline, 120.0).unwrap();
    }

    #[test]
    fn set_clip_replaces_the_clip_and_keeps_the_lane_in_time_order() {
        let mut timeline = lane_of_two();
        let moved = Clip { start: 8.0, speed: 2.0, ..clip_at("a.mp4", 0.0, 2.0) };
        TimelineEdit::SetClip { lane: 0, index: 0, clip: moved }.apply(&mut timeline, 120.0).unwrap();
        let clips = &timeline.lanes[0].clips;
        assert_eq!(clips.iter().map(|c| (&*c.path, c.start, c.speed)).collect::<Vec<_>>(), [("b.mp4", 4.0, 1.0), ("a.mp4", 8.0, 2.0)]);
        assert_eq!(TimelineEdit::SetClip { lane: 0, index: 0, clip: clip_at("x.mp4", 0.0, 1.0) }.label(), "Edit clip");
    }

    #[test]
    fn a_set_clip_that_overlaps_or_is_invalid_leaves_the_timeline_as_it_was() {
        let mut timeline = lane_of_two();
        let old = timeline.clone();
        let overlapping = Clip { source_out: None, ..clip_at("a.mp4", 0.0, 5.0) };
        let edit = |index, clip| TimelineEdit::SetClip { lane: 0, index, clip };
        assert_eq!(edit(0, overlapping).apply(&mut timeline, 120.0).unwrap_err(), "Clips on the same lane cannot overlap");
        assert!(edit(0, Clip { speed: 0.0, ..clip_at("a.mp4", 0.0, 1.0) }).apply(&mut timeline, 120.0).is_err());
        assert!(edit(0, Clip { start: f64::NAN, start_beat: Some(1.0), ..clip_at("a.mp4", 0.0, 1.0) }).apply(&mut timeline, 120.0).is_err());
        assert_eq!(edit(5, clip_at("a.mp4", 0.0, 1.0)).apply(&mut timeline, 120.0).unwrap_err(), "The clip no longer exists");
        assert_eq!(timeline, old);
    }
}
