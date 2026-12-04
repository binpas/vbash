// SPDX-License-Identifier: GPL-3.0-only

//! GPU images of the engine's previews, and the control outputs' values. Each
//! bundle replaces the images it carries; replaced images free their textures
//! on the next render.

use std::{collections::HashMap, sync::Arc};

use gpui_kit::{RenderImage, Window};
use vbash_core::patch::ModuleId;
use vbash_engine::{MediaState, PortKey};

/// GPUI takes BGRA bytes, which the engine reads back.
pub(super) fn convert(image: image::RgbaImage) -> Arc<RenderImage> {
    Arc::new(RenderImage::new(vec![image::Frame::new(image)]))
}

#[derive(Default)]
pub(super) struct PreviewImages {
    ports: HashMap<PortKey, Arc<RenderImage>>,
    main_preview: Option<Arc<RenderImage>>,
    retired: Vec<Arc<RenderImage>>,
    /// Each control output's latest value.
    controls: HashMap<PortKey, f32>,
    media: Vec<(ModuleId, MediaState)>,
}

impl PreviewImages {
    /// Takes a bundle's previews and control values, and retires images of modules that are gone.
    pub fn update(&mut self, previews: Vec<(PortKey, image::RgbaImage)>, main_preview: Option<image::RgbaImage>,
        controls: Vec<(PortKey, f32)>, media: Vec<(ModuleId, MediaState)>, live: impl Fn(ModuleId) -> bool)
    {
        self.controls.clear();
        self.controls.extend(controls);
        self.media = media;
        for (key, image) in previews {
            if let Some(old) = self.ports.insert(key, convert(image)) { self.retired.push(old); }
        }
        if let Some(image) = main_preview {
            if let Some(old) = self.main_preview.replace(convert(image)) { self.retired.push(old); }
        }
        let gone: Vec<PortKey> = self.ports.keys().filter(|(id, _)| !live(*id)).copied().collect();
        for key in gone { self.retired.extend(self.ports.remove(&key)); }
    }

    pub fn retain_previews(&mut self, modules: bool, main: bool) {
        if !modules { self.retired.extend(self.ports.drain().map(|(_, image)| image)); }
        if !main { self.retired.extend(self.main_preview.take()); }
    }

    pub fn get(&self, key: PortKey) -> Option<Arc<RenderImage>> { self.ports.get(&key).cloned() }

    /// A control output's latest value.
    pub fn control(&self, key: PortKey) -> Option<f32> { self.controls.get(&key).copied() }

    pub fn media(&self, id: ModuleId) -> Option<MediaState> {
        self.media.iter().find_map(|&(module, state)| (module == id).then_some(state))
    }

    pub fn main_preview(&self) -> Option<Arc<RenderImage>> { self.main_preview.clone() }

    /// Frees the textures of replaced images.
    pub fn drop_retired(&mut self, window: &mut Window) {
        for image in self.retired.drain(..) {
            let _ = window.drop_image(image);
        }
    }
}
