// SPDX-License-Identifier: GPL-3.0-only

//! MIDI to CV: notes, a control change and pitch bend as control outputs.

use super::{ControlModule, FrameTime};

/// A MIDI channel message. `status` is the high nibble: 0x80 note off,
/// 0x90 note on, 0xB0 control change, 0xE0 pitch bend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidiEvent {
    /// 0..15
    pub channel: u8,
    pub status: u8,
    pub data1: u8,
    pub data2: u8,
}

impl MidiEvent {
    pub fn cc(channel: u8, cc: u8, value: u8) -> Self { Self { channel, status: 0xB0, data1: cc, data2: value } }

    /// A note, control change or pitch bend message; `None` for anything else.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        match *bytes {
            [status, data1, data2, ..] if matches!(status & 0xF0, 0x80 | 0x90 | 0xB0 | 0xE0) =>
                Some(Self { channel: status & 0x0F, status: status & 0xF0, data1, data2 }),
            _ => None,
        }
    }

    pub fn is_cc(&self) -> bool { self.status == 0xB0 }
}

/// How far one relative encoder tick moves the cc output.
const RELATIVE_STEP: f32 = 1.0 / 200.0;

/// Slots: channel (0 omni, 1..16), cc, mode (absolute, relative), glide in seconds.
/// Outputs: cc, gate, velocity, note, bend.
#[derive(Default)]
pub struct MidiModule {
    /// The held notes of each channel, a bit per note.
    held: [u128; 16],
    /// The Channel knob last frame: a note held on a channel that is no longer listened to would never be released.
    channel: u8,
    velocity: f32,
    note: f32,
    bend: Option<f32>,
    target: f32,
    cc: f32,
}

impl ControlModule for MidiModule {
    fn process(&mut self, t: &FrameTime, values: &[f32], _: &[Option<f32>], outputs: &mut [f32]) {
        let channel = values[0].round() as u8;
        let cc = values[1].round() as u8;
        let relative = values[2] >= 0.5;
        if channel != self.channel {
            self.held = [0; 16];
            self.channel = channel;
        }
        for e in t.midi.iter().filter(|e| channel == 0 || e.channel + 1 == channel) {
            let held = &mut self.held[usize::from(e.channel & 0x0F)];
            match e.status {
                0x90 if e.data2 > 0 => {
                    *held |= 1 << (e.data1 & 0x7F);
                    self.velocity = f32::from(e.data2) / 127.0;
                    self.note = f32::from(e.data1) / 127.0;
                }
                0x80 | 0x90 => *held &= !(1 << (e.data1 & 0x7F)),
                0xB0 => {
                    // All Sound Off and All Notes Off release the channel's notes.
                    if matches!(e.data1, 120 | 123) { *held = 0; }
                    if e.data1 == cc {
                        self.target = if relative {
                            let steps = i32::from(e.data2) - if e.data2 >= 64 { 128 } else { 0 };
                            (self.target + steps as f32 * RELATIVE_STEP).clamp(0.0, 1.0)
                        } else {
                            f32::from(e.data2) / 127.0
                        };
                    }
                }
                0xE0 => self.bend = Some(f32::from(u16::from(e.data2) << 7 | u16::from(e.data1)) / 16383.0),
                _ => {}
            }
        }
        // Glide eases toward the target, nearly there after `glide` seconds.
        let glide = values[3];
        self.cc = if glide > 0.0 { self.cc + (self.target - self.cc) * (1.0 - (-3.0 * t.dt / glide).exp()) } else { self.target };
        let gate = self.held.iter().any(|&notes| notes != 0);
        outputs.copy_from_slice(&[self.cc, if gate { 1.0 } else { 0.0 }, self.velocity, self.note, self.bend.unwrap_or(0.5)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_and_a_cc_become_control_values() {
        let mut module = MidiModule::default();
        let mut outputs = [0.0; 5];
        let frame = |module: &mut MidiModule, midi: Vec<MidiEvent>, outputs: &mut [f32; 5]| {
            let t = FrameTime { dt: 1.0 / 60.0, time: 0.0, audio: None, midi, osc: Vec::new(), beats: 0.0, bpm: 120.0 };
            module.process(&t, &[0.0, 21.0, 0.0, 0.0], &[], outputs);
        };
        let on = MidiEvent::parse(&[0x90, 60, 100]).unwrap();
        frame(&mut module, vec![on, MidiEvent::cc(0, 21, 64), MidiEvent::cc(0, 22, 127)], &mut outputs);
        assert_eq!(outputs[1], 1.0);
        assert!((outputs[2] - 0.787).abs() < 1e-3, "{outputs:?}");
        assert!((outputs[0] - 0.504).abs() < 1e-3, "{outputs:?}");
        assert!((outputs[3] - 60.0 / 127.0).abs() < 1e-6);
        assert_eq!(outputs[4], 0.5);
        frame(&mut module, vec![MidiEvent::parse(&[0x80, 60, 0]).unwrap()], &mut outputs);
        assert_eq!(outputs[1], 0.0);
        assert_eq!(MidiEvent::parse(&[0xF8]), None);
    }

    fn note(on: bool, channel: u8, key: u8) -> MidiEvent {
        MidiEvent { channel, status: if on { 0x90 } else { 0x80 }, data1: key, data2: if on { 100 } else { 0 } }
    }

    /// One frame with the Channel knob at `channel`; returns the gate.
    fn gate(module: &mut MidiModule, channel: f32, midi: Vec<MidiEvent>) -> f32 {
        let t = FrameTime { dt: 1.0 / 60.0, time: 0.0, audio: None, midi, osc: Vec::new(), beats: 0.0, bpm: 120.0 };
        let mut outputs = [0.0; 5];
        module.process(&t, &[channel, 21.0, 0.0, 0.0], &[], &mut outputs);
        outputs[1]
    }

    #[test]
    fn changing_the_channel_releases_the_held_notes() {
        let mut module = MidiModule::default();
        assert_eq!(gate(&mut module, 1.0, vec![note(true, 0, 60)]), 1.0);
        // The key is let go after the knob moved to channel 2, where its note-off is filtered out.
        assert_eq!(gate(&mut module, 2.0, vec![note(false, 0, 60)]), 0.0);
        assert_eq!(gate(&mut module, 2.0, vec![note(true, 1, 62)]), 1.0);
        assert_eq!(gate(&mut module, 2.0, vec![note(false, 1, 62)]), 0.0);
    }

    #[test]
    fn omni_holds_the_same_note_on_two_channels_until_both_let_go() {
        let mut module = MidiModule::default();
        assert_eq!(gate(&mut module, 0.0, vec![note(true, 0, 60), note(true, 1, 60)]), 1.0);
        assert_eq!(gate(&mut module, 0.0, vec![note(false, 0, 60)]), 1.0);
        assert_eq!(gate(&mut module, 0.0, vec![note(false, 1, 60)]), 0.0);
    }

    #[test]
    fn all_notes_off_and_all_sound_off_release_their_channel() {
        let mut module = MidiModule::default();
        gate(&mut module, 0.0, vec![note(true, 0, 60), note(true, 0, 64), note(true, 1, 67)]);
        // Another channel's All Notes Off leaves channel 1's notes held; its own releases them.
        assert_eq!(gate(&mut module, 0.0, vec![MidiEvent::cc(0, 123, 0)]), 1.0);
        assert_eq!(gate(&mut module, 0.0, vec![MidiEvent::cc(1, 123, 0)]), 0.0);
        gate(&mut module, 0.0, vec![note(true, 2, 60)]);
        assert_eq!(gate(&mut module, 0.0, vec![MidiEvent::cc(2, 120, 0)]), 0.0);
    }
}
