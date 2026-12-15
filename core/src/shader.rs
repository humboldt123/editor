//! Custom WGSL shaders: a `shader` layer kind (draws a picture) and a
//! `shader` effect (reworks a layer's pixels). Both run on the GPU through a
//! headless wgpu device of their own, so the CPU and GPU backends get the
//! same texture (it's an ordinary layer texture after that).
//!
//! You write one function:
//!
//! ```wgsl
//! fn shade(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> {
//!     // uv: 0..1 across the picture (0,0 top-left); px: the same in pixels
//!     let r = length(uv - vec2(0.5));
//!     return vec4(param(0) * u.colors[0].rgb, smoothstep(0.5, 0.45, r));
//! }
//! ```
//!
//! returning straight (not premultiplied) RGBA 0..1. In scope:
//! `u.time` (scene seconds), `u.lt` (seconds since the layer's in),
//! `u.resolution` (picture size, px), `param(i)` (i = 0..15, the layer's
//! `params`), `u.colors[i]` (i = 0..3, straight RGBA 0..1), and for the
//! effect `input(uv)` (the layer's pixels, straight RGBA, clamped at the
//! edge) and `input_px(px)`. Helpers: `hash(p: vec2) -> f32`, `noise(p: vec2)
//! -> f32` (value noise 0..1).

use crate::anim::{Track, Vec2};
use crate::scene::Rgba;
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};

pub const PRELUDE: &str = r#"struct U {
    resolution: vec2<f32>,
    time: f32,
    lt: f32,
    p: array<vec4<f32>, 4>,
    colors: array<vec4<f32>, 4>,
};
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var input_tex: texture_2d<f32>;
@group(0) @binding(2) var input_samp: sampler;
fn param(i: i32) -> f32 { let j = clamp(i, 0, 15); return u.p[j / 4][j % 4]; }
fn input(uv: vec2<f32>) -> vec4<f32> { return textureSampleLevel(input_tex, input_samp, uv, 0.0); }
fn input_px(px: vec2<f32>) -> vec4<f32> { return input(px / u.resolution); }
fn hash(p: vec2<f32>) -> f32 { return fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453); }
fn noise(p: vec2<f32>) -> f32 {
    let i = floor(p); let f = fract(p); let s = f * f * (3.0 - 2.0 * f);
    return mix(mix(hash(i), hash(i + vec2(1.0, 0.0)), s.x), mix(hash(i + vec2(0.0, 1.0)), hash(i + vec2(1.0, 1.0)), s.x), s.y);
}
"#;

pub const ENTRY: &str = r#"
@vertex
fn cutout_vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    var c = array<vec2<f32>, 3>(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
    return vec4(c[vi], 0.0, 1.0);
}
@fragment
fn cutout_fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = pos.xy;
    return clamp(shade(px / u.resolution, px), vec4(0.0), vec4(1.0));
}
"#;

/// Lines before the user's code (for error line numbers).
pub fn prelude_lines() -> usize {
    PRELUDE.lines().count()
}

/// `{"type": "shader", "code": "fn shade(...) ... " or "shaders/fire.wgsl", "size": [w, h], "params": [...], "colors": [...]}`
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ShaderSpec {
    /// WGSL source defining `shade`, or a path to a .wgsl file.
    pub code: String,
    pub size: Vec2,
    /// Up to 16 numbers, `param(0)`..`param(15)` (keys or expressions).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<Track<f32>>,
    /// Up to 4 colors, `u.colors[0..3]` (keys work too).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub colors: Vec<Track<Rgba>>,
}

/// The uniform block, as the GPU sees it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Uniforms {
    pub resolution: [f32; 2],
    pub time: f32,
    pub lt: f32,
    pub p: [f32; 16],
    pub colors: [[f32; 4]; 4],
}

impl Uniforms {
    pub fn new(size: [u32; 2], time: f32, lt: f32, params: &[f32], colors: &[[f32; 4]]) -> Uniforms {
        let mut u = Uniforms { resolution: [size[0] as f32, size[1] as f32], time, lt, ..Default::default() };
        for (i, v) in params.iter().take(16).enumerate() {
            u.p[i] = *v;
        }
        for (i, c) in colors.iter().take(4).enumerate() {
            u.colors[i] = *c;
        }
        u
    }
    /// Stable text for texture keys.
    pub fn key(&self) -> String {
        format!("{:?}", bytemuck::bytes_of(self).chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect::<Vec<_>>())
    }
}

/// The code itself: inline source, or the file it names.
pub fn source(code: &str, resolve: impl Fn(&str) -> std::path::PathBuf) -> Result<String> {
    let c = code.trim();
    if c.ends_with(".wgsl") && !c.contains('\n') && !c.contains('{') {
        let p = resolve(c);
        std::fs::read_to_string(&p).map_err(|e| anyhow!("shader file {}: {e}", p.display()))
    } else {
        Ok(code.to_string())
    }
}

/// Everything the GPU compiles.
pub fn full_source(user: &str) -> String {
    format!("{PRELUDE}{user}\n{ENTRY}")
}

/// Parse and validate the user's code; errors name lines of *their* code.
pub fn check(user: &str) -> Result<(), String> {
    if !user.contains("fn shade") {
        return Err("the shader must define `fn shade(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32>`".into());
    }
    let full = full_source(user);
    let pre = prelude_lines();
    let fix = |msg: String, line: Option<u32>| -> String {
        match line {
            Some(l) if (l as usize) > pre => format!("line {}: {msg}", l as usize - pre),
            Some(_) => format!("(in the prelude) {msg}"),
            None => msg,
        }
    };
    let module = naga::front::wgsl::parse_str(&full).map_err(|e| fix(e.message().to_string(), e.location(&full).map(|l| l.line_number)))?;
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
        .validate(&module)
        .map_err(|e| {
            let line = e.location(&full).map(|l| l.line_number);
            let mut msg = e.as_inner().to_string();
            let mut src: Option<&dyn std::error::Error> = std::error::Error::source(e.as_inner());
            while let Some(s) = src {
                msg += &format!(": {s}");
                src = s.source();
            }
            fix(msg, line)
        })?;
    Ok(())
}

/// Run a shader into a w×h straight-alpha picture (`input` for the effect).
#[cfg(feature = "gpu")]
pub fn run(user: &str, size: [u32; 2], u: &Uniforms, input: Option<&image::RgbaImage>) -> Result<image::RgbaImage> {
    gpu_run::run(user, size, u, input)
}

#[cfg(not(feature = "gpu"))]
pub fn run(_user: &str, _size: [u32; 2], _u: &Uniforms, _input: Option<&image::RgbaImage>) -> Result<image::RgbaImage> {
    Err(anyhow!("shaders need a build with the `gpu` feature"))
}

/// Is there a GPU to run shaders on? (`cutout check` asks.)
#[cfg(feature = "gpu")]
pub fn available() -> Result<()> {
    gpu_run::with_dev(|_| Ok(()))
}
#[cfg(not(feature = "gpu"))]
pub fn available() -> Result<()> {
    Err(anyhow!("this build has no GPU support (the `gpu` feature)"))
}

#[cfg(feature = "gpu")]
mod gpu_run {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};

    pub(super) struct Dev {
        device: wgpu::Device,
        queue: wgpu::Queue,
        layout: wgpu::BindGroupLayout,
        pipes: HashMap<u64, Arc<wgpu::RenderPipeline>>,
        sampler: wgpu::Sampler,
    }

    static DEV: OnceLock<Mutex<Result<Dev, String>>> = OnceLock::new();

    pub(super) fn with_dev<R>(f: impl FnOnce(&mut Dev) -> Result<R>) -> Result<R> {
        let m = DEV.get_or_init(|| Mutex::new(open()));
        let mut g = m.lock().map_err(|_| anyhow!("shader device poisoned"))?;
        match &mut *g {
            Ok(d) => f(d),
            Err(e) => Err(anyhow!("no GPU for shaders: {e}")),
        }
    }

    fn open() -> Result<Dev, String> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, compatible_surface: None, force_fallback_adapter: false })).ok_or("no GPU adapter")?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { label: Some("cutout shaders"), required_features: wgpu::Features::empty(), required_limits: wgpu::Limits::default(), memory_hints: Default::default() }, None)).map_err(|e| e.to_string())?;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry { binding: 0, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }, count: None },
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }, count: None },
                wgpu::BindGroupLayoutEntry { binding: 2, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() });
        Ok(Dev { device, queue, layout, pipes: HashMap::new(), sampler })
    }

    pub(super) fn run(user: &str, size: [u32; 2], u: &Uniforms, input: Option<&image::RgbaImage>) -> Result<image::RgbaImage> {
        if let Err(e) = check(user) {
            return Err(anyhow!("shader: {e}"));
        }
        let (w, h) = (size[0].max(1), size[1].max(1));
        with_dev(|d| {
            use std::hash::{Hash, Hasher};
            let mut hs = std::collections::hash_map::DefaultHasher::new();
            user.hash(&mut hs);
            let key = hs.finish();
            if !d.pipes.contains_key(&key) {
                let module = d.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("user shader"), source: wgpu::ShaderSource::Wgsl(full_source(user).into()) });
                let pl = d.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[&d.layout], push_constant_ranges: &[] });
                let pipe = d.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("user shader"),
                    layout: Some(&pl),
                    vertex: wgpu::VertexState { module: &module, entry_point: Some("cutout_vs"), buffers: &[], compilation_options: Default::default() },
                    fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("cutout_fs"), targets: &[Some(wgpu::ColorTargetState { format: wgpu::TextureFormat::Rgba8Unorm, blend: None, write_mask: wgpu::ColorWrites::ALL })], compilation_options: Default::default() }),
                    primitive: Default::default(),
                    depth_stencil: None,
                    multisample: Default::default(),
                    multiview: None,
                    cache: None,
                });
                if d.pipes.len() > 64 {
                    d.pipes.clear();
                }
                d.pipes.insert(key, Arc::new(pipe));
            }
            let pipe = d.pipes[&key].clone();
            // the input picture (1x1 transparent when there's none), straight alpha
            let (iw, ih, idata) = match input {
                Some(i) => (i.width().max(1), i.height().max(1), i.as_raw().clone()),
                None => (1, 1, vec![0u8; 4]),
            };
            let itex = d.device.create_texture(&wgpu::TextureDescriptor { label: None, size: wgpu::Extent3d { width: iw, height: ih, depth_or_array_layers: 1 }, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: wgpu::TextureFormat::Rgba8Unorm, usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST, view_formats: &[] });
            d.queue.write_texture(wgpu::TexelCopyTextureInfo { texture: &itex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All }, &idata, wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(iw * 4), rows_per_image: Some(ih) }, wgpu::Extent3d { width: iw, height: ih, depth_or_array_layers: 1 });
            let ubuf = d.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: std::mem::size_of::<Uniforms>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            d.queue.write_buffer(&ubuf, 0, bytemuck::bytes_of(u));
            let iview = itex.create_view(&Default::default());
            let bind = d.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &d.layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&iview) }, wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&d.sampler) }],
            });
            let out = d.device.create_texture(&wgpu::TextureDescriptor { label: None, size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 }, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: wgpu::TextureFormat::Rgba8Unorm, usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC, view_formats: &[] });
            let oview = out.create_view(&Default::default());
            let bpr = (w * 4).div_ceil(256) * 256;
            let buf = d.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (bpr * h) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
            let mut enc = d.device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &oview, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store } })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_pipeline(&pipe);
                pass.set_bind_group(0, &bind, &[]);
                pass.draw(0..3, 0..1);
            }
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo { texture: &out, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bpr), rows_per_image: Some(h) } },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            d.queue.submit([enc.finish()]);
            let slice = buf.slice(..);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |r| {
                let _ = tx.send(r);
            });
            let _ = d.device.poll(wgpu::Maintain::Wait);
            rx.recv()??;
            let data = slice.get_mapped_range();
            let mut img = image::RgbaImage::new(w, h);
            for y in 0..h as usize {
                let row = &data[y * bpr as usize..y * bpr as usize + w as usize * 4];
                img.as_mut()[y * w as usize * 4..(y + 1) * w as usize * 4].copy_from_slice(row);
            }
            drop(data);
            buf.unmap();
            Ok(img)
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn errors_point_at_user_lines() {
        assert!(super::check("fn shade(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> {\n  return vec4(uv, 0.0, 1.0);\n}").is_ok());
        let e = super::check("fn shade(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> {\n  let a = 1.0;\n  return vec4(uv, nope, 1.0);\n}").unwrap_err();
        assert!(e.starts_with("line 3"), "{e}");
    }
}
