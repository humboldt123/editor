//! wgpu backend. Draws a FramePlan into an RGBA8 texture: layers (and their
//! shadows) blend into an Rgba16Float accumulator, then a finish pass applies
//! vignette and grain. Each texture key is uploaded once with its mips.
//! The editor shares eframe's device; `Gpu::headless()` makes its own.

use crate::plan::{Backend, Edge, FramePlan};
use crate::raster::Tex;
use anyhow::{anyhow, Result};
use std::collections::HashMap;
use std::sync::Arc;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct DrawU {
    m0: [f32; 4],
    m1: [f32; 4],
    i0: [f32; 4],
    i1: [f32; 4],
    tex: [f32; 4],
    sh: [f32; 4],
    off: [f32; 4],
    gr0: [f32; 4], // brightness, contrast, saturation, tint
    gr1: [f32; 4], // tint rgb, 1 when graded
    ed: [f32; 4],   // edge mode (0 none, 1 clamp, 2 reflect)
    rect: [f32; 4], // edge content rect x0 y0 x1 y1, texture px
    _pad: [[f32; 4]; 5], // to 256 bytes (dynamic offset alignment)
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct FinU {
    size: [f32; 4],
    g: [f32; 4],
    seed: [u32; 4],
}

struct GpuTex {
    bind: wgpu::BindGroup,
    last_used: u64,
    bytes: usize,
}

pub const OUTPUT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const ACCUM_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    layer_pipe: wgpu::RenderPipeline,
    shadow_pipe: wgpu::RenderPipeline,
    finish_pipe: wgpu::RenderPipeline,
    draw_layout: wgpu::BindGroupLayout,
    tex_layout: wgpu::BindGroupLayout,
    fin_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    dummy_shadow: wgpu::TextureView,
    draw_buf: wgpu::Buffer,
    draw_cap: usize,
    draw_bind: wgpu::BindGroup,
    fin_buf: wgpu::Buffer,
    texs: HashMap<String, GpuTex>,
    frame: u64,
    targets: Option<Targets>,
    pub tex_budget: usize,
    /// Accumulators for rendering comps offscreen, by size.
    comp_accums: HashMap<(u32, u32), wgpu::TextureView>,
}

pub struct Targets {
    pub w: u32,
    pub h: u32,
    accum: wgpu::TextureView,
    pub output: wgpu::Texture,
    pub output_view: wgpu::TextureView,
    /// sRGB view of the output for display (egui).
    pub display_view: wgpu::TextureView,
    fin_bind: wgpu::BindGroup,
}

fn u8_aligned_rows(w: u32, h: u32, bpp: u32, src: &[u8]) -> (Vec<u8>, u32) {
    // write_texture does not need 256 alignment, but keep it simple and exact
    let _ = h;
    (src.to_vec(), w * bpp)
}

impl Gpu {
    /// A device of our own, for tests and the CLI's optional GPU path.
    pub fn headless() -> Result<Gpu> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        }))
        .ok_or_else(|| anyhow!("no GPU adapter"))?;
        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor { label: Some("cutout"), required_features: wgpu::Features::empty(), required_limits: wgpu::Limits::default(), memory_hints: Default::default() },
            None,
        ))?;
        Ok(Gpu::new(device, queue))
    }

    pub fn new(device: wgpu::Device, queue: wgpu::Queue) -> Gpu {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("cutout"), source: wgpu::ShaderSource::Wgsl(include_str!("gpu.wgsl").into()) });
        let draw_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("draw"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: None },
                count: None,
            }],
        });
        let tex_entry = |b| wgpu::BindGroupLayoutEntry {
            binding: b,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tex"),
            entries: &[tex_entry(0), tex_entry(1), wgpu::BindGroupLayoutEntry { binding: 2, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None }],
        });
        let fin_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("finish"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: false }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
            ],
        });
        let premul = wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
            alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
        };
        let layer_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[&draw_layout, &tex_layout], push_constant_ranges: &[] });
        let mk = |fs: &str, layout: &wgpu::PipelineLayout, vs: &str, topo, fmt, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fs),
                layout: Some(layout),
                vertex: wgpu::VertexState { module: &shader, entry_point: Some(vs), compilation_options: Default::default(), buffers: &[] },
                primitive: wgpu::PrimitiveState { topology: topo, ..Default::default() },
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format: fmt, blend, write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview: None,
                cache: None,
            })
        };
        let layer_pipe = mk("fs_layer", &layer_pl, "vs", wgpu::PrimitiveTopology::TriangleStrip, ACCUM_FORMAT, Some(premul));
        let shadow_pipe = mk("fs_shadow", &layer_pl, "vs", wgpu::PrimitiveTopology::TriangleStrip, ACCUM_FORMAT, Some(premul));
        let fin_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[&fin_layout], push_constant_ranges: &[] });
        let finish_pipe = mk("fs_finish", &fin_pl, "vs_full", wgpu::PrimitiveTopology::TriangleList, OUTPUT_FORMAT, None);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("trilinear"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let dummy = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("no shadow"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &dummy, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            &[0u8],
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(1), rows_per_image: Some(1) },
            wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        );
        let dummy_shadow = dummy.create_view(&Default::default());
        let fin_buf = device.create_buffer(&wgpu::BufferDescriptor { label: Some("finish"), size: std::mem::size_of::<FinU>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let (draw_buf, draw_bind) = Self::make_draw_buf(&device, &draw_layout, 64);
        Gpu {
            device,
            queue,
            layer_pipe,
            shadow_pipe,
            finish_pipe,
            draw_layout,
            tex_layout,
            fin_layout,
            sampler,
            dummy_shadow,
            draw_buf,
            draw_cap: 64,
            draw_bind,
            fin_buf,
            texs: HashMap::new(),
            frame: 0,
            targets: None,
            tex_budget: 1200 << 20,
            comp_accums: HashMap::new(),
        }
    }

    fn make_draw_buf(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, cap: usize) -> (wgpu::Buffer, wgpu::BindGroup) {
        let buf = device.create_buffer(&wgpu::BufferDescriptor { label: Some("draws"), size: (cap * 256) as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("draws"),
            layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &buf, offset: 0, size: wgpu::BufferSize::new(256) }) }],
        });
        (buf, bind)
    }

    fn upload_levels(&self, levels: &[crate::raster::Level], format: wgpu::TextureFormat, bpp: u32, label: &str) -> wgpu::Texture {
        let t = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: levels[0].w, height: levels[0].h, depth_or_array_layers: 1 },
            mip_level_count: levels.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for (i, l) in levels.iter().enumerate() {
            let (data, bpr) = u8_aligned_rows(l.w, l.h, bpp, &l.data);
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &t, mip_level: i as u32, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                &data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bpr), rows_per_image: Some(l.h) },
                wgpu::Extent3d { width: l.w, height: l.h, depth_or_array_layers: 1 },
            );
        }
        t
    }

    /// Upload a texture under `key` unless it is already on the GPU.
    pub fn ensure(&mut self, key: &str, tex: &Tex) {
        if let Some(t) = self.texs.get_mut(key) {
            t.last_used = self.frame;
            return;
        }
        let color = self.upload_levels(&tex.levels, wgpu::TextureFormat::Rgba8Unorm, 4, "layer");
        let cview = color.create_view(&Default::default());
        let shadow_tex = tex.shadow.as_ref().map(|s| self.upload_levels(s, wgpu::TextureFormat::R8Unorm, 1, "shadow"));
        let sview = shadow_tex.as_ref().map(|t| t.create_view(&Default::default()));
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("layer tex"),
            layout: &self.tex_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&cview) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(sview.as_ref().unwrap_or(&self.dummy_shadow)) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        self.texs.insert(key.to_string(), GpuTex { bind, last_used: self.frame, bytes: tex.bytes() * 4 / 3 });
        self.evict();
    }

    fn evict(&mut self) {
        let total: usize = self.texs.values().map(|t| t.bytes).sum();
        if total <= self.tex_budget {
            return;
        }
        let mut v: Vec<(String, u64)> = self.texs.iter().map(|(k, t)| (k.clone(), t.last_used)).collect();
        v.sort_by_key(|x| x.1);
        let mut total = total;
        for (k, used) in v {
            if total <= self.tex_budget * 3 / 4 || used + 2 > self.frame {
                break;
            }
            total -= self.texs.remove(&k).map_or(0, |t| t.bytes);
        }
    }

    pub fn targets(&self) -> Option<&Targets> {
        self.targets.as_ref()
    }

    fn ensure_targets(&mut self, w: u32, h: u32) {
        if self.targets.as_ref().map_or(false, |t| t.w == w && t.h == h) {
            return;
        }
        let mk = |format, usage, view_formats: &[wgpu::TextureFormat]| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("target"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats,
            })
        };
        let accum = mk(ACCUM_FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING, &[]).create_view(&Default::default());
        let output = mk(
            OUTPUT_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
            &[wgpu::TextureFormat::Rgba8UnormSrgb],
        );
        let output_view = output.create_view(&Default::default());
        let display_view = output.create_view(&wgpu::TextureViewDescriptor { format: Some(wgpu::TextureFormat::Rgba8UnormSrgb), ..Default::default() });
        let fin_bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("finish"),
            layout: &self.fin_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.fin_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&accum) },
            ],
        });
        self.targets = Some(Targets { w, h, accum, output, output_view, display_view, fin_bind });
    }

    /// Record the frame into `encoder`; the result lands in `targets().output`.
    /// Returns true when the output texture was (re)created this call.
    pub fn draw(&mut self, plan: &FramePlan, encoder: &mut wgpu::CommandEncoder) -> bool {
        self.frame += 1;
        // a comp drawn while something inside it was still loading is never reused
        self.texs.retain(|k, _| !k.contains("#partial"));
        let resized = self.targets.as_ref().map_or(true, |t| t.w != plan.width || t.h != plan.height);
        self.ensure_targets(plan.width, plan.height);
        // comps not on the GPU yet, innermost first: each renders into its own texture
        let mut jobs: Vec<(String, Arc<FramePlan>)> = vec![];
        self.comp_jobs(plan, &mut jobs);
        self.touch_comps(plan);
        for (_, sub) in &jobs {
            self.ensure_items(sub);
        }
        self.ensure_items(plan);
        // uniforms: one 256-byte slot per draw (layer, and shadow if any), every plan in one buffer
        let mut slots: Vec<DrawU> = vec![];
        let mut bases = vec![];
        for (_, sub) in &jobs {
            bases.push(slots.len() as u32);
            push_slots(sub, &mut slots);
        }
        let main_base = slots.len() as u32;
        push_slots(plan, &mut slots);
        if slots.len() > self.draw_cap {
            let cap = slots.len().next_power_of_two();
            let (b, g) = Self::make_draw_buf(&self.device, &self.draw_layout, cap);
            self.draw_buf = b;
            self.draw_bind = g;
            self.draw_cap = cap;
        }
        if !slots.is_empty() {
            self.queue.write_buffer(&self.draw_buf, 0, bytemuck::cast_slice(&slots));
        }
        self.queue.write_buffer(&self.fin_buf, 0, bytemuck::bytes_of(&fin_u(plan, false)));
        let mut job_targets = vec![];
        for (key, sub) in &jobs {
            job_targets.push(self.comp_target(key, sub));
        }
        for (((_, sub), base), (accum, out, fin_bind)) in jobs.iter().zip(&bases).zip(&job_targets) {
            self.record(sub, *base, accum, fin_bind, out, encoder);
        }
        let tg = self.targets.as_ref().unwrap();
        self.record(plan, main_base, &tg.accum, &tg.fin_bind, &tg.output_view, encoder);
        self.evict();
        resized
    }

    fn comp_jobs(&self, plan: &FramePlan, jobs: &mut Vec<(String, Arc<FramePlan>)>) {
        for it in &plan.items {
            if let Some(sub) = it.comp.as_ref().filter(|_| it.tex.levels.is_empty()) {
                if !self.texs.contains_key(&it.key) && !jobs.iter().any(|j| j.0 == it.key) {
                    self.comp_jobs(sub, jobs);
                    jobs.push((it.key.clone(), sub.clone()));
                }
            }
        }
    }

    /// Mark the comp pictures this frame uses, so uploads don't evict them.
    fn touch_comps(&mut self, plan: &FramePlan) {
        for it in &plan.items {
            if let Some(sub) = it.comp.as_ref().filter(|_| it.tex.levels.is_empty()) {
                if let Some(t) = self.texs.get_mut(&it.key) {
                    t.last_used = self.frame;
                }
                self.touch_comps(sub);
            }
        }
    }

    fn ensure_items(&mut self, plan: &FramePlan) {
        for it in &plan.items {
            if !it.tex.levels.is_empty() {
                self.ensure(&it.key, &it.tex);
            }
        }
    }

    /// The texture a comp renders into, registered under its key like an
    /// uploaded one; returns (accumulator, output view, finish bind group).
    fn comp_target(&mut self, key: &str, sub: &FramePlan) -> (wgpu::TextureView, wgpu::TextureView, wgpu::BindGroup) {
        let (w, h) = (sub.width, sub.height);
        if self.comp_accums.len() > 8 && !self.comp_accums.contains_key(&(w, h)) {
            self.comp_accums.clear();
        }
        let device = &self.device;
        let accum = self
            .comp_accums
            .entry((w, h))
            .or_insert_with(|| {
                device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some("comp accum"),
                        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: ACCUM_FORMAT,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    })
                    .create_view(&Default::default())
            })
            .clone();
        let out = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("comp"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: OUTPUT_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let out_view = out.create_view(&Default::default());
        let fin_buf = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("comp finish"), size: std::mem::size_of::<FinU>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        self.queue.write_buffer(&fin_buf, 0, bytemuck::bytes_of(&fin_u(sub, true)));
        let fin_bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("comp finish"),
            layout: &self.fin_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: fin_buf.as_entire_binding() }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&accum) }],
        });
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("comp tex"),
            layout: &self.tex_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&out_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&self.dummy_shadow) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        self.texs.insert(key.to_string(), GpuTex { bind, last_used: self.frame, bytes: (w * h * 4) as usize });
        (accum, out_view, fin_bind)
    }

    /// Layers into `accum`, then the finish pass into `out`.
    fn record(&self, plan: &FramePlan, base: u32, accum: &wgpu::TextureView, fin_bind: &wgpu::BindGroup, out: &wgpu::TextureView, encoder: &mut wgpu::CommandEncoder) {
        {
            let bg = plan.background;
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("layers"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: accum,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: bg[0] as f64, g: bg[1] as f64, b: bg[2] as f64, a: bg[3] as f64 }), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            let mut slot = base;
            for it in &plan.items {
                let gt = &self.texs[&it.key];
                pass.set_bind_group(1, &gt.bind, &[]);
                if it.shadow.is_some() {
                    pass.set_pipeline(&self.shadow_pipe);
                    pass.set_bind_group(0, &self.draw_bind, &[slot * 256]);
                    pass.draw(0..4, 0..1);
                    slot += 1;
                }
                pass.set_pipeline(&self.layer_pipe);
                pass.set_bind_group(0, &self.draw_bind, &[slot * 256]);
                pass.draw(0..4, 0..1);
                slot += 1;
            }
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("finish"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: out,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        pass.set_pipeline(&self.finish_pipe);
        pass.set_bind_group(0, fin_bind, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Copy the output texture back to the CPU.
    pub fn read_output(&self) -> Result<image::RgbaImage> {
        let tg = self.targets.as_ref().ok_or_else(|| anyhow!("nothing drawn"))?;
        let bpr = (tg.w * 4).div_ceil(256) * 256;
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("readback"), size: (bpr * tg.h) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &tg.output, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bpr), rows_per_image: Some(tg.h) } },
            wgpu::Extent3d { width: tg.w, height: tg.h, depth_or_array_layers: 1 },
        );
        self.queue.submit([enc.finish()]);
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = self.device.poll(wgpu::Maintain::Wait);
        rx.recv()??;
        let data = slice.get_mapped_range();
        let mut img = image::RgbaImage::new(tg.w, tg.h);
        for y in 0..tg.h as usize {
            let row = &data[y * bpr as usize..y * bpr as usize + tg.w as usize * 4];
            img.as_mut()[y * tg.w as usize * 4..(y + 1) * tg.w as usize * 4].copy_from_slice(row);
        }
        drop(data);
        buf.unmap();
        Ok(img)
    }
}

fn fin_u(plan: &FramePlan, premultiplied: bool) -> FinU {
    let (ow, oh) = (plan.width as f32, plan.height as f32);
    FinU {
        size: [ow, oh, plan.res, plan.grain],
        g: [((ow / plan.res) / 2.0).ceil() + 1.0, ((oh / plan.res) / 2.0).ceil() + 1.0, plan.vignette, if premultiplied { 1.0 } else { 0.0 }],
        seed: [plan.grain_frame.wrapping_mul(7919).wrapping_add(17), 0, 0, 0],
    }
}

fn push_slots(plan: &FramePlan, slots: &mut Vec<DrawU>) {
    let (ow, oh) = (plan.width as f32, plan.height as f32);
    for it in &plan.items {
        let m = it.m;
        let i = it.inv;
        let (ed, rect) = match &it.edge {
            Some(e) => ([if e.mode == Edge::Reflect { 2.0 } else { 1.0 }, 0.0, 0.0, 0.0], e.rect),
            None => ([0.0; 4], [0.0; 4]),
        };
        let base = DrawU {
            m0: [m.a, m.b, m.c, 0.0],
            m1: [m.d, m.e, m.f, 0.0],
            i0: [i.a, i.b, i.c, 0.0],
            i1: [i.d, i.e, i.f, 0.0],
            tex: [it.tex.w as f32, it.tex.h as f32, it.lod, it.opacity],
            sh: [0.0; 4],
            off: [0.0, 0.0, ow, oh],
            gr0: it.grade.map_or([1.0, 1.0, 1.0, 0.0], |g| [g[0], g[1], g[2], g[3]]),
            gr1: it.grade.map_or([0.0; 4], |g| [g[4], g[5], g[6], 1.0]),
            ed,
            rect,
            _pad: [[0.0; 4]; 5],
        };
        if let Some(s) = &it.shadow {
            slots.push(DrawU { sh: [s.color[0], s.color[1], s.color[2], s.alpha], off: [s.offset[0], s.offset[1], ow, oh], ed: [0.0; 4], ..base });
        }
        slots.push(base);
    }
}

impl Backend for Gpu {
    fn name(&self) -> &'static str {
        "wgpu"
    }
    fn render(&mut self, plan: &FramePlan) -> Result<image::RgbaImage> {
        let mut enc = self.device.create_command_encoder(&Default::default());
        self.draw(plan, &mut enc);
        self.queue.submit([enc.finish()]);
        self.read_output()
    }
}
