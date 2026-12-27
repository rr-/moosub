//! The wgpu half of the video pane, from `spikes/video/src/render.rs`:
//! the frame's YUV planes in three textures, turned into RGB by the
//! fragment shader with the frame's own matrix and range, and the
//! subtitles' coverage atlas drawn over it as instanced quads, in the
//! same egui paint callback.
//!
//! The pipeline lives in egui's `callback_resources` ([`Gpu`]); the
//! subtitles reach it through [`SharedSubs`], which the pane refills and
//! the callback uploads when its generation moved, so nothing is copied
//! into the callback each frame.

use std::sync::{Arc, Mutex, PoisonError};

use bytemuck::{Pod, Zeroable};
use eframe::egui::PaintCallbackInfo;
use eframe::egui_wgpu::{self, CallbackResources, CallbackTrait, RenderState, wgpu};
use moosub_core::media::video_frame::VideoFrame;
use moosub_render::atlas::Atlas;

use crate::video::color::{Mangle, sample_range, yuv_to_rgb};

const SHADER: &str = r"
struct VideoU {
    m0: vec4f, m1: vec4f, m2: vec4f,
    range: vec4f, // y_mul, y_add, c_mul, c_add
    flags: vec4f, // x: the target is sRGB
    crop: vec4f,  // the shown part of the picture: left, top, right, bottom
};
@group(0) @binding(0) var<uniform> vu: VideoU;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var ty: texture_2d<f32>;
@group(0) @binding(3) var tu: texture_2d<f32>;
@group(0) @binding(4) var tv: texture_2d<f32>;

struct VOut { @builtin(position) pos: vec4f, @location(0) uv: vec2f };

@vertex fn vs_video(@builtin(vertex_index) i: u32) -> VOut {
    let c = vec2f(f32(i & 1u), f32(i >> 1u));
    var o: VOut;
    o.pos = vec4f(c.x * 2.0 - 1.0, 1.0 - c.y * 2.0, 0.0, 1.0);
    o.uv = mix(vu.crop.xy, vu.crop.zw, c);
    return o;
}

fn to_linear(c: vec3f) -> vec3f {
    return select(pow((c + 0.055) / 1.055, vec3f(2.4)), c / 12.92, c <= vec3f(0.04045));
}

@fragment fn fs_video(in: VOut) -> @location(0) vec4f {
    let y = textureSample(ty, samp, in.uv).r * vu.range.x + vu.range.y;
    let cb = textureSample(tu, samp, in.uv).r * vu.range.z + vu.range.w;
    let cr = textureSample(tv, samp, in.uv).r * vu.range.z + vu.range.w;
    let ycc = vec3f(y, cb, cr);
    var rgb = clamp(vec3f(dot(vu.m0.xyz, ycc), dot(vu.m1.xyz, ycc), dot(vu.m2.xyz, ycc)), vec3f(0.0), vec3f(1.0));
    if (vu.flags.x > 0.5) { rgb = to_linear(rgb); }
    return vec4f(rgb, 1.0);
}

struct SubU { frame_px: vec2f, srgb: f32, _pad: f32 };
@group(0) @binding(0) var<uniform> su: SubU;
@group(0) @binding(1) var atlas: texture_2d<f32>;

struct SIn { @location(0) dst: vec4f, @location(1) uvr: vec4f, @location(2) color: vec4f };
struct SOut { @builtin(position) pos: vec4f, @location(0) uv: vec2f, @location(1) color: vec4f };

@vertex fn vs_sub(@builtin(vertex_index) i: u32, inst: SIn) -> SOut {
    let c = vec2f(f32(i & 1u), f32(i >> 1u));
    let px = inst.dst.xy + c * inst.dst.zw;
    var o: SOut;
    o.pos = vec4f(px.x / su.frame_px.x * 2.0 - 1.0, 1.0 - px.y / su.frame_px.y * 2.0, 0.0, 1.0);
    o.uv = mix(inst.uvr.xy, inst.uvr.zw, c);
    o.color = inst.color;
    return o;
}

@fragment fn fs_sub(in: SOut) -> @location(0) vec4f {
    let dims = vec2f(textureDimensions(atlas));
    let cov = textureLoad(atlas, vec2i(in.uv * dims), 0).r;
    let a = cov * in.color.a;
    var rgb = in.color.rgb;
    if (su.srgb > 0.5) { rgb = to_linear(rgb); }
    return vec4f(rgb * a, a);
}
";

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct VideoUniform {
    m: [[f32; 4]; 3],
    range: [f32; 4],
    flags: [f32; 4],
    crop: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SubUniform {
    frame_px: [f32; 2],
    srgb: f32,
    pad: f32,
}

/// One subtitle image as the vertex shader takes it.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SubQuad {
    dst: [f32; 4],
    uv: [f32; 4],
    color: [f32; 4],
}

/// The subtitles over the current frame, packed by the pane.
#[derive(Debug, Default)]
pub(crate) struct SubFrame {
    pub(crate) atlas: Atlas,
    /// The pane's size on screen in pixels, which the quads are in.
    pub(crate) frame_px: (u32, u32),
    /// The script's colour shift over this video (`color::mangle`).
    pub(crate) mangle: Option<Mangle>,
    /// Bumped whenever any of the above changed.
    pub(crate) generation: u64,
}

/// The pane's packed subtitles, shared with the paint callback.
pub(crate) type SharedSubs = Arc<Mutex<SubFrame>>;

/// Which frame was uploaded: its allocation, time and seek generation.
type FrameKey = (usize, i64, u64);

fn frame_key(frame: &Arc<VideoFrame>) -> FrameKey {
    (Arc::as_ptr(frame).addr(), frame.pts_ms, frame.generation)
}

struct YuvTextures {
    /// Luma size, chroma size and whether the texels are 16-bit.
    key: (u32, u32, u32, u32, bool),
    textures: [wgpu::Texture; 3],
    bind: wgpu::BindGroup,
}

struct AtlasTexture {
    width: u32,
    height: u32,
    texture: wgpu::Texture,
    bind: wgpu::BindGroup,
}

/// The video pipeline, kept in egui's callback resources.
pub(crate) struct Gpu {
    video_pipe: wgpu::RenderPipeline,
    sub_pipe: wgpu::RenderPipeline,
    video_layout: wgpu::BindGroupLayout,
    sub_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    video_uniform: wgpu::Buffer,
    sub_uniform: wgpu::Buffer,
    instances: wgpu::Buffer,
    instance_capacity: usize,
    instance_count: u32,
    yuv: Option<YuvTextures>,
    atlas: Option<AtlasTexture>,
    uploaded_frame: Option<FrameKey>,
    uploaded_crop: [f32; 4],
    uploaded_subs: Option<u64>,
    srgb: bool,
    has_16bit: bool,
    subs: SharedSubs,
    /// Samples shifted to 8 bits when 16-bit textures are missing.
    scratch: Vec<u8>,
    /// The quads with their atlas rectangles rescaled to the texture.
    quads: Vec<SubQuad>,
}

const fn flag(on: bool) -> f32 {
    if on { 1.0 } else { 0.0 }
}

fn size_u32(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// Builds the pipeline into `render_state`'s callback resources, where
/// [`VideoCallback`] finds it, reading subtitles from `subs`.
#[expect(clippy::too_many_lines, reason = "one wgpu pipeline description")]
pub(crate) fn install(render_state: &RenderState, subs: SharedSubs) {
    let device = &render_state.device;
    let srgb = render_state.target_format.is_srgb();
    let has_16bit = device
        .features()
        .contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("video shader"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let texture_entry = |binding, filterable| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    let uniform_entry = wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    let video_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("video layout"),
        entries: &[
            uniform_entry,
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            texture_entry(2, true),
            texture_entry(3, true),
            texture_entry(4, true),
        ],
    });
    let sub_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("subtitle layout"),
        entries: &[uniform_entry, texture_entry(1, false)],
    });
    let pipeline = |layout: &wgpu::BindGroupLayout,
                    vertex: &str,
                    fragment: &str,
                    buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
                    blend: wgpu::BlendState| {
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(layout)],
            ..Default::default()
        });
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(vertex),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some(vertex),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers,
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(fragment),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: render_state.target_format,
                    blend: Some(blend),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    };
    let video_pipe = pipeline(
        &video_layout,
        "vs_video",
        "fs_video",
        &[],
        wgpu::BlendState::REPLACE,
    );
    let sub_pipe = pipeline(
        &sub_layout,
        "vs_sub",
        "fs_sub",
        &[Some(wgpu::VertexBufferLayout {
            array_stride: size_of::<SubQuad>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4],
        })],
        wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
    );
    let buffer = |label, size: usize, usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: size as u64,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    };
    let instance_capacity = 256;
    let gpu = Gpu {
        video_uniform: buffer(
            "video uniform",
            size_of::<VideoUniform>(),
            wgpu::BufferUsages::UNIFORM,
        ),
        sub_uniform: buffer(
            "subtitle uniform",
            size_of::<SubUniform>(),
            wgpu::BufferUsages::UNIFORM,
        ),
        instances: buffer(
            "subtitle quads",
            size_of::<SubQuad>() * instance_capacity,
            wgpu::BufferUsages::VERTEX,
        ),
        instance_capacity,
        instance_count: 0,
        sampler: device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        }),
        video_pipe,
        sub_pipe,
        video_layout,
        sub_layout,
        yuv: None,
        atlas: None,
        uploaded_frame: None,
        uploaded_crop: [0.0; 4],
        uploaded_subs: None,
        srgb,
        has_16bit,
        subs,
        scratch: Vec::new(),
        quads: Vec::new(),
    };
    render_state.renderer.write().callback_resources.insert(gpu);
}

/// Paints `frame`, its `crop` part stretched over `picture` (left, top,
/// width, height in pixels within the callback's rectangle, the pane),
/// with the subtitles of generation `subs` over the whole rectangle.
pub(crate) struct VideoCallback {
    pub(crate) frame: Arc<VideoFrame>,
    pub(crate) crop: [f32; 4],
    pub(crate) picture: [u32; 4],
    pub(crate) subs: u64,
}

impl CallbackTrait for VideoCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &egui_wgpu::ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(gpu) = resources.get_mut::<Gpu>() else {
            return Vec::new();
        };
        let key = frame_key(&self.frame);
        if gpu.uploaded_frame != Some(key)
            || gpu.uploaded_crop.map(f32::to_bits) != self.crop.map(f32::to_bits)
        {
            gpu.upload_frame(device, queue, &self.frame, self.crop);
            gpu.uploaded_frame = Some(key);
            gpu.uploaded_crop = self.crop;
        }
        if gpu.uploaded_subs != Some(self.subs) {
            gpu.upload_subs(device, queue);
        }
        Vec::new()
    }

    fn paint(
        &self,
        info: PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &CallbackResources,
    ) {
        let Some(gpu) = resources.get::<Gpu>() else {
            return;
        };
        let pane = info.viewport_in_pixels();
        if let Some(yuv) = &gpu.yuv {
            // egui clamps the pane to the screen; keep the picture in it
            let [x, y, w, h] = self.picture.map(px_f32);
            let w = w.min(px_f32_i(pane.width_px) - x);
            let h = h.min(px_f32_i(pane.height_px) - y);
            if w <= 0.0 || h <= 0.0 {
                return;
            }
            let (left, top) = (px_f32_i(pane.left_px), px_f32_i(pane.top_px));
            pass.set_viewport(left + x, top + y, w, h, 0.0, 1.0);
            pass.set_pipeline(&gpu.video_pipe);
            pass.set_bind_group(0, &yuv.bind, &[]);
            pass.draw(0..4, 0..1);
            pass.set_viewport(
                px_f32_i(pane.left_px),
                px_f32_i(pane.top_px),
                px_f32_i(pane.width_px),
                px_f32_i(pane.height_px),
                0.0,
                1.0,
            );
        }
        if let Some(atlas) = &gpu.atlas
            && gpu.instance_count > 0
        {
            pass.set_pipeline(&gpu.sub_pipe);
            pass.set_bind_group(0, &atlas.bind, &[]);
            pass.set_vertex_buffer(0, gpu.instances.slice(..));
            pass.draw(0..4, 0..gpu.instance_count);
        }
    }
}

#[expect(clippy::cast_precision_loss, reason = "screen pixels")]
const fn px_f32(v: u32) -> f32 {
    v as f32
}

#[expect(clippy::cast_precision_loss, reason = "screen pixels")]
const fn px_f32_i(v: i32) -> f32 {
    v as f32
}

fn texture(
    device: &wgpu::Device,
    label: &str,
    (width, height): (u32, u32),
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn write_texture(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    data: &[u8],
    bytes_per_row: usize,
    (width, height): (u32, u32),
) {
    queue.write_texture(
        texture.as_image_copy(),
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size_u32(bytes_per_row)),
            rows_per_image: None,
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
}

/// Appends `plane`'s samples, wider than 8 bits, rounded down to 8.
fn shift_to_8_bits(plane: &moosub_core::media::video_frame::Plane, bits: u8, out: &mut Vec<u8>) {
    let shift = bits - 8;
    let half = (1_u32 << shift) >> 1;
    for row in 0..plane.height {
        let line = &plane.data[row * plane.stride..][..plane.width * 2];
        out.extend(line.as_chunks::<2>().0.iter().map(|pair| {
            let sample = u32::from(u16::from_le_bytes(*pair));
            u8::try_from((sample + half) >> shift).unwrap_or(u8::MAX)
        }));
    }
}

impl Gpu {
    fn upload_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &VideoFrame,
        crop: [f32; 4],
    ) {
        let bits = frame.layout.bits;
        let wide = bits > 8 && self.has_16bit;
        let chroma = &frame.planes[1];
        let key = (
            frame.layout.width,
            frame.layout.height,
            size_u32(chroma.width),
            size_u32(chroma.height),
            wide,
        );
        if self.yuv.as_ref().is_none_or(|yuv| yuv.key != key) {
            let format = if wide {
                wgpu::TextureFormat::R16Unorm
            } else {
                wgpu::TextureFormat::R8Unorm
            };
            let textures = [
                texture(device, "luma", (key.0, key.1), format),
                texture(device, "cb", (key.2, key.3), format),
                texture(device, "cr", (key.2, key.3), format),
            ];
            let views = textures
                .each_ref()
                .map(|texture| texture.create_view(&wgpu::TextureViewDescriptor::default()));
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("yuv"),
                layout: &self.video_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.video_uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&views[0]),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&views[1]),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(&views[2]),
                    },
                ],
            });
            self.yuv = Some(YuvTextures {
                key,
                textures,
                bind,
            });
        }
        let Some(yuv) = &self.yuv else {
            return;
        };
        for (texture, plane) in yuv.textures.iter().zip(&frame.planes) {
            let size = (size_u32(plane.width), size_u32(plane.height));
            if bits > 8 && !wide {
                self.scratch.clear();
                shift_to_8_bits(plane, bits, &mut self.scratch);
                write_texture(queue, texture, &self.scratch, plane.width, size);
            } else {
                write_texture(queue, texture, &plane.data, plane.stride, size);
            }
        }
        let uniform = VideoUniform {
            m: yuv_to_rgb(frame.color.matrix),
            range: sample_range(frame.color, bits, wide),
            flags: [flag(self.srgb), 0.0, 0.0, 0.0],
            crop,
        };
        queue.write_buffer(&self.video_uniform, 0, bytemuck::bytes_of(&uniform));
    }

    #[expect(
        clippy::cast_precision_loss,
        reason = "texture sizes are far below f32's exact range"
    )]
    fn upload_subs(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let subs = self.subs.lock().unwrap_or_else(PoisonError::into_inner);
        self.uploaded_subs = Some(subs.generation);
        let quads = subs.atlas.quads();
        self.instance_count = size_u32(quads.len());
        if quads.is_empty() {
            return;
        }
        let (width, height) = (subs.atlas.width(), subs.atlas.height());
        if self
            .atlas
            .as_ref()
            .is_none_or(|atlas| atlas.width < width || atlas.height < height)
        {
            // grown to a power of two, so a growing sign does not make a
            // texture a frame
            let size = (width, height.next_power_of_two().max(256));
            let texture = texture(device, "subtitle atlas", size, wgpu::TextureFormat::R8Unorm);
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("subtitles"),
                layout: &self.sub_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.sub_uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                ],
            });
            self.atlas = Some(AtlasTexture {
                width: size.0,
                height: size.1,
                texture,
                bind,
            });
        }
        let Some(atlas) = &self.atlas else {
            return;
        };
        write_texture(
            queue,
            &atlas.texture,
            subs.atlas.data(),
            width as usize,
            (width, height),
        );
        // the atlas rectangles are fractions of the packed size
        let (sx, sy) = (
            width as f32 / atlas.width as f32,
            height as f32 / atlas.height as f32,
        );
        self.quads.clear();
        self.quads.extend(quads.iter().map(|quad| {
            let [left, top, right, bottom] = quad.uv;
            SubQuad {
                dst: quad.dst,
                uv: [left * sx, top * sy, right * sx, bottom * sy],
                color: subs
                    .mangle
                    .map_or(quad.rgba, |mangle| mangle.apply(quad.rgba)),
            }
        }));
        if self.quads.len() > self.instance_capacity {
            self.instance_capacity = self.quads.len().next_power_of_two();
            self.instances = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("subtitle quads"),
                size: (self.instance_capacity * size_of::<SubQuad>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        queue.write_buffer(&self.instances, 0, bytemuck::cast_slice(&self.quads));
        #[expect(
            clippy::cast_precision_loss,
            reason = "screen sizes are far below f32's exact range"
        )]
        let uniform = SubUniform {
            frame_px: [subs.frame_px.0 as f32, subs.frame_px.1 as f32],
            srgb: flag(self.srgb),
            pad: 0.0,
        };
        queue.write_buffer(&self.sub_uniform, 0, bytemuck::bytes_of(&uniform));
    }
}
