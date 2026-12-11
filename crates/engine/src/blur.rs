// SPDX-License-Identifier: GPL-3.0-only

//! A dual-Kawase blur: halve the image a few times, then double it back,
//! with a few taps per pass. Glow blurs only the highlights and adds them.

use std::cell::Cell;

use crate::gpu::{begin_pass, render_pipeline, sampler_entry, texture_entry, OutputTex, FIELD};

const BLUR_WGSL: &str = r#"
struct P { texel: vec2f, offset: f32, threshold: f32, amount: f32, glow: f32, pad: vec2f }
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@group(0) @binding(3) var original: texture_2d<f32>;
struct V { @builtin(position) pos: vec4f, @location(0) uv: vec2f }
@vertex fn vs(@builtin(vertex_index) i: u32) -> V {
    let q = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    var v: V;
    v.pos = vec4f(q.x * 2.0 - 1.0, 1.0 - q.y * 2.0, 0.0, 1.0);
    v.uv = q;
    return v;
}
fn pick(uv: vec2f) -> vec3f {
    let c = textureSampleLevel(src, samp, uv, 0.0).rgb;
    if (p.threshold >= 0.0) { return max(c - vec3f(p.threshold), vec3f(0.0)); }
    return c;
}
@fragment fn down(v: V) -> @location(0) vec4f {
    let o = p.texel * p.offset;
    let s = pick(v.uv) * 4.0 + pick(v.uv - o) + pick(v.uv + o) + pick(v.uv + vec2f(o.x, -o.y)) + pick(v.uv - vec2f(o.x, -o.y));
    return vec4f(s / 8.0, 1.0);
}
@fragment fn up(v: V) -> @location(0) vec4f {
    let o = p.texel * p.offset;
    var s = pick(v.uv + vec2f(-2.0 * o.x, 0.0)) + pick(v.uv + vec2f(2.0 * o.x, 0.0));
    s += pick(v.uv + vec2f(0.0, -2.0 * o.y)) + pick(v.uv + vec2f(0.0, 2.0 * o.y));
    s += 2.0 * (pick(v.uv + o) + pick(v.uv - o) + pick(v.uv + vec2f(o.x, -o.y)) + pick(v.uv - vec2f(o.x, -o.y)));
    return vec4f(s / 12.0, 1.0);
}
@fragment fn compose(v: V) -> @location(0) vec4f {
    let b = textureSampleLevel(src, samp, v.uv, 0.0).rgb;
    let i = textureSampleLevel(original, samp, v.uv, 0.0).rgb;
    if (p.glow > 0.5) { return vec4f(i + p.amount * b, 1.0); }
    return vec4f(mix(i, b, min(p.amount, 1.0)), 1.0);
}
"#;

/// The most halvings; each one doubles the reach.
pub const LEVELS: usize = 6;
/// Draws per frame: every module may be a Blur, and a blur at the largest radius takes `LEVELS` downs, `LEVELS` ups (the last into the
/// full-size result) and one compose (`2 · LEVELS + 1`); the arena holds one uniform slot per draw.
const SLOTS: u64 = (vbash_core::patch::MAX_MODULES * (2 * LEVELS + 1)) as u64;
const SLOT: u64 = 256;

/// What one blur does.
#[derive(Clone, Copy)]
pub struct BlurParams {
    /// Reach in pixels of the engine image.
    pub radius: f32,
    pub glow: bool,
    pub amount: f32,
    pub threshold: f32,
}

pub struct Kawase {
    device: wgpu::Device,
    queue: wgpu::Queue,
    layout: wgpu::BindGroupLayout,
    down: wgpu::RenderPipeline,
    up: wgpu::RenderPipeline,
    compose: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    arena: wgpu::Buffer,
    cursor: Cell<u64>,
}

/// The scratch textures of one blur module: the halvings and a full-size result.
pub struct BlurTextures {
    levels: Vec<OutputTex>,
    full: OutputTex,
}

impl BlurTextures {
    pub fn new(device: &wgpu::Device, size: [u32; 2]) -> Self {
        let levels = (1..=LEVELS as u32).map(|k| OutputTex::field(device, [(size[0] >> k).max(1), (size[1] >> k).max(1)])).collect();
        Self { levels, full: OutputTex::field(device, size) }
    }
}

impl Kawase {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, sampler: &wgpu::Sampler) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blur"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(32) },
                    count: None,
                },
                texture_entry(1, wgpu::TextureViewDimension::D2),
                sampler_entry(2),
                texture_entry(3, wgpu::TextureViewDimension::D2),
            ],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("blur"), source: wgpu::ShaderSource::Wgsl(BLUR_WGSL.into()) });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blur"), bind_group_layouts: &[Some(&layout)], immediate_size: 0,
        });
        let pipeline = |fs| render_pipeline(device, &pipeline_layout, &module, ("vs", fs), &[FIELD], None, "blur");
        let arena = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("blur uniforms"), size: SLOTS * SLOT, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self { device: device.clone(), queue: queue.clone(), down: pipeline("down"), up: pipeline("up"), compose: pipeline("compose"),
            layout, sampler: sampler.clone(), arena, cursor: Cell::new(0) }
    }

    pub fn begin_frame(&self) { self.cursor.set(0); }

    #[allow(clippy::too_many_arguments)]
    fn pass(&self, encoder: &mut wgpu::CommandEncoder, pipeline: &wgpu::RenderPipeline, (src, size): (&wgpu::TextureView, [u32; 2]),
        original: &wgpu::TextureView,
        dst: &wgpu::TextureView, offset: f32, threshold: f32, params: BlurParams)
    {
        let at = self.cursor.get();
        if at >= SLOTS * SLOT { return; }
        self.cursor.set(at + SLOT);
        let texel = [1.0 / size[0].max(1) as f32, 1.0 / size[1].max(1) as f32];
        let uniform = [texel[0], texel[1], offset, threshold, params.amount, if params.glow { 1.0 } else { 0.0 }, 0.0, 0.0];
        self.queue.write_buffer(&self.arena, at, bytemuck::cast_slice(&uniform));
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blur"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &self.arena, offset: 0, size: wgpu::BufferSize::new(32) }) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(src) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(original) },
            ],
        });
        let mut pass = begin_pass(encoder, &[dst], wgpu::LoadOp::Clear(wgpu::Color::BLACK));
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[at as u32]);
        pass.draw(0..3, 0..1);
    }

    /// Blurs `input` into `out`, using `scratch` for the halvings.
    pub fn run(&self, encoder: &mut wgpu::CommandEncoder, input: (&wgpu::TextureView, [u32; 2]), out: &OutputTex, scratch: &BlurTextures,
        params: BlurParams)
    {
        let level = |k: usize| (&scratch.levels[k].view, scratch.levels[k].size);
        if params.radius < 0.5 {
            // Nothing to blur: the compose pass with the input as both images passes it through.
            let pass_through = BlurParams { glow: false, amount: 0.0, ..params };
            self.pass(encoder, &self.compose, input, input.0, &out.view, 0.0, -1.0, pass_through);
            return;
        }
        // A chain of n halvings with tap offset o reaches about 1.8 · o · 2ⁿ pixels.
        let target = params.radius / 1.8;
        let n = (1..=LEVELS).find(|&k| target / (1u32 << k) as f32 <= 2.0).unwrap_or(LEVELS);
        let offset = (target / (1u32 << n) as f32).clamp(0.5, 2.0);
        let threshold = if params.glow { params.threshold } else { -1.0 };
        self.pass(encoder, &self.down, input, input.0, &scratch.levels[0].view, offset, threshold, params);
        for k in 1..n {
            self.pass(encoder, &self.down, level(k - 1), input.0, &scratch.levels[k].view, offset, -1.0, params);
        }
        for k in (1..n).rev() {
            self.pass(encoder, &self.up, level(k), input.0, &scratch.levels[k - 1].view, offset, -1.0, params);
        }
        self.pass(encoder, &self.up, level(0), input.0, &scratch.full.view, offset, -1.0, params);
        self.pass(encoder, &self.compose, (&scratch.full.view, scratch.full.size), input.0, &out.view, 0.0, -1.0, params);
    }
}
