// SPDX-License-Identifier: GPL-3.0-only

//! The engine's wgpu device, its textures, and the blitter that fits one
//! texture into another.

use std::{cell::Cell, sync::atomic::{AtomicU64, Ordering}};

use wgpu::util::DeviceExt as _;

/// The format of every cable: an unclamped voltage field.
pub const FIELD: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

static SERIAL: AtomicU64 = AtomicU64::new(1);

/// A new texture identity for bind group caches.
pub fn next_serial() -> u64 { SERIAL.fetch_add(1, Ordering::Relaxed) }

/// A texture with its default view. The serial tells textures apart for bind group caches.
pub struct OutputTex {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub size: [u32; 2],
    pub serial: u64,
}

impl OutputTex {
    pub fn new(device: &wgpu::Device, size: [u32; 2], format: wgpu::TextureFormat, usage: wgpu::TextureUsages, label: &str) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: size[0].max(1), height: size[1].max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Self { texture, view, size, serial: next_serial() }
    }

    /// An engine-resolution cable texture.
    pub fn field(device: &wgpu::Device, size: [u32; 2]) -> Self {
        Self::new(device, size, FIELD, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST, "field")
    }

    /// An uploaded 8-bit image.
    pub fn upload(device: &wgpu::Device, size: [u32; 2]) -> Self {
        Self::new(device, size, wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST, "upload")
    }

    pub fn target(&self) -> Target<'_> {
        Target { view: &self.view, format: self.texture.format(), size: self.size }
    }

    pub fn write_rgba(&self, queue: &wgpu::Queue, data: &[u8], bytes_per_row: u32) {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &self.texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            data,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bytes_per_row), rows_per_image: None },
            wgpu::Extent3d { width: self.size[0], height: self.size[1], depth_or_array_layers: 1 },
        );
    }
}

/// Where a blit draws.
#[derive(Clone, Copy)]
pub struct Target<'a> {
    pub view: &'a wgpu::TextureView,
    pub format: wgpu::TextureFormat,
    pub size: [u32; 2],
}

/// How a source fills a target of another aspect ratio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit { Stretch, Contain, Cover }

impl Fit {
    /// The choice index of a `fit` param: stretch, contain, cover.
    pub fn from_choice(value: f32) -> Self {
        match value.round() as i32 { 0 => Self::Stretch, 1 => Self::Contain, _ => Self::Cover }
    }

    /// UV scale and offset that map target UVs onto source UVs.
    fn transform(self, src: [u32; 2], dst: [u32; 2]) -> [f32; 4] {
        let ratio = |s: [u32; 2]| s[0].max(1) as f32 / s[1].max(1) as f32;
        let (a_src, a_dst) = (ratio(src), ratio(dst));
        let wide = a_src > a_dst;
        let scale = match self {
            Self::Stretch => [1.0, 1.0],
            Self::Contain if wide => [1.0, a_src / a_dst],
            Self::Contain => [a_dst / a_src, 1.0],
            Self::Cover if wide => [a_dst / a_src, 1.0],
            Self::Cover => [1.0, a_src / a_dst],
        };
        [scale[0], scale[1], 0.5 - 0.5 * scale[0], 0.5 - 0.5 * scale[1]]
    }
}

/// The fullscreen-triangle vertex stage `vs`, with `uv` 0..1 and y down.
macro_rules! fullscreen_vs {
    () => { r#"
struct V { @builtin(position) pos: vec4f, @location(0) uv: vec2f }
@vertex fn vs(@builtin(vertex_index) i: u32) -> V {
    let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    var v: V;
    v.pos = vec4f(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
    v.uv = p;
    return v;
}
"# };
}
pub(crate) use fullscreen_vs;

const BLIT_WGSL: &str = concat!(fullscreen_vs!(), r#"
// grade.w selects grading (1), a plain copy (0), or an alpha layer (-opacity).
struct Fit { scale: vec2f, offset: vec2f, grade: vec4f }
@group(0) @binding(0) var<uniform> fit: Fit;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@fragment fn fs(v: V) -> @location(0) vec4f {
    let uv = v.uv * fit.scale + fit.offset;
    if (any(uv < vec2f(0.0)) || any(uv > vec2f(1.0))) {
        return vec4f(0.0, 0.0, 0.0, select(1.0, 0.0, fit.grade.w < 0.0));
    }
    let texel = textureSampleLevel(src, samp, uv, 0.0);
    var c = texel.rgb;
    if (fit.grade.w > 0.5) {
        // Turn the hue in YIQ, then set saturation and brightness.
        let y = dot(c, vec3f(0.299, 0.587, 0.114));
        let iq = vec2f(dot(c, vec3f(0.596, -0.274, -0.322)), dot(c, vec3f(0.211, -0.523, 0.312)));
        let a = fit.grade.y * 6.283185307179586;
        let t = vec2f(iq.x * cos(a) - iq.y * sin(a), iq.x * sin(a) + iq.y * cos(a)) * fit.grade.z;
        c = max(vec3f(y + 0.956 * t.x + 0.621 * t.y, y - 0.272 * t.x - 0.647 * t.y, y - 1.106 * t.x + 1.703 * t.y), vec3f(0.0))
            * fit.grade.x;
    }
    return vec4f(c, select(1.0, texel.a * -fit.grade.w, fit.grade.w < 0.0));
}
"#);

/// Uniform slots per frame; each blit takes one.
const BLIT_SLOTS: u64 = 1024;
const SLOT: u64 = 256;
/// The blit uniform: the fit transform and the grade.
const UNIFORM: u64 = 32;

/// Fits a texture into a target, one pipeline per target format.
pub struct Blitter {
    device: wgpu::Device,
    queue: wgpu::Queue,
    layout: wgpu::BindGroupLayout,
    pipelines: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    over: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    arena: wgpu::Buffer,
    cursor: Cell<u64>,
}

impl Blitter {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue, sampler: &wgpu::Sampler) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blit"),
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
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("blit"), source: wgpu::ShaderSource::Wgsl(BLIT_WGSL.into()) });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blit"), bind_group_layouts: &[Some(&layout)], immediate_size: 0,
        });
        let pipelines = [FIELD, wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureFormat::Bgra8Unorm].into_iter().map(|format| {
            (format, render_pipeline(device, &pipeline_layout, &module, ("vs", "fs"), &[format], None, "blit"))
        }).collect();
        let over = render_pipeline(device, &pipeline_layout, &module, ("vs", "fs"), &[FIELD],
            Some(wgpu::BlendState::ALPHA_BLENDING), "layer");
        let arena = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("blit uniforms"), size: BLIT_SLOTS * SLOT, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self { device: device.clone(), queue: queue.clone(), layout, pipelines, over, sampler: sampler.clone(), arena, cursor: Cell::new(0) }
    }

    pub fn begin_frame(&self) { self.cursor.set(0); }

    /// Draws `src` into `dst`. With a `rect` (x, y, w, h) it draws only there
    /// and keeps the rest of the target; without one it covers the target.
    pub fn blit(&self, encoder: &mut wgpu::CommandEncoder, src: &wgpu::TextureView, src_size: [u32; 2], dst: Target<'_>,
        rect: Option<[u32; 4]>, fit: Fit)
    {
        self.draw(encoder, src, src_size, dst, rect, fit, [1.0, 0.0, 1.0, 0.0]);
    }

    /// Stretches `src` over `dst` with brightness, a hue turn (−0.5..0.5) and saturation.
    pub fn blit_graded(&self, encoder: &mut wgpu::CommandEncoder, src: &wgpu::TextureView, src_size: [u32; 2], dst: Target<'_>,
        [brightness, hue, saturation]: [f32; 3])
    {
        let identity = brightness == 1.0 && hue == 0.0 && saturation == 1.0;
        self.draw(encoder, src, src_size, dst, None, Fit::Stretch, [brightness, hue, saturation, if identity { 0.0 } else { 1.0 }]);
    }

    /// Alpha-composites a fitted layer over the existing field; letterboxing is transparent.
    pub fn layer(&self, encoder: &mut wgpu::CommandEncoder, src: &OutputTex, dst: Target<'_>, fit: Fit, opacity: f32) {
        if opacity > 0.0 { self.draw(encoder, &src.view, src.size, dst, None, fit, [0.0, 0.0, 0.0, -opacity]); }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw(&self, encoder: &mut wgpu::CommandEncoder, src: &wgpu::TextureView, src_size: [u32; 2], dst: Target<'_>,
        rect: Option<[u32; 4]>, fit: Fit, grade: [f32; 4])
    {
        let layer = grade[3] < 0.0;
        let pipeline = if layer { &self.over } else {
            let Some((_, pipeline)) = self.pipelines.iter().find(|(f, _)| *f == dst.format) else { return };
            pipeline
        };
        let offset = self.cursor.get();
        if offset >= BLIT_SLOTS * SLOT { return; }
        self.cursor.set(offset + SLOT);
        let area = rect.unwrap_or([0, 0, dst.size[0], dst.size[1]]);
        let [a, b, c, d] = fit.transform(src_size, [area[2], area[3]]);
        self.queue.write_buffer(&self.arena, offset, bytemuck::cast_slice(&[a, b, c, d, grade[0], grade[1], grade[2], grade[3]]));
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blit"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &self.arena, offset: 0, size: wgpu::BufferSize::new(UNIFORM) }) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(src) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        let load = if layer || rect.is_some() { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(wgpu::Color::BLACK) };
        let mut pass = begin_pass(encoder, &[dst.view], load);
        pass.set_viewport(area[0] as f32, area[1] as f32, area[2] as f32, area[3] as f32, 0.0, 1.0);
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[offset as u32]);
        pass.draw(0..3, 0..1);
    }
}

pub fn texture_entry(binding: u32, dimension: wgpu::TextureViewDimension) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: dimension,
            multisampled: false },
        count: None,
    }
}

pub fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

pub fn render_pipeline(device: &wgpu::Device, layout: &wgpu::PipelineLayout, module: &wgpu::ShaderModule,
    (vs, fs): (&str, &str), formats: &[wgpu::TextureFormat], blend: Option<wgpu::BlendState>, label: &str) -> wgpu::RenderPipeline
{
    let targets: Vec<_> = formats.iter().map(|&format| Some(wgpu::ColorTargetState {
        format, blend, write_mask: wgpu::ColorWrites::ALL,
    })).collect();
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState { module, entry_point: Some(vs), compilation_options: Default::default(), buffers: &[] },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState { module, entry_point: Some(fs), compilation_options: Default::default(), targets: &targets }),
        multiview_mask: None,
        cache: None,
    })
}

/// A render pass over `views`, loading or clearing them.
pub fn begin_pass<'e>(encoder: &'e mut wgpu::CommandEncoder, views: &[&wgpu::TextureView], load: wgpu::LoadOp<wgpu::Color>)
    -> wgpu::RenderPass<'e>
{
    let attachments: Vec<_> = views.iter().map(|view| Some(wgpu::RenderPassColorAttachment {
        view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
    })).collect();
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor { label: None, color_attachments: &attachments, ..Default::default() })
}

/// The half-float bits of `x`, rounded to nearest; tiny values flush to zero.
pub fn f16_bits(x: f32) -> u16 {
    let bits = x.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let mantissa = bits & 0x7f_ffff;
    if exponent >= 31 { return sign | 0x7c00; }
    if exponent <= 0 { return sign; }
    let half = sign | ((exponent as u16) << 10) | (mantissa >> 13) as u16;
    if mantissa & 0x1000 != 0 { half + 1 } else { half }
}

/// Fills a texture with one grey level.
pub fn clear(encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView, value: f32) {
    let v = f64::from(value);
    drop(begin_pass(encoder, &[view], wgpu::LoadOp::Clear(wgpu::Color { r: v, g: v, b: v, a: 1.0 })));
}

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// A 1×1 black field for unpatched jacks.
    pub dummy: OutputTex,
    /// A 1×1 black layer array for modules without history.
    pub dummy_array: wgpu::TextureView,
    /// The audio for shaders: row 0 the waveform, row 1 the log spectrum.
    pub audio: OutputTex,
    /// Linear, clamp to edge.
    pub sampler: wgpu::Sampler,
    pub blitter: Blitter,
    /// Draws the Output windows through their projection warps.
    pub warper: crate::warp::Warper,
    pub blur: crate::blur::Kawase,
    pub text: crate::text::TextPass,
    pub model: crate::model::ModelPass,
}

impl Gpu {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let dummy = OutputTex::field(&device, [1, 1]);
        let black = device.create_texture_with_data(&queue, &wgpu::TextureDescriptor {
            label: Some("black array"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        }, wgpu::util::TextureDataOrder::LayerMajor, &[0, 0, 0, 255]);
        let dummy_array = black.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default()
        });
        let blitter = Blitter::new(&device, &queue, &sampler);
        let warper = crate::warp::Warper::new(&device, &queue, &sampler);
        let blur = crate::blur::Kawase::new(&device, &queue, &sampler);
        let text = crate::text::TextPass::new(&device, &queue, &sampler);
        let model = crate::model::ModelPass::new(&device, &queue, &sampler);
        let audio = OutputTex::field(&device, [crate::natives::audio::WAVE as u32, 2]);
        let mut encoder = device.create_command_encoder(&Default::default());
        clear(&mut encoder, &dummy.view, 0.0);
        clear(&mut encoder, &audio.view, 0.0);
        queue.submit([encoder.finish()]);
        Self { device, queue, dummy, dummy_array, sampler, blitter, warper, blur, text, model, audio }
    }
}
