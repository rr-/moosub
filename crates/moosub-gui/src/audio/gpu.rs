//! The spectrogram on wgpu, after `spikes/spectro`: the bins are layers
//! of one texture array, coloured by `spectro.wgsl`. The array has a fixed
//! number of slots, reused least recently drawn first, so the GPU memory
//! stays bounded (the spike grew pages without limit and reached 400 MiB).
//! A slot holds one 5-second bin at full width or, for a view wider than
//! the slots, a group of bins narrowed to share it (a coarser level of
//! detail; past a few texels a pixel the shader averages them anyway).

#![expect(
    clippy::cast_possible_truncation,
    reason = "bin sizes, slots and instance counts are far below 2^32"
)]

use std::num::NonZeroU64;

use eframe::egui::{self, Color32, PaintCallbackInfo, Rect};
use eframe::egui_wgpu::{self, CallbackResources, CallbackTrait, RenderState};
use eframe::wgpu;
use eframe::wgpu::util::DeviceExt as _;
use moosub_core::media::bin_cache::BinCache;
use moosub_core::media::spectrogram::{BIN_HEIGHT_PX, CORE_COLUMNS_PER_BIN};

/// How many bins the texture holds: 64 x 256 KiB = 16 MiB.
pub(crate) const SLOTS: usize = 64;
const WIDTH: u32 = CORE_COLUMNS_PER_BIN as u32;
const HEIGHT: u32 = BIN_HEIGHT_PX as u32;
/// The texture's size in bytes, the spectrogram's whole GPU budget.
const BIN_BYTES: usize = CORE_COLUMNS_PER_BIN * BIN_HEIGHT_PX;
const TEXTURE_BYTES: usize = SLOTS * BIN_BYTES;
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
    /// Where the quad goes, as fractions of the rect's width.
    span: [f32; 2],
    /// The part of its slot it shows.
    u: [f32; 2],
    layer: u32,
}

/// How many bins a slot holds at each level of detail; each divides the
/// bin's columns.
/// How many bins one frame reads and uploads at most; zooming out
/// would otherwise narrow `SLOTS * factor` bins in one go.
const UPLOADS_PER_FRAME: usize = 32;

const FACTORS: [usize; 5] = [1, 8, 40, 200, 1000];

/// The level of detail for bins `first..=last`: how many bins a slot
/// holds, the fewest that fit them all into the slots.
pub(crate) fn factor_for(first: usize, last: usize) -> usize {
    FACTORS
        .into_iter()
        .find(|&factor| (last / factor).saturating_sub(first / factor) < SLOTS)
        .unwrap_or(FACTORS[FACTORS.len() - 1])
}

/// What a slot holds: (bins per slot, group), group `g` being bins
/// `g * factor..(g + 1) * factor`.
type Key = (usize, usize);

/// What the paint callback finds in `callback_resources`.
struct Resources {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    instances: wgpu::Buffer,
}

/// Which group each slot holds, which of its bins are in it, and when
/// it was last drawn.
#[derive(Debug)]
pub(crate) struct Slots {
    keys: [Option<Key>; SLOTS],
    filled: [Vec<bool>; SLOTS],
    drawn: [u64; SLOTS],
    frame: u64,
}

impl Default for Slots {
    fn default() -> Self {
        Self {
            keys: [None; SLOTS],
            filled: std::array::from_fn(|_| Vec::new()),
            drawn: [0; SLOTS],
            frame: 0,
        }
    }
}

impl Slots {
    pub(crate) fn clear(&mut self) {
        self.keys = [None; SLOTS];
    }

    /// Start a frame: slots drawn from now on are not reused in it.
    pub(crate) const fn next_frame(&mut self) {
        self.frame += 1;
    }

    /// The slot holding `key`, marked drawn this frame.
    pub(crate) fn find(&mut self, key: Key) -> Option<usize> {
        let slot = self.keys.iter().position(|&held| held == Some(key))?;
        self.drawn[slot] = self.frame;
        Some(slot)
    }

    /// A slot for `key`, with none of its bins in yet: an empty one, else
    /// the one drawn longest ago; `None` if every slot is drawn this frame.
    pub(crate) fn claim(&mut self, key: Key) -> Option<usize> {
        let slot = (0..SLOTS)
            .filter(|&slot| self.keys[slot].is_none() || self.drawn[slot] < self.frame)
            .min_by_key(|&slot| (self.keys[slot].is_some(), self.drawn[slot]))?;
        self.keys[slot] = Some(key);
        self.drawn[slot] = self.frame;
        self.filled[slot].clear();
        self.filled[slot].resize(key.0, false);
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
    /// Which cache the slots hold bins of (the pane's count of its
    /// changes).
    generation: Option<u64>,
    /// A narrowed bin on its way up, and zeros to blank a slot with.
    scratch: Vec<u8>,
    zeros: Vec<u8>,
    drawn: Vec<Instance>,
    written: Vec<Instance>,
    written_uniforms: Option<Uniforms>,
    /// Bins this frame may still upload.
    budget: usize,
    /// Whether the last frame left bins in view for the next.
    pending: bool,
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
    /// Changes whenever `cache` may be another one.
    pub(crate) generation: u64,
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
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x2,
                        1 => Float32x2,
                        2 => Uint32
                    ],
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
            generation: None,
            scratch: Vec::with_capacity(BIN_BYTES),
            zeros: vec![0; BIN_BYTES],
            drawn: Vec::with_capacity(SLOTS),
            written: Vec::with_capacity(SLOTS),
            written_uniforms: None,
            budget: UPLOADS_PER_FRAME,
            pending: false,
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
        self.budget = UPLOADS_PER_FRAME;
        self.pending = false;
        let mut factor = 1;
        if let Some(view) = bins {
            if self.generation != Some(view.generation) {
                self.generation = Some(view.generation);
                self.slots.clear();
            }
            let n_bins = view.cache.n_bins().unwrap_or(0);
            let last = view.last.min(n_bins.saturating_sub(1));
            factor = factor_for(view.first, last);
            for group in view.first / factor..=last / factor {
                let key = (factor, group);
                let Some(slot) = self.slots.find(key).or_else(|| self.claim(key)) else {
                    continue;
                };
                self.fill(view.cache, slot, key, n_bins);
                let start = group * factor;
                let end = (start + factor).min(n_bins);
                if end > start {
                    self.drawn.push(Instance {
                        span: [(view.x_of_bin)(start), (view.x_of_bin)(end)],
                        u: [0.0, (end - start) as f32 / factor as f32],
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
        let k = bins.map_or(1.0, |view| view.texels_per_px / factor as f32);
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

    /// Whether bins in view are still to upload: paint again.
    pub(crate) const fn pending(&self) -> bool {
        self.pending
    }

    /// Claim a slot for `key` and blank it, so its bins not computed yet
    /// show the background.
    fn claim(&mut self, key: Key) -> Option<usize> {
        let slot = self.slots.claim(key)?;
        self.write(slot, 0, CORE_COLUMNS_PER_BIN, &self.zeros);
        Some(slot)
    }

    /// Put the computed bins of `key`'s group that `slot` lacks into it,
    /// each narrowed to its share of the slot's width.
    fn fill(&mut self, cache: &BinCache, slot: usize, key: Key, n_bins: usize) {
        let (factor, group) = key;
        let columns = CORE_COLUMNS_PER_BIN / factor;
        for offset in 0..factor {
            let bin = group * factor + offset;
            if bin >= n_bins || self.slots.filled[slot][offset] {
                continue;
            }
            if self.budget == 0 {
                // a computed bin waits for the next frame
                self.pending |= cache.with_bin(0, bin, |_| ()).is_some();
                continue;
            }
            let mut scratch = std::mem::take(&mut self.scratch);
            let narrowed = cache.with_bin(0, bin, |texels| {
                narrow(texels, factor, &mut scratch);
            });
            if narrowed.is_some() {
                self.budget -= 1;
                self.write(slot, offset * columns, columns, &scratch);
                self.slots.filled[slot][offset] = true;
            }
            self.scratch = scratch;
        }
    }

    /// Write `columns` columns of texels (row by row) into `slot` at `x`.
    fn write(&self, slot: usize, x: usize, columns: usize, texels: &[u8]) {
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: x as u32,
                    y: 0,
                    z: slot as u32,
                },
                aspect: wgpu::TextureAspect::All,
            },
            &texels[..columns * BIN_HEIGHT_PX],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(columns as u32),
                rows_per_image: Some(HEIGHT),
            },
            wgpu::Extent3d {
                width: columns as u32,
                height: HEIGHT,
                depth_or_array_layers: 1,
            },
        );
    }
}

/// A bin's texels (rows of `CORE_COLUMNS_PER_BIN`) with every `factor`
/// columns averaged into one, into `out`.
pub(crate) fn narrow(texels: &[u8], factor: usize, out: &mut Vec<u8>) {
    out.clear();
    if factor == 1 {
        out.extend_from_slice(texels);
        return;
    }
    for row in texels.as_chunks::<CORE_COLUMNS_PER_BIN>().0 {
        out.extend(row.chunks_exact(factor).map(|run| {
            let sum: usize = run.iter().map(|&texel| usize::from(texel)).sum();
            (sum / factor) as u8
        }));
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
            assert_eq!(slots.claim((1, bin)), Some(bin));
        }
        // every slot is drawn this frame: none to spare
        assert_eq!(slots.claim((1, SLOTS)), None);
        slots.next_frame();
        assert_eq!(slots.find((1, 0)), Some(0));
        // slot 0 was drawn just now, slot 1 longest ago
        assert_eq!(slots.claim((8, 0)), Some(1));
        assert_eq!(slots.find((1, 1)), None);
        assert_eq!(slots.filled[1], [false; 8]);
    }

    #[test]
    fn wide_views_take_coarser_levels_that_fit_the_slots() {
        assert_eq!(factor_for(0, SLOTS - 1), 1);
        assert_eq!(factor_for(3, SLOTS + 2), 1);
        assert_eq!(factor_for(0, SLOTS), 8);
        assert_eq!(factor_for(0, 8 * SLOTS - 1), 8);
        assert_eq!(factor_for(0, 8 * SLOTS), 40);
        assert_eq!(factor_for(0, 10_000_000), 1000);
        // a view that starts past the audio's end
        assert_eq!(factor_for(500, 3), 1);
        assert_eq!(factor_for(usize::MAX, 0), 1);
        for factor in FACTORS {
            assert_eq!(CORE_COLUMNS_PER_BIN % factor, 0);
        }
    }

    #[test]
    fn narrowing_averages_runs_of_columns() {
        let texels: Vec<u8> = (0..BIN_BYTES)
            .map(|i| if i % 2 == 0 { 10 } else { 30 })
            .collect();
        let mut out = Vec::new();
        narrow(&texels, 8, &mut out);
        assert_eq!(out.len(), BIN_BYTES / 8);
        assert!(out.iter().all(|&texel| texel == 20));
        narrow(&texels, 1, &mut out);
        assert_eq!(out, texels);
    }
}
