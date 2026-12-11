// SPDX-License-Identifier: GPL-3.0-only

//! The Model module: a built-in shape or an OBJ file, drawn with Lambert
//! shading, as a wireframe, as points or as normals, with 4× MSAA. One
//! multisampled scratch set serves every Model module; each frame resolves it
//! and splits the colour and the depth into the module's two outputs.

use std::{cell::RefCell, collections::HashSet, f32::consts::{PI, TAU}, path::Path};

use wgpu::util::DeviceExt as _;

use crate::gpu::{render_pipeline, sampler_entry, texture_entry, OutputTex, FIELD};

const MODEL_WGSL: &str = r#"
struct U { mvp: mat4x4f, model: mat4x4f, light: vec4f, opts: vec4f, res: vec4f }
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
struct VIn { @location(0) pos: vec3f, @location(1) normal: vec3f, @location(2) uv: vec2f }
struct VOut { @builtin(position) clip: vec4f, @location(0) normal: vec3f, @location(1) uv: vec2f, @location(2) dist: f32 }
fn vertex(v: VIn) -> VOut {
    var o: VOut;
    let world = u.model * vec4f(v.pos, 1.0);
    o.clip = u.mvp * vec4f(v.pos, 1.0);
    o.normal = normalize((u.model * vec4f(v.normal, 0.0)).xyz);
    o.uv = v.uv;
    // The camera sits at z = 3, looking down −z.
    o.dist = 3.0 - world.z;
    return o;
}
@vertex fn vs_mesh(v: VIn) -> VOut { return vertex(v); }
// Points are screen-aligned squares, one instance per vertex.
@vertex fn vs_point(@builtin(vertex_index) i: u32, v: VIn) -> VOut {
    var o = vertex(v);
    let corner = array<vec2f, 6>(vec2f(-1.0, -1.0), vec2f(1.0, -1.0), vec2f(1.0, 1.0), vec2f(-1.0, -1.0), vec2f(1.0, 1.0), vec2f(-1.0, 1.0))[i];
    o.clip = vec4f(o.clip.xy + corner * u.opts.z / u.res.xy * 2.0 * o.clip.w, o.clip.zw);
    return o;
}
@fragment fn fs(v: VOut) -> @location(0) vec4f {
    let sampled = textureSample(tex, samp, v.uv).rgb;
    let albedo = select(vec3f(1.0), sampled, u.opts.y > 0.5);
    let n = normalize(v.normal);
    var color = albedo;
    if (u.opts.x < 0.5) { color = albedo * (0.15 + 0.85 * max(dot(n, u.light.xyz), 0.0)); }
    if (u.opts.x > 2.5) { color = n * 0.5 + 0.5; }
    // Alpha carries the depth: 1 near the camera, 0 at 5 units and beyond.
    return vec4f(color, clamp((5.0 - v.dist) / 4.0, 0.0, 1.0));
}
"#;

/// Splits the resolved image: colour into `out`, the depth in its alpha into `depth`.
const SPLIT_WGSL: &str = r#"
@group(0) @binding(0) var resolved: texture_2d<f32>;
struct SV { @builtin(position) pos: vec4f }
@vertex fn vs_full(@builtin(vertex_index) i: u32) -> SV {
    let q = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return SV(vec4f(q.x * 2.0 - 1.0, 1.0 - q.y * 2.0, 0.0, 1.0));
}
struct Split { @location(0) out: vec4f, @location(1) depth: vec4f }
@fragment fn split(v: SV) -> Split {
    let c = textureLoad(resolved, vec2i(v.pos.xy), 0);
    return Split(vec4f(c.rgb, 1.0), vec4f(c.aaa, 1.0));
}
"#;

/// Draws per frame: every module may be a Model, and each draws once; the arena holds one uniform slot per draw.
const SLOTS: u64 = vbash_core::patch::MAX_MODULES as u64;
const SLOT: u64 = 256;
const UNIFORM: u64 = 176;
const SAMPLES: u32 = 4;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// The built-in shapes, in the order of the Shape param; the last entry loads the File setting.
pub const SHAPES: [&str; 5] = ["cube", "sphere", "torus", "icosahedron", "file"];
pub const MODES: [&str; 4] = ["shaded", "wireframe", "points", "normals"];

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable, Debug, PartialEq)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
}

/// Triangles as an indexed vertex list.
#[derive(Debug, Default)]
pub struct MeshData {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
}

impl MeshData {
    /// Centres the mesh and scales it to fit a unit sphere.
    fn normalize(mut self) -> Self {
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for v in &self.vertices {
            for k in 0..3 { lo[k] = lo[k].min(v.pos[k]); hi[k] = hi[k].max(v.pos[k]); }
        }
        let center: [f32; 3] = std::array::from_fn(|k| (lo[k] + hi[k]) / 2.0);
        let radius = self.vertices.iter().map(|v| (0..3).map(|k| (v.pos[k] - center[k]).powi(2)).sum::<f32>().sqrt()).fold(0.0, f32::max);
        let scale = if radius > 0.0 { 1.0 / radius } else { 1.0 };
        for v in &mut self.vertices { v.pos = std::array::from_fn(|k| (v.pos[k] - center[k]) * scale); }
        self
    }
}

fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if length > 0.0 { v.map(|c| c / length) } else { [0.0, 0.0, 1.0] }
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] { [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]] }

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] { [a[0] - b[0], a[1] - b[1], a[2] - b[2]] }

/// Latitude and longitude texture coordinates for a point on a sphere.
fn sphere_uv(p: [f32; 3]) -> [f32; 2] {
    let n = normalize3(p);
    [0.5 + n[2].atan2(n[0]) / TAU, 0.5 - n[1].asin() / PI]
}

/// A grid of `columns` × `rows` quads over (u, v) in 0..1, each corner placed by `at`, which returns the position and normal.
fn grid(columns: u32, rows: u32, at: impl Fn(f32, f32) -> ([f32; 3], [f32; 3])) -> MeshData {
    let mut mesh = MeshData::default();
    for r in 0..=rows {
        for c in 0..=columns {
            let (u, v) = (c as f32 / columns as f32, r as f32 / rows as f32);
            let (pos, normal) = at(u, v);
            mesh.vertices.push(Vertex { pos, normal, uv: [u, v] });
        }
    }
    for r in 0..rows {
        for c in 0..columns {
            let i = r * (columns + 1) + c;
            let j = i + columns + 1;
            mesh.indices.extend([i, j, i + 1, i + 1, j, j + 1]);
        }
    }
    mesh
}

/// A built-in shape, by its index in [`SHAPES`].
pub fn shape(index: usize) -> MeshData {
    match index {
        0 => {
            let mut mesh = MeshData::default();
            for axis in 0..3 {
                for sign in [-1.0f32, 1.0] {
                    let normal: [f32; 3] = std::array::from_fn(|k| if k == axis { sign } else { 0.0 });
                    let (a, b) = ((axis + 1) % 3, (axis + 2) % 3);
                    let base = mesh.vertices.len() as u32;
                    for (u, v) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
                        let mut pos = normal;
                        pos[a] = u * 2.0 - 1.0;
                        pos[b] = (v * 2.0 - 1.0) * sign;
                        mesh.vertices.push(Vertex { pos, normal, uv: [u, v] });
                    }
                    mesh.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
                }
            }
            mesh.normalize()
        }
        1 => grid(48, 24, |u, v| {
            let (theta, phi) = (u * TAU, v * PI);
            let n = [phi.sin() * theta.cos(), phi.cos(), phi.sin() * theta.sin()];
            (n, n)
        }),
        2 => grid(64, 32, |u, v| {
            let (theta, phi) = (u * TAU, v * TAU);
            let ring = [theta.cos(), 0.0, theta.sin()];
            let n = [phi.cos() * ring[0], phi.sin(), phi.cos() * ring[2]];
            (std::array::from_fn(|k| ring[k] * 0.7 + n[k] * 0.3), n)
        }).normalize(),
        _ => {
            // Twenty flat triangles, each with its own normal.
            let t = (1.0 + 5.0f32.sqrt()) / 2.0;
            let corners = [[-1.0, t, 0.0], [1.0, t, 0.0], [-1.0, -t, 0.0], [1.0, -t, 0.0], [0.0, -1.0, t], [0.0, 1.0, t],
                [0.0, -1.0, -t], [0.0, 1.0, -t], [t, 0.0, -1.0], [t, 0.0, 1.0], [-t, 0.0, -1.0], [-t, 0.0, 1.0]].map(normalize3);
            let faces = [[0, 11, 5], [0, 5, 1], [0, 1, 7], [0, 7, 10], [0, 10, 11], [1, 5, 9], [5, 11, 4], [11, 10, 2], [10, 7, 6],
                [7, 1, 8], [3, 9, 4], [3, 4, 2], [3, 2, 6], [3, 6, 8], [3, 8, 9], [4, 9, 5], [2, 4, 11], [6, 2, 10], [8, 6, 7], [9, 8, 1]];
            let mut mesh = MeshData::default();
            for face in faces {
                let p = face.map(|k| corners[k]);
                let normal = normalize3(cross(sub(p[1], p[0]), sub(p[2], p[0])));
                for pos in p {
                    mesh.indices.push(mesh.vertices.len() as u32);
                    mesh.vertices.push(Vertex { pos, normal, uv: sphere_uv(pos) });
                }
            }
            mesh
        }
    }
}

/// Reads a Wavefront OBJ file: positions, texture coordinates and normals; polygons become triangle fans.
pub fn load_obj(path: &Path) -> Result<MeshData, String> {
    let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    let bytes = std::fs::read(path).map_err(|e| format!("{name}: {e}"))?;
    let text = String::from_utf8_lossy(&bytes);
    parse_obj(&text).map_err(|error| error.replace("{}", &name))
}

/// Parses OBJ text; errors name the file as `{}`.
fn parse_obj(text: &str) -> Result<MeshData, String> {
    let not_obj = || "{}: not an OBJ file".to_owned();
    let (mut positions, mut uvs, mut normals) = (Vec::<[f32; 3]>::new(), Vec::<[f32; 2]>::new(), Vec::<[f32; 3]>::new());
    let mut faces: Vec<Vec<(usize, Option<usize>, Option<usize>)>> = Vec::new();
    let floats = |words: std::str::SplitWhitespace<'_>, n: usize, least: usize| -> Option<Vec<f32>> {
        let values: Vec<f32> = words.take(n).map(|w| w.parse().ok()).collect::<Option<_>>()?;
        (values.len() >= least).then_some(values)
    };
    // 1-based indices, or negative ones counting back from the newest.
    let index = |word: &str, count: usize| -> Option<usize> {
        let i: i64 = word.parse().ok()?;
        let k = if i < 0 { count as i64 + i } else { i - 1 };
        (0..count as i64).contains(&k).then_some(k as usize)
    };
    for line in text.lines() {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("v") => {
                let v = floats(words, 3, 3).ok_or_else(not_obj)?;
                positions.push([v[0], v[1], v[2]]);
            }
            Some("vt") => {
                let v = floats(words, 2, 1).ok_or_else(not_obj)?;
                uvs.push([v[0], 1.0 - v.get(1).copied().unwrap_or(0.0)]);
            }
            Some("vn") => {
                let v = floats(words, 3, 3).ok_or_else(not_obj)?;
                normals.push(normalize3([v[0], v[1], v[2]]));
            }
            Some("f") => {
                let corners = words.map(|corner| {
                    let mut parts = corner.split('/');
                    let p = index(parts.next()?, positions.len())?;
                    // An index that is there must be valid.
                    let t = match parts.next().filter(|s| !s.is_empty()) { Some(s) => Some(index(s, uvs.len())?), None => None };
                    let n = match parts.next().filter(|s| !s.is_empty()) { Some(s) => Some(index(s, normals.len())?), None => None };
                    Some((p, t, n))
                }).collect::<Option<Vec<_>>>().ok_or_else(not_obj)?;
                faces.push(corners);
            }
            _ => (),
        }
    }
    if positions.is_empty() { return Err(not_obj()); }
    let mut mesh = MeshData::default();
    for face in faces.iter().filter(|f| f.len() >= 3) {
        for k in 1..face.len() - 1 {
            let corners = [face[0], face[k], face[k + 1]];
            let p = corners.map(|(i, _, _)| positions[i]);
            let flat = normalize3(cross(sub(p[1], p[0]), sub(p[2], p[0])));
            for (i, t, n) in corners {
                mesh.indices.push(mesh.vertices.len() as u32);
                mesh.vertices.push(Vertex { pos: positions[i], normal: n.map_or(flat, |n| normals[n]),
                    uv: t.map_or_else(|| sphere_uv(positions[i]), |t| uvs[t]) });
            }
        }
    }
    if mesh.indices.is_empty() { return Err("{} has no triangles".into()); }
    Ok(mesh.normalize())
}

/// A column-major 4×4 matrix, as WGSL reads it.
type Mat = [[f32; 4]; 4];

fn mul(a: &Mat, b: &Mat) -> Mat {
    std::array::from_fn(|c| std::array::from_fn(|r| (0..4).map(|k| a[k][r] * b[c][k]).sum()))
}

fn translate(x: f32, y: f32, z: f32) -> Mat { [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [x, y, z, 1.0]] }

fn scale(s: f32) -> Mat { [[s, 0.0, 0.0, 0.0], [0.0, s, 0.0, 0.0], [0.0, 0.0, s, 0.0], [0.0, 0.0, 0.0, 1.0]] }

/// A rotation by `turns` about axis 0 (x), 1 (y) or 2 (z), counterclockwise looking down the axis.
fn rotate(axis: usize, turns: f32) -> Mat {
    let (s, c) = (turns * TAU).sin_cos();
    let (a, b) = ((axis + 1) % 3, (axis + 2) % 3);
    let mut m = scale(1.0);
    m[a][a] = c;
    m[a][b] = s;
    m[b][a] = -s;
    m[b][b] = c;
    m
}

/// A right-handed perspective projection onto wgpu's 0..1 depth range.
fn perspective(fov_degrees: f32, aspect: f32, near: f32, far: f32) -> Mat {
    let f = 1.0 / (fov_degrees.to_radians() / 2.0).tan();
    [[f / aspect, 0.0, 0.0, 0.0], [0.0, f, 0.0, 0.0], [0.0, 0.0, far / (near - far), -1.0], [0.0, 0.0, near * far / (near - far), 0.0]]
}

/// What a Model module draws this frame: params with their CV.
pub struct ModelParams {
    /// Turns about x, y and z.
    pub rotate: [f32; 3],
    pub scale: f32,
    pub position: [f32; 3],
    pub fov: f32,
    pub mode: usize,
    /// The light's direction around the model, in turns.
    pub light: f32,
}

/// A mesh on the GPU.
struct Mesh {
    vertices: wgpu::Buffer,
    vertex_count: u32,
    triangles: wgpu::Buffer,
    triangle_count: u32,
    edges: wgpu::Buffer,
    edge_count: u32,
}

impl Mesh {
    fn new(device: &wgpu::Device, data: &MeshData) -> Self {
        let mut seen = HashSet::new();
        let edges: Vec<u32> = data.indices.chunks_exact(3)
            .flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])])
            .filter(|&(a, b)| seen.insert((a.min(b), a.max(b))))
            .flat_map(|(a, b)| [a, b]).collect();
        let buffer = |contents: &[u8], usage| device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("model"), contents, usage });
        Self {
            vertices: buffer(bytemuck::cast_slice(&data.vertices), wgpu::BufferUsages::VERTEX),
            vertex_count: data.vertices.len() as u32,
            triangles: buffer(bytemuck::cast_slice(&data.indices), wgpu::BufferUsages::INDEX),
            triangle_count: data.indices.len() as u32,
            edges: buffer(bytemuck::cast_slice(&edges), wgpu::BufferUsages::INDEX),
            edge_count: edges.len() as u32,
        }
    }
}

/// One Model module: its outputs, its mesh and its spin.
pub struct ModelInst {
    pub out: OutputTex,
    pub depth: OutputTex,
    /// The shape the mesh is of, and the mesh or why it did not load.
    mesh: Option<(usize, Result<Mesh, String>)>,
    /// The spin so far, in turns.
    pub spun: f32,
}

impl ModelInst {
    pub fn new(device: &wgpu::Device, size: [u32; 2]) -> Self {
        Self { out: OutputTex::field(device, size), depth: OutputTex::field(device, size), mesh: None, spun: 0.0 }
    }
}

/// The multisampled targets and the resolved image, shared by every Model module.
struct Scratch {
    size: [u32; 2],
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
    resolved: OutputTex,
}

pub struct ModelPass {
    device: wgpu::Device,
    queue: wgpu::Queue,
    layout: wgpu::BindGroupLayout,
    split_layout: wgpu::BindGroupLayout,
    /// Triangles, lines and points.
    pipelines: [wgpu::RenderPipeline; 3],
    split: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    arena: wgpu::Buffer,
    cursor: std::cell::Cell<u64>,
    scratch: RefCell<Option<Scratch>>,
}

impl ModelPass {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, sampler: &wgpu::Sampler) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("model"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(UNIFORM) },
                    count: None,
                },
                texture_entry(1, wgpu::TextureViewDimension::D2),
                sampler_entry(2),
            ],
        });
        let split_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("model split"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                count: None,
            }],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("model"), source: wgpu::ShaderSource::Wgsl(MODEL_WGSL.into()) });
        let split_module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("model split"),
            source: wgpu::ShaderSource::Wgsl(SPLIT_WGSL.into()) });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("model"), bind_group_layouts: &[Some(&layout)], immediate_size: 0,
        });
        let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2];
        let pipeline = |vs: &str, topology, step_mode| {
            let buffers = [Some(wgpu::VertexBufferLayout { array_stride: size_of::<Vertex>() as u64, step_mode, attributes: &attributes })];
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("model"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState { module: &module, entry_point: Some(vs), compilation_options: Default::default(), buffers: &buffers },
                primitive: wgpu::PrimitiveState { topology, ..Default::default() },
                depth_stencil: Some(wgpu::DepthStencilState { format: DEPTH, depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less), stencil: Default::default(), bias: Default::default() }),
                multisample: wgpu::MultisampleState { count: SAMPLES, ..Default::default() },
                fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs"), compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format: FIELD, blend: None, write_mask: wgpu::ColorWrites::ALL })] }),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipelines = [
            pipeline("vs_mesh", wgpu::PrimitiveTopology::TriangleList, wgpu::VertexStepMode::Vertex),
            pipeline("vs_mesh", wgpu::PrimitiveTopology::LineList, wgpu::VertexStepMode::Vertex),
            pipeline("vs_point", wgpu::PrimitiveTopology::TriangleList, wgpu::VertexStepMode::Instance),
        ];
        let split_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("model split"), bind_group_layouts: &[Some(&split_layout)], immediate_size: 0,
        });
        let split = render_pipeline(device, &split_pipeline_layout, &split_module, ("vs_full", "split"), &[FIELD, FIELD], None, "model split");
        let arena = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("model uniforms"), size: SLOTS * SLOT, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self { device: device.clone(), queue: queue.clone(), layout, split_layout, pipelines, split, sampler: sampler.clone(), arena,
            cursor: std::cell::Cell::new(0), scratch: RefCell::new(None) }
    }

    pub fn begin_frame(&self) { self.cursor.set(0); }

    fn scratch(&self, size: [u32; 2]) -> std::cell::RefMut<'_, Scratch> {
        let mut scratch = self.scratch.borrow_mut();
        if scratch.as_ref().is_none_or(|s| s.size != size) {
            let target = |format, label| self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: SAMPLES,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            }).create_view(&Default::default());
            *scratch = Some(Scratch { size, color: target(FIELD, "model msaa"), depth: target(DEPTH, "model depth"),
                resolved: OutputTex::field(&self.device, size) });
        }
        std::cell::RefMut::map(scratch, |s| s.as_mut().expect("made above"))
    }

    /// Draws a Model module: builds its mesh when the shape changed (`path` for the file shape), then renders it, textured
    /// with `texture` when patched.
    pub fn run(&self, encoder: &mut wgpu::CommandEncoder, inst: &mut ModelInst, shape_index: usize, path: &str,
        texture: Option<&wgpu::TextureView>, dummy: &wgpu::TextureView, p: &ModelParams) -> Result<(), String>
    {
        if inst.mesh.as_ref().is_none_or(|(shape, _)| *shape != shape_index) {
            let data = if shape_index + 1 < SHAPES.len() {
                Ok(shape(shape_index))
            } else if path.is_empty() {
                Err("Open an OBJ file for the file shape".to_owned())
            } else {
                load_obj(Path::new(path))
            };
            inst.mesh = Some((shape_index, data.map(|data| Mesh::new(&self.device, &data))));
        }
        let at = self.cursor.get();
        let mesh = match inst.mesh.as_ref().map(|(_, mesh)| mesh) {
            Some(Ok(mesh)) if at < SLOTS * SLOT => mesh,
            other => {
                crate::gpu::clear(encoder, &inst.out.view, 0.0);
                crate::gpu::clear(encoder, &inst.depth.view, 0.0);
                return match other { Some(Err(error)) => Err(error.clone()), _ => Ok(()) };
            }
        };
        self.cursor.set(at + SLOT);
        let size = inst.out.size;
        let model = [translate(p.position[0], p.position[1], p.position[2]), rotate(2, p.rotate[2]), rotate(1, p.rotate[1]),
            rotate(0, p.rotate[0]), rotate(1, inst.spun), scale(p.scale)].iter().fold(scale(1.0), |m, t| mul(&m, t));
        let projection = perspective(p.fov, size[0] as f32 / size[1].max(1) as f32, 0.1, 100.0);
        let mvp = mul(&mul(&projection, &translate(0.0, 0.0, -3.0)), &model);
        let (s, c) = (p.light * TAU).sin_cos();
        let light = normalize3([s, 0.6, c]);
        let point = 3.0 * size[1] as f32 / 1080.0;
        let mut uniform: Vec<f32> = mvp.iter().chain(model.iter()).flatten().copied().collect();
        uniform.extend([light[0], light[1], light[2], 0.0, p.mode as f32, if texture.is_some() { 1.0 } else { 0.0 }, point.max(1.0), 0.0,
            size[0] as f32, size[1] as f32, 0.0, 0.0]);
        self.queue.write_buffer(&self.arena, at, bytemuck::cast_slice(&uniform));
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("model"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &self.arena, offset: 0, size: wgpu::BufferSize::new(UNIFORM) }) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(texture.unwrap_or(dummy)) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        let scratch = self.scratch(size);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("model"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &scratch.color, depth_slice: None, resolve_target: Some(&scratch.resolved.view),
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Discard },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &scratch.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_bind_group(0, &group, &[at as u32]);
            pass.set_vertex_buffer(0, mesh.vertices.slice(..));
            match p.mode {
                1 => {
                    pass.set_pipeline(&self.pipelines[1]);
                    pass.set_index_buffer(mesh.edges.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..mesh.edge_count, 0, 0..1);
                }
                2 => {
                    pass.set_pipeline(&self.pipelines[2]);
                    pass.draw(0..6, 0..mesh.vertex_count);
                }
                _ => {
                    pass.set_pipeline(&self.pipelines[0]);
                    pass.set_index_buffer(mesh.triangles.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..mesh.triangle_count, 0, 0..1);
                }
            }
        }
        let split = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("model split"),
            layout: &self.split_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&scratch.resolved.view) }],
        });
        let mut pass = crate::gpu::begin_pass(encoder, &[&inst.out.view, &inst.depth.view], wgpu::LoadOp::Clear(wgpu::Color::BLACK));
        pass.set_pipeline(&self.split);
        pass.set_bind_group(0, &split, &[]);
        pass.draw(0..3, 0..1);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obj_faces_fan_into_triangles_with_relative_indices() {
        let text = "# a square and a triangle\nv 0 0 0\nv 2 0 0\nv 2 2 0\nv 0 2 0\nvt 0 0\nvn 0 0 1\nf 1/1/1 2/1/1 3/1/1 4/1/1\nf -1 -2 -3\n";
        let mesh = parse_obj(text).unwrap();
        assert_eq!(mesh.indices.len(), 9);
        // `f -1 -2 -3` is the last triangle: the fourth, third and second positions, centred on the square and scaled by 1/√2.
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let last: Vec<[f32; 3]> = mesh.indices[6..].iter().map(|&i| mesh.vertices[i as usize].pos).collect();
        for (got, want) in last.iter().zip([[-h, h, 0.0], [h, h, 0.0], [h, -h, 0.0]]) {
            assert!(got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-5), "{last:?}");
        }
        // Centred and scaled into the unit sphere.
        let radius = mesh.vertices.iter().map(|v| v.pos.iter().map(|c| c * c).sum::<f32>().sqrt()).fold(0.0, f32::max);
        assert!((radius - 1.0).abs() < 1e-5);
        assert_eq!(mesh.vertices[0].normal, [0.0, 0.0, 1.0]);
        assert_eq!(parse_obj("hello world").unwrap_err(), "{}: not an OBJ file");
        assert_eq!(parse_obj("v 0 0 0\nv 1 0 0\nf 1 2\n").unwrap_err(), "{} has no triangles");
        assert_eq!(parse_obj("v 0 0 0\nf 1 2 9\n").unwrap_err(), "{}: not an OBJ file");
    }

    /// A temporary folder with a name no other run uses, removed on drop.
    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new() -> Self {
            for n in 0.. {
                let dir = std::env::temp_dir().join(format!("vbash-model-{}-{n}", std::process::id()));
                match std::fs::create_dir(&dir) {
                    Ok(()) => return Self(dir),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("{}: {e}", dir.display()),
                }
            }
            unreachable!()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
    }

    #[test]
    fn obj_files_need_not_be_utf8() {
        let temp = TempDir::new();
        let path = temp.0.join("model.obj");
        // Latin-1 bytes in a comment and an object name, as exporters write them.
        std::fs::write(&path, b"# Caf\xe9 model\no Caf\xe9\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
        assert_eq!(load_obj(&path).unwrap().indices.len(), 3);
    }

    #[test]
    fn one_component_texture_coordinates_are_accepted() {
        let mesh = parse_obj("v 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0.25\nvt 0.5 0.75\nf 1/1 2/2 3/1\n").unwrap();
        assert_eq!(mesh.vertices.iter().map(|v| v.uv).collect::<Vec<_>>(), [[0.25, 1.0], [0.5, 0.25], [0.25, 1.0]]);
        assert_eq!(parse_obj("v 0 0 0\nvt\n").unwrap_err(), "{}: not an OBJ file");
        assert_eq!(parse_obj("v 0 0 0\nvt x\n").unwrap_err(), "{}: not an OBJ file");
    }

    #[test]
    fn shapes_fit_the_unit_sphere_and_point_their_normals_out() {
        for k in 0..SHAPES.len() - 1 {
            let mesh = shape(k);
            assert!(!mesh.indices.is_empty() && mesh.indices.iter().all(|&i| (i as usize) < mesh.vertices.len()), "{}", SHAPES[k]);
            for v in &mesh.vertices {
                let length = v.pos.iter().map(|c| c * c).sum::<f32>().sqrt();
                assert!(length <= 1.0 + 1e-4, "{}: {length}", SHAPES[k]);
                // Normals point away from the centre, except on the torus's inner side.
                if k != 2 { assert!(v.pos.iter().zip(v.normal).map(|(p, n)| p * n).sum::<f32>() > 0.0, "{}", SHAPES[k]); }
            }
        }
    }
}
