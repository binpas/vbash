// SPDX-License-Identifier: GPL-3.0-only

use std::collections::BTreeMap;

use vbash_core::{def::{clip_key, CLIPS}, timeline::Timeline};

use super::{timeline::Player, SourceFrame, SourceModule};
use crate::gpu::{clear, OutputTex};
use crate::MediaAction;

/// The Clip slot: 0 stops, 1 to 8 play that clip.
const CLIP: usize = 2;

/// Slots: speed, fit, clip. Inputs: play, restart. Outputs: out, sound, end.
pub struct ClipBank {
    paths: [String; CLIPS],
    active: usize,
    player: Option<Player>,
}

impl ClipBank {
    pub fn new(settings: &BTreeMap<String, String>) -> Self {
        let paths = std::array::from_fn(|k| settings.get(&clip_key(k)).cloned().unwrap_or_default());
        Self { paths, active: 0, player: None }
    }

    fn select(&mut self, clip: usize) {
        self.active = clip;
        self.player = clip.checked_sub(1).and_then(|k| self.paths.get(k)).filter(|path| !path.is_empty())
            .map(|path| Player::new(Timeline::single(path)));
    }
}

impl SourceModule for ClipBank {
    fn prepare(&mut self, frame: &SourceFrame<'_>, encoder: &mut wgpu::CommandEncoder, values: &[f32],
        inputs: &[Option<f32>], out: &OutputTex, controls: &mut [f32]) -> Result<(), String> {
        let want = (values[CLIP].round().max(0.0) as usize).min(CLIPS);
        if want != self.active { self.select(want); }
        if let Some(player) = &mut self.player { return player.prepare(frame, encoder, &values[..CLIP], inputs, out, controls); }
        controls.fill(0.0);
        clear(encoder, &out.view, 0.0);
        Ok(())
    }

    fn sound(&mut self, out: &mut [[f32; 2]]) {
        if let Some(player) = &mut self.player { player.sound(out); }
        else { out.fill([0.0; 2]); }
    }

    fn take_offline_error(&mut self) -> Option<String> {
        self.player.as_mut().and_then(SourceModule::take_offline_error)
    }

    fn restart(&mut self) {
        if let Some(player) = &mut self.player { player.restart(); }
    }

    fn restarted(&self) -> bool { self.player.as_ref().is_none_or(SourceModule::restarted) }

    fn media_action(&mut self, action: MediaAction) {
        if let Some(player) = &mut self.player { player.media_action(action); }
    }

    fn set_clip(&mut self, index: usize, path: &str) {
        let Some(current) = self.paths.get_mut(index) else { return };
        path.clone_into(current);
        if index + 1 == self.active { self.select(self.active); }
    }
}
