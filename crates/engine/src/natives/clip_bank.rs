// SPDX-License-Identifier: GPL-3.0-only

use std::collections::BTreeMap;

use vbash_core::def::{clip_key, CLIPS};

use super::{media::Media, SourceModule};
use crate::gpu::{clear, Gpu, OutputTex};
use crate::MediaAction;

/// The Clip slot: 0 stops, 1 to 8 play that clip.
const CLIP: usize = 2;

/// Slots: speed, fit, clip. Inputs: play, restart. Outputs: out, sound, end; the active clip drives them all.
pub struct ClipBank {
    clips: Vec<Media>,
    /// 0 while stopped, else the clip number.
    active: usize,
}

impl ClipBank {
    pub fn new(settings: &BTreeMap<String, String>) -> Self {
        let clips = (0..CLIPS).map(|k| Media::new(settings.get(&clip_key(k)).map_or("", String::as_str))).collect();
        Self { clips, active: 0 }
    }

    fn current(&mut self) -> Option<&mut Media> { self.active.checked_sub(1).map(|k| &mut self.clips[k]) }
}

impl SourceModule for ClipBank {
    fn prepare(&mut self, gpu: &Gpu, encoder: &mut wgpu::CommandEncoder, values: &[f32], inputs: &[Option<f32>],
        out: &OutputTex, controls: &mut [f32]) -> Result<(), String> {
        let want = (values[CLIP].round().max(0.0) as usize).min(CLIPS);
        if want != self.active {
            if let Some(old) = self.current() { old.pause(); }
            self.active = want;
            if let Some(new) = self.current() { new.restart(); }
        }
        match self.current() {
            None => {
                controls.fill(0.0);
                clear(encoder, &out.view, 0.0);
                Ok(())
            }
            Some(clip) => clip.prepare(gpu, encoder, &values[..CLIP], inputs, out, controls),
        }
    }

    fn sound(&mut self, out: &mut [[f32; 2]]) {
        match self.current() {
            Some(clip) => clip.sound(out),
            None => out.fill([0.0; 2]),
        }
    }

    fn restart(&mut self) {
        if let Some(clip) = self.current() { clip.restart(); }
    }

    fn restarted(&self) -> bool { self.active.checked_sub(1).is_none_or(|k| self.clips[k].restarted()) }

    fn media_action(&mut self, action: MediaAction) {
        if let Some(clip) = self.current() { clip.media_action(action); }
    }

    fn set_clip(&mut self, index: usize, path: &str) {
        let Some(clip) = self.clips.get_mut(index) else { return };
        *clip = Media::new(path);
        if index + 1 == self.active { clip.restart(); }
    }
}
