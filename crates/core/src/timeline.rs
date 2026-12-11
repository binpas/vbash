// SPDX-License-Identifier: GPL-3.0-only

//! A Timeline module's clips: lanes of media files placed in time, saved as JSON in its [`TIMELINE_KEY`] setting.
//! Times are seconds. A higher lane covers the lanes under it.

use serde::{Deserialize, Serialize};

mod edit;
pub use edit::{TimelineEdit, TrimEdge};

/// The setting that holds the timeline's JSON; empty for no clips.
pub const TIMELINE_KEY: &str = "timeline";
/// The setting that holds the loop range, `start,end` in timeline seconds; empty for the whole timeline.
pub const LOOP_KEY: &str = "loop";
/// How many lanes a Timeline has.
pub const LANES: usize = 4;
/// How long a still image lasts when it is added, in seconds.
pub const STILL_LENGTH: f64 = 5.0;
pub const MIN_CLIP_SPEED: f64 = 0.01;
pub const MAX_CLIP_SPEED: f64 = 4.0;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Timeline {
    #[serde(default)]
    pub lanes: Vec<Lane>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Lane {
    #[serde(default = "one_f32", skip_serializing_if = "full_opacity")]
    pub opacity: f32,
    /// In time order, not overlapping.
    #[serde(default)]
    pub clips: Vec<Clip>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub path: String,
    /// Where the clip starts on the timeline.
    #[serde(default)]
    pub start: f64,
    /// When set, start on this beat (zero is the start of the timeline), following the patch tempo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_beat: Option<f64>,
    /// Where in the file the clip starts.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub offset: f64,
    /// The exclusive end of the source trim, or the end of the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_out: Option<f64>,
    #[serde(default = "one", skip_serializing_if = "normal_speed")]
    pub speed: f64,
    /// Repeat the source trim within `length`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub loop_source: bool,
    /// Offset into the repeated source window at the start of this placement, in source seconds.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub loop_phase: f64,
    /// How long the clip lasts; `None` plays to the end of the file (a still: for ever).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<f64>,
}

fn is_zero(value: &f64) -> bool { *value == 0.0 }
fn one() -> f64 { 1.0 }
fn normal_speed(value: &f64) -> bool { *value == one() }
fn one_f32() -> f32 { 1.0 }
fn full_opacity(value: &f32) -> bool { *value == one_f32() }

impl Default for Lane {
    fn default() -> Self { Self { opacity: 1.0, clips: Vec::new() } }
}

impl Lane {
    fn is_default(&self) -> bool { self.clips.is_empty() && full_opacity(&self.opacity) }
}

impl Clip {
    /// An untrimmed file at the beginning of a lane.
    pub fn new(path: String) -> Self {
        Self { path, start: 0.0, start_beat: None, offset: 0.0, source_out: None, speed: 1.0,
            loop_source: false, loop_phase: 0.0, length: None }
    }

    pub fn start_at(&self, bpm: f32) -> f64 {
        self.start_beat.map_or(self.start, |beat| beat * 60.0 / f64::from(bpm))
    }

    /// The effective source rate, including for hand-edited patch files.
    pub fn rate(&self) -> f64 { self.speed.clamp(MIN_CLIP_SPEED, MAX_CLIP_SPEED) }

    /// Where the clip ends when its length or source trim is set.
    pub fn end_at(&self, bpm: f32) -> Option<f64> {
        self.length.or_else(|| self.source_out.map(|out| (out - self.offset) / self.rate()))
            .map(|length| self.start_at(bpm) + length)
    }

    /// Where this placement ends after probing a duration for an untrimmed file.
    pub fn end_with_source(&self, bpm: f32, source_length: Option<f64>) -> Option<f64> {
        self.end_at(bpm).or_else(|| source_length.map(|end| self.start_at(bpm) + (end - self.offset).max(0.0) / self.rate()))
    }
}

impl Timeline {
    /// The timeline a setting holds; an empty setting is an empty timeline and a malformed one is an error to show.
    pub fn try_parse(setting: &str) -> Result<Timeline, String> {
        if setting.trim().is_empty() { return Ok(Timeline::default()); }
        serde_json::from_str(setting).map_err(|e| format!("The timeline cannot be read: {e}"))
    }

    /// As [`Self::try_parse`], reading a malformed setting as an empty timeline.
    pub fn parse(setting: &str) -> Timeline { Self::try_parse(setting).unwrap_or_default() }

    /// One clip of a whole file from the start, on the first lane: a Media module's file.
    pub fn single(path: &str) -> Timeline {
        if path.is_empty() { return Timeline::default(); }
        Timeline { lanes: vec![Lane { clips: vec![Clip::new(path.to_owned())], ..Lane::default() }] }
    }

    /// The setting's text: empty when there are no clips or lane settings.
    pub fn to_setting(&self) -> String {
        if self.lanes.iter().all(Lane::is_default) { return String::new(); }
        serde_json::to_string(self).expect("a timeline serializes")
    }

    pub fn clips(&self) -> impl Iterator<Item = &Clip> { self.lanes.iter().flat_map(|lane| &lane.clips) }

    /// Materializes open-ended placements before an insert. A refused edit leaves the timeline unchanged.
    pub fn resolve_lengths(&mut self, lane: usize, lengths: &[(String, f64)], bpm: f32) -> Result<(), String> {
        if lane >= LANES { return Err(format!("A Timeline has {LANES} lanes")); }
        let measure = |clip: &Clip| lengths.iter().find(|(file, _)| *file == clip.path)
            .map(|(_, length)| (length - clip.offset) / clip.rate()).filter(|l| l.is_finite() && *l > 0.0);
        if let Some(clip) = self.lanes.get(lane).into_iter().flat_map(|lane| &lane.clips)
            .find(|clip| clip.end_at(bpm).is_none() && measure(clip).is_none())
        {
            return Err(format!("The length of {} is not known", clip.path));
        }
        if self.lanes.len() <= lane { self.lanes.resize_with(lane + 1, Lane::default); }
        for clip in self.lanes[lane].clips.iter_mut().filter(|clip| clip.end_at(bpm).is_none()) {
            clip.length = measure(clip);
        }
        Ok(())
    }

    fn prune_empty_lanes(&mut self) {
        while self.lanes.last().is_some_and(Lane::is_default) { self.lanes.pop(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolving_legacy_lengths_is_atomic() {
        let mut timeline = Timeline::single("/a.mp4");
        assert!(timeline.resolve_lengths(0, &[], 120.0).is_err(), "the end of a.mp4 is not known");
        assert_eq!(timeline, Timeline::single("/a.mp4"), "a refused insert changes nothing");
        // One clip is measurable and the next is not: the measurable one must not be frozen on its own.
        let mut two = Timeline::single("/a.mp4");
        two.lanes[0].clips.push(Clip { start: 10.0, ..Clip::new("/b.mp4".into()) });
        let before = two.clone();
        assert_eq!(two.resolve_lengths(0, &[("/a.mp4".into(), 4.5)], 120.0).unwrap_err(), "The length of /b.mp4 is not known");
        assert_eq!(two, before);
        two.resolve_lengths(0, &[("/a.mp4".into(), 4.5), ("/b.mp4".into(), 3.0)], 120.0).unwrap();
        assert_eq!(two.lanes[0].clips.iter().map(|c| c.length).collect::<Vec<_>>(), [Some(4.5), Some(3.0)]);
        assert!(timeline.resolve_lengths(LANES, &[], 120.0).is_err());
        timeline.resolve_lengths(0, &[("/a.mp4".into(), 4.5)], 120.0).unwrap();
        TimelineEdit::Insert { lane: 0, clip: Clip { start: 4.5, length: Some(2.0), ..Clip::new("/b.mp4".into()) } }
            .apply(&mut timeline, 120.0).unwrap();
        TimelineEdit::Insert { lane: 2, clip: Clip { length: Some(STILL_LENGTH), ..Clip::new("/c.png".into()) } }
            .apply(&mut timeline, 120.0).unwrap();
        let starts: Vec<_> = timeline.lanes.iter().map(|l| l.clips.iter().map(|c| (c.start, c.length)).collect::<Vec<_>>()).collect();
        assert_eq!(starts, vec![vec![(0.0, Some(4.5)), (4.5, Some(2.0))], vec![], vec![(0.0, Some(5.0))]]);
        assert_eq!(Timeline::parse(&timeline.to_setting()), timeline);
    }

    #[test]
    fn a_clip_end_uses_current_tempo_and_trimmed_source_length() {
        let mut timeline = Timeline::single("/a.mp4");
        let clip = &mut timeline.lanes[0].clips[0];
        clip.start_beat = Some(4.0);
        clip.offset = 1.0;
        clip.source_out = Some(5.0);
        clip.speed = 2.0;
        // Beat 4 is 2 s at 120 bpm, 4 s at 60 and 1 s at 240; the 4 s of source play at double speed in 2 s.
        assert_eq!(clip.end_at(120.0), Some(4.0));
        assert_eq!(clip.end_at(60.0), Some(6.0));
        assert_eq!(clip.end_at(240.0), Some(3.0));
    }

    #[test]
    fn removing_the_last_clip_does_not_reset_lane_opacity() {
        let mut timeline = Timeline::single("/a.mp4");
        timeline.lanes[0].opacity = 0.4;
        TimelineEdit::Delete { lane: 0, index: 0 }.apply(&mut timeline, 120.0).unwrap();
        let mut saved = Timeline::parse(&timeline.to_setting());
        TimelineEdit::Insert { lane: 0, clip: Clip { length: Some(1.0), ..Clip::new("/b.mp4".into()) } }
            .apply(&mut saved, 120.0).unwrap();
        assert_eq!(saved.lanes[0].opacity, 0.4);
    }

    #[test]
    fn removing_the_last_clips_empties_the_setting() {
        let mut timeline = Timeline::default();
        TimelineEdit::Insert { lane: 1, clip: Clip { length: Some(1.0), ..Clip::new("/a.mp4".into()) } }
            .apply(&mut timeline, 120.0).unwrap();
        assert!(TimelineEdit::Delete { lane: 0, index: 0 }.apply(&mut timeline, 120.0).is_err());
        TimelineEdit::Delete { lane: 1, index: 0 }.apply(&mut timeline, 120.0).unwrap();
        assert_eq!((timeline.lanes.len(), timeline.to_setting()), (0, String::new()));
        assert_eq!(Timeline::parse("not json"), Timeline::default());
    }

    #[test]
    fn an_unreadable_setting_is_an_error_but_parse_stays_lenient() {
        assert_eq!(Timeline::try_parse(""), Ok(Timeline::default()));
        assert_eq!(Timeline::try_parse("  \n"), Ok(Timeline::default()));
        let single = Timeline::single("/a.mp4");
        assert_eq!(Timeline::try_parse(&single.to_setting()), Ok(single));
        let error = Timeline::try_parse("{\"lanes\":[{\"clips\":[{\"start\":1}]}]}").unwrap_err();
        assert!(error.starts_with("The timeline cannot be read: ") && error.contains("path"), "{error}");
        assert!(Timeline::try_parse("not json").is_err());
        assert_eq!(Timeline::parse("{\"lanes\":[{\"clips\":[{\"start\":1}]}]}"), Timeline::default());
    }
}
