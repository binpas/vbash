// SPDX-License-Identifier: GPL-3.0-only

//! GPU-to-CPU copies of BGRA textures through mappable staging buffers.
//! Two sets alternate, so a frame's copies map while the next frame renders.

use std::{collections::HashMap, sync::{atomic::{AtomicBool, AtomicUsize, Ordering}, Arc}};

use vbash_core::patch::ModuleId;

use crate::PortKey;

/// One staging buffer for up to `size` pixels of a BGRA texture.
pub struct Readback {
    buffer: wgpu::Buffer,
    size: [u32; 2],
    row: u32,
}

fn padded_row(width: u32) -> u32 {
    (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT
}

impl Readback {
    pub fn new(device: &wgpu::Device, size: [u32; 2]) -> Self {
        let row = padded_row(size[0]);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: u64::from(row) * u64::from(size[1].max(1)),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self { buffer, size, row }
    }

    /// Copies the top `rows` rows of `texture`.
    fn copy(&self, encoder: &mut wgpu::CommandEncoder, texture: &wgpu::Texture, rows: u32) {
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &self.buffer, layout: wgpu::TexelCopyBufferLayout {
                offset: 0, bytes_per_row: Some(self.row), rows_per_image: None } },
            wgpu::Extent3d { width: self.size[0], height: rows, depth_or_array_layers: 1 },
        );
    }

    fn map(&self, pending: &Arc<Ticket>) {
        pending.remaining.fetch_add(1, Ordering::AcqRel);
        let ticket = pending.clone();
        self.buffer.map_async(wgpu::MapMode::Read, .., move |result| {
            if result.is_err() { ticket.failed.store(true, Ordering::Release); }
            ticket.remaining.fetch_sub(1, Ordering::AcqRel);
        });
    }

    /// The top `rows` rows without row padding; unmaps the buffer.
    fn read(&self, rows: u32) -> Option<image::RgbaImage> {
        let width = (self.size[0] * 4) as usize;
        let pixels = {
            let view = self.buffer.get_mapped_range(..).ok()?;
            let mut pixels = Vec::with_capacity(width * rows as usize);
            for row in view.chunks(self.row as usize).take(rows as usize) { pixels.extend_from_slice(&row[..width]); }
            pixels
        };
        self.buffer.unmap();
        image::RgbaImage::from_raw(self.size[0], rows, pixels)
    }
}

#[derive(Default)]
struct Ticket {
    remaining: AtomicUsize,
    failed: AtomicBool,
}

/// What one frame copied into a set.
pub struct Copied {
    pub frame: u64,
    rendered: std::time::Instant,
    /// The preview tiles in atlas order.
    pub keys: Vec<PortKey>,
    atlas_rows: u32,
    preview: bool,
    /// The full-resolution outputs, main first.
    outputs: Vec<ModuleId>,
    /// The unwarped main image for the recorder was copied.
    recorded: bool,
    ticket: Arc<Ticket>,
}

/// The images of one frame.
pub struct Images {
    pub frame: u64,
    /// When the frame rendered.
    pub rendered: std::time::Instant,
    pub previews: Vec<(PortKey, image::RgbaImage)>,
    pub main_preview: Option<image::RgbaImage>,
    /// Full-resolution images by Output module, main first.
    pub outputs: Vec<(ModuleId, image::RgbaImage)>,
    /// The unwarped main image, when the main output window is warped and a recording runs.
    pub recorded: Option<image::RgbaImage>,
}

/// The preview atlas layout.
pub const TILE: [u32; 2] = [160, 90];
pub const TILES_PER_ROW: u32 = 16;
pub const ATLAS: [u32; 2] = [TILE[0] * TILES_PER_ROW, TILE[1] * 16];
pub const MAIN_PREVIEW: [u32; 2] = [480, 270];

pub fn tile_rect(index: usize) -> [u32; 4] {
    let index = index as u32;
    [index % TILES_PER_ROW * TILE[0], index / TILES_PER_ROW * TILE[1], TILE[0], TILE[1]]
}

pub struct ReadbackSet {
    atlas: Option<Readback>,
    preview: Option<Readback>,
    outputs: HashMap<ModuleId, Readback>,
    record: Option<Readback>,
    copied: Option<Copied>,
}

/// What to copy this frame.
pub struct Request<'a> {
    pub frame: u64,
    pub rendered: std::time::Instant,
    /// The atlas and its tile keys, on preview frames.
    pub atlas: Option<(&'a wgpu::Texture, Vec<PortKey>)>,
    pub preview: Option<&'a wgpu::Texture>,
    /// Full-resolution output textures and their size, main first.
    pub outputs: Vec<(ModuleId, &'a wgpu::Texture, [u32; 2])>,
    /// The unwarped main image for the recorder, while the main output's window image is warped.
    pub recorded: Option<(&'a wgpu::Texture, [u32; 2])>,
}

impl ReadbackSet {
    pub fn new() -> Self {
        Self { atlas: None, preview: None, outputs: HashMap::new(), record: None, copied: None }
    }

    pub fn busy(&self) -> bool { self.copied.is_some() }

    /// Records the copies and returns whether there is anything to map after submit.
    pub fn copy(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, request: Request<'_>) -> bool {
        let mut atlas_rows = 0;
        let mut keys = Vec::new();
        if let Some((texture, tiles)) = request.atlas {
            let rows = (tiles.len() as u32).div_ceil(TILES_PER_ROW) * TILE[1];
            if rows > 0 {
                self.atlas.get_or_insert_with(|| Readback::new(device, ATLAS)).copy(encoder, texture, rows);
            }
            atlas_rows = rows;
            keys = tiles;
        }
        if let Some(texture) = request.preview {
            self.preview.get_or_insert_with(|| Readback::new(device, MAIN_PREVIEW)).copy(encoder, texture, MAIN_PREVIEW[1]);
        }
        // Buffers of outputs no longer read back go, so closing the windows frees them.
        self.outputs.retain(|id, _| request.outputs.iter().any(|(o, _, _)| o == id));
        for &(id, texture, size) in &request.outputs {
            let buffer = self.outputs.entry(id).or_insert_with(|| Readback::new(device, size));
            if buffer.size != size { *buffer = Readback::new(device, size); }
            buffer.copy(encoder, texture, size[1]);
        }
        if let Some((texture, size)) = request.recorded {
            let buffer = self.record.get_or_insert_with(|| Readback::new(device, size));
            if buffer.size != size { *buffer = Readback::new(device, size); }
            buffer.copy(encoder, texture, size[1]);
        }
        if atlas_rows == 0 && request.preview.is_none() && request.outputs.is_empty() && request.recorded.is_none() { return false; }
        self.copied = Some(Copied { frame: request.frame, rendered: request.rendered, keys, atlas_rows, preview: request.preview.is_some(),
            outputs: request.outputs.iter().map(|(id, _, _)| *id).collect(), recorded: request.recorded.is_some(),
            ticket: Arc::default() });
        true
    }

    /// Starts mapping what [`ReadbackSet::copy`] recorded.
    pub fn map(&self) {
        let Some(copied) = &self.copied else { return };
        if copied.atlas_rows > 0 { self.atlas.as_ref().expect("atlas copied").map(&copied.ticket); }
        if copied.preview { self.preview.as_ref().expect("preview copied").map(&copied.ticket); }
        for id in &copied.outputs { if let Some(buffer) = self.outputs.get(id) { buffer.map(&copied.ticket); } }
        if copied.recorded && let Some(buffer) = &self.record { buffer.map(&copied.ticket); }
    }

    pub fn copied_frame(&self) -> Option<u64> { self.copied.as_ref().map(|c| c.frame) }

    /// Frees the full-resolution buffers that nothing asks for any more: the Output buffers unless `outputs`, the
    /// recorder's unwarped one unless `record`. A set with copies in flight keeps them.
    pub fn release(&mut self, outputs: bool, record: bool) {
        if self.copied.is_some() { return; }
        if !outputs { self.outputs.clear(); }
        if !record { self.record = None; }
    }

    /// Releases disabled preview buffers without copying pixels once their maps finish.
    fn collect_preview(buffer: &mut Option<Readback>, rows: u32, enabled: bool) -> Option<image::RgbaImage> {
        if !enabled {
            if let Some(buffer) = buffer.take() && rows > 0 { buffer.buffer.unmap(); }
            return None;
        }
        if rows == 0 { return None; }
        buffer.as_ref()?.read(rows)
    }

    /// The images, once every buffer mapped.
    pub fn collect(&mut self, modules: bool, main: bool) -> Option<Images> {
        if self.copied.as_ref().is_some_and(|c| c.ticket.remaining.load(Ordering::Acquire) > 0) { return None; }
        let copied = self.copied.take();
        let atlas_rows = copied.as_ref().map_or(0, |c| c.atlas_rows);
        let preview_rows = if copied.as_ref().is_some_and(|c| c.preview) { MAIN_PREVIEW[1] } else { 0 };
        let atlas = Self::collect_preview(&mut self.atlas, atlas_rows, modules);
        let main_preview = Self::collect_preview(&mut self.preview, preview_rows, main);
        let copied = copied?;
        let failed = copied.ticket.failed.load(Ordering::Acquire);
        let outputs = copied.outputs.iter().filter_map(|id| {
            let buffer = self.outputs.get(id)?;
            Some((*id, buffer.read(buffer.size[1])?))
        }).collect();
        let recorded = self.record.as_ref().filter(|_| copied.recorded).and_then(|buffer| buffer.read(buffer.size[1]));
        if failed { return None; }
        let previews = match atlas {
            Some(atlas) => copied.keys.iter().enumerate().map(|(k, key)| {
                let [x, y, w, h] = tile_rect(k);
                (*key, image::imageops::crop_imm(&atlas, x, y, w, h).to_image())
            }).collect(),
            None => Vec::new(),
        };
        Some(Images { frame: copied.frame, rendered: copied.rendered, previews, main_preview, outputs, recorded })
    }
}
