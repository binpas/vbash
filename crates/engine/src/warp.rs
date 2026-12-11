// SPDX-License-Identifier: GPL-3.0-only

//! Draws an Output's image through its four-corner projection warp.

use std::cell::Cell;

use vbash_core::patch::MAX_OUTPUTS;

use crate::gpu::{begin_pass, fullscreen_vs, render_pipeline, sampler_entry, texture_entry, Target};

const WARP_WGSL: &str = concat!(fullscreen_vs!(), r#"
// The rows of the map from a point in the window to the image UV it shows.
struct Warp { m0: vec4f, m1: vec4f, m2: vec4f }
@group(0) @binding(0) var<uniform> warp: Warp;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@fragment fn fs(v: V) -> @location(0) vec4f {
    let p = vec3f(v.uv, 1.0);
    let q = vec3f(dot(warp.m0.xyz, p), dot(warp.m1.xyz, p), dot(warp.m2.xyz, p));
    if (q.z <= 0.0) { return vec4f(0.0, 0.0, 0.0, 1.0); }
    let uv = q.xy / q.z;
    if (any(uv < vec2f(0.0)) || any(uv > vec2f(1.0))) { return vec4f(0.0, 0.0, 0.0, 1.0); }
    return vec4f(textureSampleLevel(src, samp, uv, 0.0).rgb, 1.0);
}
"#);

/// Draws per frame: one for each Output, at most `MAX_OUTPUTS`; the arena holds one uniform slot per draw.
const SLOTS: u64 = MAX_OUTPUTS as u64;
const SLOT: u64 = 256;
/// Three padded rows of the 3×3 map.
const UNIFORM: u64 = 48;

/// One warped draw per Output each frame, into a BGRA window image.
pub struct Warper {
    device: wgpu::Device,
    queue: wgpu::Queue,
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    arena: wgpu::Buffer,
    cursor: Cell<u64>,
}

impl Warper {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, sampler: &wgpu::Sampler) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("warp"),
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
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("warp"), source: wgpu::ShaderSource::Wgsl(WARP_WGSL.into()) });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("warp"), bind_group_layouts: &[Some(&layout)], immediate_size: 0,
        });
        let pipeline = render_pipeline(device, &pipeline_layout, &module, ("vs", "fs"), &[wgpu::TextureFormat::Bgra8Unorm], None, "warp");
        let arena = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("warp uniforms"), size: SLOTS * SLOT,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false,
        });
        Self { device: device.clone(), queue: queue.clone(), layout, pipeline, sampler: sampler.clone(), arena, cursor: Cell::new(0) }
    }

    pub fn begin_frame(&self) { self.cursor.set(0); }

    /// Covers `dst` with `src` mapped through `m`, the row-major map from window UV to image UV; black outside the quad.
    pub fn draw(&self, encoder: &mut wgpu::CommandEncoder, src: &wgpu::TextureView, dst: Target<'_>, m: [[f32; 3]; 3]) {
        let offset = self.cursor.get();
        if offset >= SLOTS * SLOT { return; }
        self.cursor.set(offset + SLOT);
        let rows: [f32; 12] = [m[0][0], m[0][1], m[0][2], 0.0, m[1][0], m[1][1], m[1][2], 0.0, m[2][0], m[2][1], m[2][2], 0.0];
        self.queue.write_buffer(&self.arena, offset, bytemuck::cast_slice(&rows));
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("warp"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &self.arena, offset: 0, size: wgpu::BufferSize::new(UNIFORM) }) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(src) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        let mut pass = begin_pass(encoder, &[dst.view], wgpu::LoadOp::Clear(wgpu::Color::BLACK));
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[offset as u32]);
        pass.draw(0..3, 0..1);
    }
}
