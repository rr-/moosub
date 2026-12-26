//! wgpu side: bins live in R8 texture arrays ("pages") of 256 layers, one
//! layer per bin. Each frame uploads only bins that just arrived, then
//! rewrites a small instance buffer (one quad per visible bin) and the
//! uniforms. Scroll and zoom touch nothing else.

use std::sync::Mutex;

use eframe::egui_wgpu::{self, CallbackResources, CallbackTrait, ScreenDescriptor};
use eframe::wgpu;
use eframe::wgpu::util::DeviceExt;

use crate::spectro::{ATLAS_WIDTH, Bin, HEIGHT};

pub const PAGE_LAYERS: u32 = 256;
const MAX_STOPS: usize = 8;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Uniforms {
    pub level: [f32; 4],
    pub contrast: [f32; 4],
    pub stops: [[f32; 4]; MAX_STOPS],
}

impl Uniforms {
    /// `stops` are sRGB colours spread evenly from the floor to the ceiling.
    pub fn new(level: [f32; 4], floor: f32, ceiling: f32, stops: &[[f32; 3]]) -> Self {
        let mut packed = [[0.0; 4]; MAX_STOPS];
        for (dst, src) in packed.iter_mut().zip(stops) {
            *dst = [src[0], src[1], src[2], 1.0];
        }
        let count = stops.len().clamp(1, MAX_STOPS) as f32;
        Self {
            level,
            contrast: [floor, ceiling, count, 0.0],
            stops: packed,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Instance {
    /// Left and right edge as fractions of the spectrogram rect's width.
    pub span: [f32; 2],
    pub bin: u32,
    pub _pad: u32,
}

struct Page {
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

pub struct Resources {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    uniforms: wgpu::Buffer,
    instances: wgpu::Buffer,
    instance_capacity: usize,
    pages: Vec<Page>,
    linearize: bool,
    /// Texture bytes allocated so far.
    pub texture_bytes: u64,
}

impl Resources {
    pub fn install(state: &egui_wgpu::RenderState) {
        let device = &state.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("spectro"),
            source: wgpu::ShaderSource::Wgsl(include_str!("spectro.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("spectro"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("spectro"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("spectro"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Instance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Uint32],
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: state.target_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("spectro"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let uniforms = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("spectro uniforms"),
            contents: bytemuck::bytes_of(&Uniforms::new([0.0; 4], 0.0, 1.0, &[[0.0; 3]])),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let instance_capacity = 4096;
        let instances = Self::instance_buffer(device, instance_capacity);
        let resources = Self {
            pipeline,
            layout,
            sampler,
            uniforms,
            instances,
            instance_capacity,
            pages: Vec::new(),
            linearize: state.target_format.is_srgb(),
            texture_bytes: 0,
        };
        state.renderer.write().callback_resources.insert(resources);
    }

    fn instance_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("spectro instances"),
            size: (capacity * std::mem::size_of::<Instance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, bin: &Bin) {
        let page = bin.index / PAGE_LAYERS as usize;
        while self.pages.len() <= page {
            self.add_page(device);
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.pages[page].texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: (bin.index % PAGE_LAYERS as usize) as u32,
                },
                aspect: wgpu::TextureAspect::All,
            },
            &bin.texels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(ATLAS_WIDTH),
                rows_per_image: Some(HEIGHT),
            },
            wgpu::Extent3d {
                width: ATLAS_WIDTH,
                height: HEIGHT,
                depth_or_array_layers: 1,
            },
        );
    }

    fn add_page(&mut self, device: &wgpu::Device) {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("spectro page"),
            size: wgpu::Extent3d {
                width: ATLAS_WIDTH,
                height: HEIGHT,
                depth_or_array_layers: PAGE_LAYERS,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spectro page"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniforms.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
            ],
        });
        self.texture_bytes += ATLAS_WIDTH as u64 * HEIGHT as u64 * PAGE_LAYERS as u64;
        self.pages.push(Page {
            texture,
            bind_group,
        });
    }
}

/// One frame's spectrogram draw: new bins to upload, the visible quads
/// (sorted by bin, so each page's quads are contiguous) and the uniforms.
pub struct Callback {
    pub uploads: Mutex<Vec<Bin>>,
    pub instances: Vec<Instance>,
    pub uniforms: Uniforms,
}

impl CallbackTrait for Callback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let res: &mut Resources = resources.get_mut().unwrap();
        for bin in self.uploads.lock().unwrap().drain(..) {
            res.upload(device, queue, &bin);
        }
        if self.instances.len() > res.instance_capacity {
            res.instance_capacity = self.instances.len().next_power_of_two();
            res.instances = Resources::instance_buffer(device, res.instance_capacity);
        }
        queue.write_buffer(&res.instances, 0, bytemuck::cast_slice(&self.instances));
        let mut uniforms = self.uniforms;
        uniforms.contrast[3] = if res.linearize { 1.0 } else { 0.0 };
        queue.write_buffer(&res.uniforms, 0, bytemuck::bytes_of(&uniforms));
        Vec::new()
    }

    fn paint(
        &self,
        _info: eframe::egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &CallbackResources,
    ) {
        let res: &Resources = resources.get().unwrap();
        if self.instances.is_empty() {
            return;
        }
        pass.set_pipeline(&res.pipeline);
        pass.set_vertex_buffer(0, res.instances.slice(..));
        let mut start = 0;
        while start < self.instances.len() {
            let page = self.instances[start].bin / PAGE_LAYERS;
            let mut end = start + 1;
            while end < self.instances.len() && self.instances[end].bin / PAGE_LAYERS == page {
                end += 1;
            }
            let Some(page) = res.pages.get(page as usize) else {
                start = end;
                continue;
            };
            pass.set_bind_group(0, &page.bind_group, &[]);
            pass.draw(0..4, start as u32..end as u32);
            start = end;
        }
    }
}
