//! The spectrogram on wgpu, after `spikes/spectro`: each 5-second bin is
//! a layer of one texture array, coloured by `spectro.wgsl`. The array has
//! a fixed number of slots, reused least recently drawn first, so the GPU
//! memory stays bounded (the spike grew pages without limit and reached
//! 400 MiB); a view wider than the slots shows the first `SLOTS` bins.

#![expect(
    clippy::cast_possible_truncation,
    reason = "bin sizes, slots and instance counts are far below 2^32"
)]

use std::num::NonZeroU64;

use eframe::egui::{self, Color32, PaintCallbackInfo, Rect};
use eframe::egui_wgpu::{self, CallbackResources, CallbackTrait, RenderState};
use eframe::wgpu;
use eframe::wgpu::util::DeviceExt as _;
use visub_core::media::bin_cache::BinCache;
use visub_core::media::spectrogram::{BIN_HEIGHT_PX, CORE_COLUMNS_PER_BIN};

/// How many bins the texture holds: 64 x 256 KiB = 16 MiB.
pub(crate) const SLOTS: usize = 64;
const WIDTH: u32 = CORE_COLUMNS_PER_BIN as u32;
const HEIGHT: u32 = BIN_HEIGHT_PX as u32;
/// The texture's size in bytes, the spectrogram's whole GPU budget.
const TEXTURE_BYTES: usize = SLOTS * CORE_COLUMNS_PER_BIN * BIN_HEIGHT_PX;
const _: () = assert!(TEXTURE_BYTES <= 16 << 20, "the texture outgrew its budget");

#[repr(C)]
#[derive(Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    bg: [f32; 4],
    fg: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct Instance {
    span: [f32; 2],
    layer: u32,
}

/// What the paint callback finds in `callback_resources`.
struct Resources {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    instances: wgpu::Buffer,
}

/// Which bin each slot holds, and when it was last drawn.
#[derive(Debug)]
pub(crate) struct Slots {
    bins: [Option<usize>; SLOTS],
    drawn: [u64; SLOTS],
    frame: u64,
}

impl Default for Slots {
    fn default() -> Self {
        Self {
            bins: [None; SLOTS],
            drawn: [0; SLOTS],
            frame: 0,
        }
    }
}

impl Slots {
    pub(crate) fn clear(&mut self) {
        self.bins = [None; SLOTS];
    }

    /// Start a frame: slots drawn from now on are not reused in it.
    pub(crate) const fn next_frame(&mut self) {
        self.frame += 1;
    }

    /// The slot holding `bin`, marked drawn this frame.
    pub(crate) fn find(&mut self, bin: usize) -> Option<usize> {
        let slot = self.bins.iter().position(|&held| held == Some(bin))?;
        self.drawn[slot] = self.frame;
        Some(slot)
    }

    /// A slot for `bin`: an empty one, else the one drawn longest ago;
    /// `None` if every slot is drawn this frame.
    pub(crate) fn claim(&mut self, bin: usize) -> Option<usize> {
        let slot = (0..SLOTS)
            .filter(|&slot| self.bins[slot].is_none() || self.drawn[slot] < self.frame)
            .min_by_key(|&slot| (self.bins[slot].is_some(), self.drawn[slot]))?;
        self.bins[slot] = Some(bin);
        self.drawn[slot] = self.frame;
        Some(slot)
    }
}

/// The pane's half: the handles it writes through between frames.
pub(crate) struct Gpu {
    queue: wgpu::Queue,
    texture: wgpu::Texture,
    uniforms: wgpu::Buffer,
    instances: wgpu::Buffer,
    linearize: bool,
    slots: Slots,
    /// The cache the slots hold bins of, by address.
    cache: usize,
    drawn: Vec<Instance>,
    written: Vec<Instance>,
    written_uniforms: Option<Uniforms>,
}

impl std::fmt::Debug for Gpu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gpu")
            .field("slots", &self.slots)
            .finish_non_exhaustive()
    }
}

/// The bins to draw this frame, from [`Gpu::prepare`].
pub(crate) struct BinsInView<'a> {
    pub(crate) cache: &'a BinCache,
    pub(crate) first: usize,
    pub(crate) last: usize,
    /// The x (fraction of the rect's width) where `bin` starts.
    pub(crate) x_of_bin: &'a dyn Fn(usize) -> f32,
    /// Texels per point at this zoom.
    pub(crate) texels_per_px: f32,
}

impl Gpu {
    #[expect(clippy::too_many_lines, reason = "the pipeline's descriptors")]
    pub(crate) fn new(state: &RenderState) -> Self {
        let device = &state.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("spectrogram"),
            source: wgpu::ShaderSource::Wgsl(include_str!("spectro.wgsl").into()),
        });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("spectrogram"),
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                entry(
                    1,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
                entry(
                    2,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                ),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("spectrogram"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("spectrogram"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<Instance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Uint32],
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..wgpu::PrimitiveState::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: state.target_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("spectrogram bins"),
            size: wgpu::Extent3d {
                width: WIDTH,
                height: HEIGHT,
                depth_or_array_layers: SLOTS as u32,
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
            ..wgpu::TextureViewDescriptor::default()
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("spectrogram"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..wgpu::SamplerDescriptor::default()
        });
        let uniforms = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("spectrogram uniforms"),
            contents: bytemuck::bytes_of(&Uniforms {
                bg: [0.0; 4],
                fg: [0.0; 4],
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let instances = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("spectrogram instances"),
            size: (SLOTS * size_of::<Instance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spectrogram"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniforms.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
            ],
        });
        state.renderer.write().callback_resources.insert(Resources {
            pipeline,
            bind_group,
            instances: instances.clone(),
        });
        Self {
            queue: state.queue.clone(),
            texture,
            uniforms,
            instances,
            linearize: state.target_format.is_srgb(),
            slots: Slots::default(),
            cache: 0,
            drawn: Vec::with_capacity(SLOTS),
            written: Vec::with_capacity(SLOTS),
            written_uniforms: None,
        }
    }

    /// Upload the bins in view that are computed but not held, and write
    /// what to draw; returns how many quads. Writes nothing on a frame
    /// that draws what the last one did.
    pub(crate) fn prepare(
        &mut self,
        bins: Option<&BinsInView<'_>>,
        bg: Color32,
        fg: Color32,
    ) -> u32 {
        self.slots.next_frame();
        self.drawn.clear();
        if let Some(view) = bins {
            let address = std::ptr::from_ref(view.cache) as usize;
            if address != self.cache {
                self.cache = address;
                self.slots.clear();
            }
            let last = view.last.min(view.first + SLOTS - 1);
            for bin in view.first..=last {
                let slot = match self.slots.find(bin) {
                    Some(slot) => Some(slot),
                    None => self.upload(view.cache, bin),
                };
                if let Some(slot) = slot {
                    self.drawn.push(Instance {
                        span: [(view.x_of_bin)(bin), (view.x_of_bin)(bin + 1)],
                        layer: slot as u32,
                    });
                }
            }
        }
        let rgb = |c: Color32| {
            [
                f32::from(c.r()) / 255.0,
                f32::from(c.g()) / 255.0,
                f32::from(c.b()) / 255.0,
            ]
        };
        let [br, bg_, bb] = rgb(bg);
        let [fr, fg_, fb] = rgb(fg);
        let k = bins.map_or(1.0, |view| view.texels_per_px);
        let uniforms = Uniforms {
            bg: [br, bg_, bb, k],
            fg: [fr, fg_, fb, if self.linearize { 1.0 } else { 0.0 }],
        };
        if self.written_uniforms != Some(uniforms) {
            self.written_uniforms = Some(uniforms);
            self.queue
                .write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&uniforms));
        }
        if self.drawn != self.written && !self.drawn.is_empty() {
            self.queue
                .write_buffer(&self.instances, 0, bytemuck::cast_slice(&self.drawn));
            self.written.clone_from(&self.drawn);
        }
        self.drawn.len() as u32
    }

    fn upload(&mut self, cache: &BinCache, bin: usize) -> Option<usize> {
        let (queue, texture, slots) = (&self.queue, &self.texture, &mut self.slots);
        cache.with_bin(0, bin, |texels| {
            let slot = slots.claim(bin)?;
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: slot as u32,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                texels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(WIDTH),
                    rows_per_image: Some(HEIGHT),
                },
                wgpu::Extent3d {
                    width: WIDTH,
                    height: HEIGHT,
                    depth_or_array_layers: 1,
                },
            );
            Some(slot)
        })?
    }
}

/// Draws `count` quads of the bins written by [`Gpu::prepare`].
struct Paint {
    count: u32,
}

impl CallbackTrait for Paint {
    fn paint(
        &self,
        _info: PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &CallbackResources,
    ) {
        let Some(res) = resources.get::<Resources>() else {
            return;
        };
        pass.set_pipeline(&res.pipeline);
        pass.set_bind_group(0, &res.bind_group, &[]);
        let bytes = NonZeroU64::new(u64::from(self.count) * size_of::<Instance>() as u64);
        if let Some(size) = bytes {
            pass.set_vertex_buffer(0, res.instances.slice(..size.get()));
            pass.draw(0..4, 0..self.count);
        }
    }
}

/// The paint callback drawing `count` quads into `rect`.
pub(crate) fn shape(rect: Rect, count: u32) -> egui::Shape {
    egui::Shape::Callback(egui_wgpu::Callback::new_paint_callback(
        rect,
        Paint { count },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_take_empty_ones_then_the_least_recently_drawn() {
        let mut slots = Slots::default();
        slots.next_frame();
        for bin in 0..SLOTS {
            assert_eq!(slots.claim(bin), Some(bin));
        }
        // every slot is drawn this frame: none to spare
        assert_eq!(slots.claim(SLOTS), None);
        slots.next_frame();
        assert_eq!(slots.find(0), Some(0));
        // slot 0 was drawn just now, slot 1 longest ago
        assert_eq!(slots.claim(SLOTS), Some(1));
        assert_eq!(slots.find(1), None);
    }
}
