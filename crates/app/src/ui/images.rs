// SPDX-License-Identifier: GPL-3.0-only

//! GPU images of the engine's previews, and the control outputs' values. Each
//! bundle replaces the images it carries; replaced images that a frame painted
//! free their textures on the next render.

use std::{collections::HashMap, iter, mem, sync::Arc};

use gpui_kit::{RenderImage, Window};
use vbash_core::patch::ModuleId;
use vbash_engine::{MediaState, PortKey};

/// GPUI takes BGRA bytes, which the engine reads back.
pub(super) fn convert(image: image::RgbaImage) -> Arc<RenderImage> {
    Arc::new(RenderImage::new(vec![image::Frame::new(image)]))
}

/// The image a window shows, and whether a frame painted it. Only a painted image has a texture to free; a window
/// that is not drawn (hidden, minimized) must not keep the images it never painted.
#[derive(Default)]
pub(super) struct Shown {
    image: Option<Arc<RenderImage>>,
    painted: bool,
}

impl Shown {
    /// Shows `image` instead; the old one comes back when it has a texture to free.
    pub fn replace(&mut self, image: Arc<RenderImage>) -> Option<Arc<RenderImage>> {
        let old = self.image.replace(image);
        mem::replace(&mut self.painted, false).then_some(old).flatten()
    }

    /// Takes the image away; it comes back when it has a texture to free.
    pub fn release(&mut self) -> Option<Arc<RenderImage>> {
        let old = self.image.take();
        mem::replace(&mut self.painted, false).then_some(old).flatten()
    }

    /// Marks the image as drawn by the frame now rendering.
    pub fn mark_painted(&mut self) { self.painted = self.image.is_some(); }

    /// The image, which the frame now painting will draw.
    pub fn paint(&mut self) -> Option<Arc<RenderImage>> {
        self.mark_painted();
        self.image.clone()
    }

    pub fn image(&self) -> Option<Arc<RenderImage>> { self.image.clone() }
}

#[derive(Default)]
pub(super) struct PreviewImages {
    ports: HashMap<PortKey, Shown>,
    main_preview: Shown,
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
            self.retired.extend(self.ports.entry(key).or_default().replace(convert(image)));
        }
        if let Some(image) = main_preview {
            self.retired.extend(self.main_preview.replace(convert(image)));
        }
        let gone: Vec<PortKey> = self.ports.keys().filter(|(id, _)| !live(*id)).copied().collect();
        for key in gone { self.retired.extend(self.ports.remove(&key).and_then(|mut shown| shown.release())); }
    }

    pub fn retain_previews(&mut self, modules: bool, main: bool) {
        if !modules { self.retired.extend(self.ports.drain().filter_map(|(_, mut shown)| shown.release())); }
        if !main { self.retired.extend(self.main_preview.release()); }
    }

    pub fn get(&self, key: PortKey) -> Option<Arc<RenderImage>> { self.ports.get(&key).and_then(Shown::image) }

    /// A control output's latest value.
    pub fn control(&self, key: PortKey) -> Option<f32> { self.controls.get(&key).copied() }

    pub fn media(&self, id: ModuleId) -> Option<MediaState> {
        self.media.iter().find_map(|&(module, state)| (module == id).then_some(state))
    }

    pub fn main_preview(&self) -> Option<Arc<RenderImage>> { self.main_preview.image() }

    /// The frame about to render draws every image held now.
    fn mark_painted(&mut self) {
        for shown in self.ports.values_mut().chain(iter::once(&mut self.main_preview)) { shown.mark_painted(); }
    }

    /// Frees the textures of replaced images, and marks the current ones painted by this frame.
    pub fn drop_retired(&mut self, window: &mut Window) {
        for image in self.retired.drain(..) {
            let _ = window.drop_image(image);
        }
        self.mark_painted();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> image::RgbaImage { image::RgbaImage::new(2, 2) }

    fn update(images: &mut PreviewImages) {
        images.update(vec![((ModuleId(1), 0), frame())], Some(frame()), Vec::new(), Vec::new(), |_| true);
    }

    #[test]
    fn replaced_previews_are_retired_only_after_a_frame_painted_them() {
        let mut images = PreviewImages::default();
        // A window that is not drawn receives bundles without ever rendering.
        for _ in 0..100 { update(&mut images); }
        assert!(images.retired.is_empty());

        images.mark_painted();
        update(&mut images);
        // The module's preview and the main preview each had a texture; their successors have none yet.
        assert_eq!(images.retired.len(), 2);
        update(&mut images);
        assert_eq!(images.retired.len(), 2);

        // Previews turned off free only what was painted.
        images.mark_painted();
        images.retain_previews(false, false);
        assert_eq!(images.retired.len(), 4);
        assert!(images.get((ModuleId(1), 0)).is_none() && images.main_preview().is_none());
    }
}
