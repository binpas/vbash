// SPDX-License-Identifier: GPL-3.0-only

//! The Text module. cosmic-text lays the text out and rasterises it into a
//! bitmap when the text, font, size, alignment or spacing change; a GPU pass
//! places, scales, rotates and reveals the bitmap every frame.

use std::{cell::Cell, sync::LazyLock};

use cosmic_text::{fontdb, Align, Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache};

use crate::gpu::{begin_pass, render_pipeline, sampler_entry, texture_entry, OutputTex, FIELD};

const TEXT_WGSL: &str = r#"
struct P { res: vec2f, bitmap: vec2f, center: vec2f, scale: f32, angle: f32, reveal: f32, lines: f32, line_h: f32, pad: f32 }
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var bitmap: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
struct V { @builtin(position) pos: vec4f, @location(0) uv: vec2f }
@vertex fn vs(@builtin(vertex_index) i: u32) -> V {
    let q = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    var v: V;
    v.pos = vec4f(q.x * 2.0 - 1.0, 1.0 - q.y * 2.0, 0.0, 1.0);
    v.uv = q;
    return v;
}
@fragment fn fs(v: V) -> @location(0) vec4f {
    // Pixels from the text centre (y down), turned back by the rotation, then scaled into the bitmap.
    let d = v.uv * p.res - p.center;
    let c = cos(p.angle);
    let s = sin(p.angle);
    let q = vec2f(c * d.x - s * d.y, s * d.x + c * d.y) / p.scale + p.bitmap * 0.5;
    if (any(q < vec2f(0.0)) || any(q > p.bitmap)) { return vec4f(0.0, 0.0, 0.0, 1.0); }
    // Reveal line by line, each from left to right.
    let line = clamp(floor((q.y - p.pad) / p.line_h), 0.0, p.lines - 1.0);
    let shown = clamp(p.reveal * p.lines - line, 0.0, 1.0);
    if (shown < 1.0 && q.x - p.pad > shown * (p.bitmap.x - 2.0 * p.pad)) { return vec4f(0.0, 0.0, 0.0, 1.0); }
    let cover = textureSampleLevel(bitmap, samp, q / p.bitmap, 0.0).r;
    return vec4f(cover, cover, cover, 1.0);
}
"#;

/// Draws per frame: every module may be a Text, and each draws once; the arena holds one uniform slot per draw.
const SLOTS: u64 = vbash_core::patch::MAX_MODULES as u64;
const SLOT: u64 = 256;
const UNIFORM: u64 = 48;
/// The largest bitmap side; bigger text rasterises smaller and scales up on the GPU.
const MAX_BITMAP: f32 = 4096.0;

/// The installed font families, read once.
static FAMILIES: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    let mut names: Vec<String> = db.faces().filter_map(|face| face.families.first().map(|(name, _)| name.clone())).collect();
    names.sort_unstable_by_key(|n| n.to_lowercase());
    names.dedup();
    names
});

/// The font families installed, for the Font setting.
pub fn font_families() -> &'static [String] { &FAMILIES }

/// The system fonts and the glyph cache, shared by every Text module.
pub struct Fonts {
    system: FontSystem,
    cache: SwashCache,
}

impl Fonts {
    pub fn new() -> Self { Self { system: FontSystem::new(), cache: SwashCache::new() } }
}

/// What a Text module shows this frame. Lengths are pixels of the engine image.
pub struct TextParams<'a> {
    pub text: &'a str,
    /// A family name; empty for the default sans-serif.
    pub font: &'a str,
    /// The size the bitmap rasterises at: the Size knob.
    pub raster_size: f32,
    /// The size it shows at: the Size knob with its CV.
    pub size: f32,
    pub align: usize,
    pub spacing: f32,
    /// The text centre, from the top left.
    pub center: [f32; 2],
    /// Counterclockwise, in turns.
    pub rotate: f32,
    pub reveal: f32,
}

#[derive(Clone, PartialEq)]
struct RasterKey {
    text: String,
    font: String,
    size: u32,
    align: usize,
    spacing: u32,
}

/// A rasterised text: the bitmap and its line layout.
struct Raster {
    bitmap: OutputTex,
    /// The size it was rasterised at.
    size: f32,
    lines: f32,
    line_h: f32,
    pad: f32,
}

/// One Text module: its outputs and its last rasterised text.
pub struct TextInst {
    pub out: OutputTex,
    pub mask: OutputTex,
    key: Option<RasterKey>,
    raster: Option<Raster>,
}

impl TextInst {
    pub fn new(device: &wgpu::Device, size: [u32; 2]) -> Self {
        Self { out: OutputTex::field(device, size), mask: OutputTex::field(device, size), key: None, raster: None }
    }
}

/// Lays out `text` at `size` pixels and rasterises it: white coverage on black, with `pad` pixels around.
fn rasterise(fonts: &mut Fonts, key: &RasterKey) -> Option<(Vec<u8>, [u32; 2], f32, f32, f32, f32)> {
    let mut size = key.size as f32;
    let spacing = f32::from_bits(key.spacing);
    let family = if key.font.is_empty() { Family::SansSerif } else { Family::Name(&key.font) };
    let align = [Align::Left, Align::Center, Align::Right][key.align.min(2)];
    loop {
        let mut buffer = Buffer::new(&mut fonts.system, Metrics::new(size, size * spacing));
        buffer.set_size(None, None);
        buffer.set_text(&key.text, &Attrs::new().family(family), Shaping::Advanced, Some(align));
        buffer.shape_until_scroll(&mut fonts.system, false);
        // Lines align within the widest one, so lay out again at its width.
        let width = buffer.layout_runs().map(|run| run.line_w).fold(0.0, f32::max).ceil();
        buffer.set_size(Some(width.max(1.0)), None);
        buffer.shape_until_scroll(&mut fonts.system, false);
        let lines = buffer.layout_runs().count();
        let line_h = size * spacing;
        let pad = (size * 0.25).ceil();
        let w = width + 2.0 * pad;
        let h = lines.max(1) as f32 * line_h + 2.0 * pad;
        if w.max(h) > MAX_BITMAP {
            size *= MAX_BITMAP / w.max(h) * 0.99;
            continue;
        }
        if lines == 0 || width < 1.0 { return None; }
        let [bw, bh] = [w as u32, h.ceil() as u32];
        let mut pixels = vec![0u8; (bw * bh * 4) as usize];
        buffer.draw(&mut fonts.system, &mut fonts.cache, Color::rgb(255, 255, 255), |x, y, gw, gh, color| {
            for py in y..y + gh as i32 {
                for px in x..x + gw as i32 {
                    let (px, py) = (px + pad as i32, py + pad as i32);
                    if px < 0 || py < 0 || px >= bw as i32 || py >= bh as i32 { continue; }
                    let at = ((py as u32 * bw + px as u32) * 4) as usize;
                    let a = pixels[at].max(color.a());
                    pixels[at..at + 4].copy_from_slice(&[a, a, a, 255]);
                }
            }
        });
        return Some((pixels, [bw, bh], size, lines as f32, line_h, pad));
    }
}

/// The GPU pass that draws rasterised text.
pub struct TextPass {
    device: wgpu::Device,
    queue: wgpu::Queue,
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    arena: wgpu::Buffer,
    cursor: Cell<u64>,
}

impl TextPass {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, sampler: &wgpu::Sampler) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("text"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(UNIFORM) },
                    count: None,
                },
                texture_entry(1, wgpu::TextureViewDimension::D2),
                sampler_entry(2),
            ],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("text"), source: wgpu::ShaderSource::Wgsl(TEXT_WGSL.into()) });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("text"), bind_group_layouts: &[Some(&layout)], immediate_size: 0,
        });
        let pipeline = render_pipeline(device, &pipeline_layout, &module, ("vs", "fs"), &[FIELD], None, "text");
        let arena = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("text uniforms"), size: SLOTS * SLOT, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self { device: device.clone(), queue: queue.clone(), layout, pipeline, sampler: sampler.clone(), arena, cursor: Cell::new(0) }
    }

    pub fn begin_frame(&self) { self.cursor.set(0); }

    /// Rasterises the text again if it changed, then draws it into the module's `out` and `mask`.
    pub fn run(&self, encoder: &mut wgpu::CommandEncoder, fonts: &mut Fonts, inst: &mut TextInst, p: &TextParams<'_>) {
        let key = RasterKey { text: p.text.to_owned(), font: p.font.to_owned(), size: p.raster_size.round().max(1.0) as u32,
            align: p.align, spacing: p.spacing.to_bits() };
        if inst.key.as_ref() != Some(&key) {
            inst.raster = rasterise(fonts, &key).map(|(pixels, size, raster_size, lines, line_h, pad)| {
                let bitmap = OutputTex::upload(&self.device, size);
                bitmap.write_rgba(&self.queue, &pixels, size[0] * 4);
                Raster { bitmap, size: raster_size, lines, line_h, pad }
            });
            inst.key = Some(key);
        }
        let at = self.cursor.get();
        let Some(raster) = inst.raster.as_ref().filter(|_| at < SLOTS * SLOT) else {
            crate::gpu::clear(encoder, &inst.out.view, 0.0);
            crate::gpu::clear(encoder, &inst.mask.view, 0.0);
            return;
        };
        self.cursor.set(at + SLOT);
        let res = inst.out.size;
        let uniform = [res[0] as f32, res[1] as f32, raster.bitmap.size[0] as f32, raster.bitmap.size[1] as f32,
            p.center[0], p.center[1], p.size / raster.size, p.rotate * std::f32::consts::TAU, p.reveal, raster.lines, raster.line_h,
            raster.pad];
        self.queue.write_buffer(&self.arena, at, bytemuck::cast_slice(&uniform));
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("text"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &self.arena, offset: 0, size: wgpu::BufferSize::new(UNIFORM) }) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&raster.bitmap.view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        {
            let mut pass = begin_pass(encoder, &[&inst.out.view], wgpu::LoadOp::Clear(wgpu::Color::BLACK));
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &group, &[at as u32]);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_texture(inst.out.texture.as_image_copy(), inst.mask.texture.as_image_copy(), inst.out.texture.size());
    }
}
