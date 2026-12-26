//! wgpu side: YUV planes in three textures, converted to RGB in the
//! fragment shader, and libass bitmaps packed into one R8 atlas, drawn as
//! instanced quads over the video in the same render pass (an egui paint
//! callback).

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use eframe::egui_wgpu::{self, wgpu};

use crate::decode::{ColorInfo, VideoFrame};

const SHADER: &str = r#"
struct VideoU {
    m0: vec4f, m1: vec4f, m2: vec4f,
    range: vec4f, // y_mul, y_add, c_mul, c_add
    flags: vec4f, // x: target is sRGB
};
@group(0) @binding(0) var<uniform> vu: VideoU;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var ty: texture_2d<f32>;
@group(0) @binding(3) var tu: texture_2d<f32>;
@group(0) @binding(4) var tv: texture_2d<f32>;

struct VOut { @builtin(position) pos: vec4f, @location(0) uv: vec2f };

@vertex fn vs_video(@builtin(vertex_index) i: u32) -> VOut {
    let uv = vec2f(f32(i & 1u), f32(i >> 1u));
    var o: VOut;
    o.pos = vec4f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    o.uv = uv;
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
"#;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct VideoUniform {
    m: [[f32; 4]; 3],
    range: [f32; 4],
    flags: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SubUniform {
    frame_px: [f32; 2],
    srgb: f32,
    _pad: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct SubQuad {
    pub dst: [f32; 4],
    pub uv: [f32; 4],
    pub color: [f32; 4],
}

/// libass output packed for upload: an R8 atlas plus one quad per bitmap,
/// in frame (on-screen video rect) pixels.
pub struct SubFrame {
    pub generation: u64,
    pub frame_px: (u32, u32),
    pub atlas: Vec<u8>,
    pub atlas_w: u32,
    pub atlas_h: u32,
    pub quads: Vec<SubQuad>,
}

impl SubFrame {
    pub fn empty() -> Self {
        Self::empty_at(0, (1, 1))
    }

    pub fn empty_at(generation: u64, frame_px: (u32, u32)) -> Self {
        Self {
            generation,
            frame_px,
            atlas: Vec::new(),
            atlas_w: 0,
            atlas_h: 0,
            quads: Vec::new(),
        }
    }
}

/// Shelf-packs libass bitmaps into a fresh atlas.
pub struct AtlasBuilder {
    width: usize,
    x: usize,
    y: usize,
    shelf_h: usize,
    frame: SubFrame,
}

impl AtlasBuilder {
    pub fn new(generation: u64, frame_px: (u32, u32)) -> Self {
        Self {
            width: (frame_px.0 as usize).clamp(256, 4096),
            x: 0,
            y: 0,
            shelf_h: 0,
            frame: SubFrame::empty_at(generation, frame_px),
        }
    }

    pub fn add(&mut self, img: &crate::ass::Image<'_>) {
        let (w, h) = (img.w.min(self.width), img.h);
        if self.x + w > self.width {
            self.x = 0;
            self.y += self.shelf_h + 1;
            self.shelf_h = 0;
        }
        let (ax, ay) = (self.x, self.y);
        self.x += w + 1;
        self.shelf_h = self.shelf_h.max(h);
        let need = (ay + h) * self.width;
        if self.frame.atlas.len() < need {
            self.frame.atlas.resize(need, 0);
        }
        for row in 0..h {
            let src = &img.bitmap[row * img.stride..row * img.stride + w];
            let off = (ay + row) * self.width + ax;
            self.frame.atlas[off..off + w].copy_from_slice(src);
        }
        let c = img.color;
        let color = [
            (c >> 24) as f32 / 255.0,
            ((c >> 16) & 0xff) as f32 / 255.0,
            ((c >> 8) & 0xff) as f32 / 255.0,
            (255 - (c & 0xff)) as f32 / 255.0,
        ];
        self.frame.quads.push(SubQuad {
            dst: [img.x as f32, img.y as f32, w as f32, h as f32],
            // Pixel coordinates for now; normalized in `finish`.
            uv: [ax as f32, ay as f32, (ax + w) as f32, (ay + h) as f32],
            color,
        });
    }

    pub fn finish(mut self) -> SubFrame {
        let h = (self.y + self.shelf_h).max(1);
        self.frame.atlas.resize(h * self.width, 0);
        self.frame.atlas_w = self.width as u32;
        self.frame.atlas_h = h as u32;
        let (aw, ah) = (self.width as f32, h as f32);
        for q in &mut self.frame.quads {
            q.uv = [q.uv[0] / aw, q.uv[1] / ah, q.uv[2] / aw, q.uv[3] / ah];
        }
        self.frame
    }
}

struct YuvTextures {
    key: (u32, u32, u32, u32, bool),
    tex: [wgpu::Texture; 3],
    bind: wgpu::BindGroup,
}

struct Atlas {
    w: u32,
    h: u32,
    tex: wgpu::Texture,
    bind: wgpu::BindGroup,
}

pub struct Gpu {
    video_pipe: wgpu::RenderPipeline,
    sub_pipe: wgpu::RenderPipeline,
    video_bgl: wgpu::BindGroupLayout,
    sub_bgl: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    video_ubuf: wgpu::Buffer,
    sub_ubuf: wgpu::Buffer,
    inst_buf: wgpu::Buffer,
    inst_cap: usize,
    inst_count: u32,
    yuv: Option<YuvTextures>,
    atlas: Option<Atlas>,
    uploaded_frame: u64,
    uploaded_subs: u64,
    srgb: bool,
    pub has_16bit: bool,
    scratch: Vec<u8>,
}

pub fn init(rs: &egui_wgpu::RenderState) -> bool {
    let device = &rs.device;
    let srgb = rs.target_format.is_srgb();
    let has_16bit = device
        .features()
        .contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("spike shader"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let tex_entry = |binding, filterable| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    let ubuf_entry = wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    let video_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("video bgl"),
        entries: &[
            ubuf_entry,
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            tex_entry(2, true),
            tex_entry(3, true),
            tex_entry(4, true),
        ],
    });
    let sub_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("sub bgl"),
        entries: &[ubuf_entry, tex_entry(1, false)],
    });
    let pipe = |bgl: &wgpu::BindGroupLayout,
                vs: &str,
                fs: &str,
                buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
                blend: wgpu::BlendState| {
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(bgl)],
            ..Default::default()
        });
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(vs),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some(vs),
                compilation_options: Default::default(),
                buffers,
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(fs),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: rs.target_format,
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
    let video_pipe = pipe(
        &video_bgl,
        "vs_video",
        "fs_video",
        &[],
        wgpu::BlendState::REPLACE,
    );
    let sub_pipe = pipe(
        &sub_bgl,
        "vs_sub",
        "fs_sub",
        &[Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<SubQuad>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4],
        })],
        wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
    );
    let buf = |label, size, usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    };
    let gpu = Gpu {
        video_ubuf: buf(
            "video u",
            std::mem::size_of::<VideoUniform>() as u64,
            wgpu::BufferUsages::UNIFORM,
        ),
        sub_ubuf: buf(
            "sub u",
            std::mem::size_of::<SubUniform>() as u64,
            wgpu::BufferUsages::UNIFORM,
        ),
        inst_buf: buf("sub inst", 48 * 256, wgpu::BufferUsages::VERTEX),
        inst_cap: 256,
        inst_count: 0,
        sampler: device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        }),
        video_pipe,
        sub_pipe,
        video_bgl,
        sub_bgl,
        yuv: None,
        atlas: None,
        uploaded_frame: 0,
        uploaded_subs: u64::MAX,
        srgb,
        has_16bit,
        scratch: Vec::new(),
    };
    rs.renderer.write().callback_resources.insert(gpu);
    has_16bit
}

/// The YUV→RGB matrix rows for (Y, Cb, Cr), from Kr and Kb.
fn matrix(c: &ColorInfo) -> [[f32; 4]; 3] {
    let (kr, kb) = c.kr_kb;
    let kg = 1.0 - kr - kb;
    [
        [1.0, 0.0, 2.0 * (1.0 - kr), 0.0],
        [
            1.0,
            -2.0 * kb * (1.0 - kb) / kg,
            -2.0 * kr * (1.0 - kr) / kg,
            0.0,
        ],
        [1.0, 2.0 * (1.0 - kb), 0.0, 0.0],
    ]
}

/// Maps a normalized texture sample back to Y in [0,1] and Cb/Cr in
/// [-0.5,0.5]: `y = s * mul + add`.
fn range(c: &ColorInfo, bits: u8, uploaded_16: bool) -> [f32; 4] {
    let container = if uploaded_16 { 65535.0 } else { 255.0 };
    // Samples uploaded as 8-bit have been shifted down to 8 bits.
    let b = if uploaded_16 { bits } else { 8 } as i32;
    let step = 2f32.powi(b - 8);
    let max = 2f32.powi(b) - 1.0;
    if c.full_range {
        let mid = 2f32.powi(b - 1);
        [container / max, 0.0, container / max, -mid / max]
    } else {
        [
            container / (219.0 * step),
            -16.0 / 219.0,
            container / (224.0 * step),
            -128.0 / 224.0,
        ]
    }
}

pub struct VideoCallback {
    pub frame: Option<Arc<VideoFrame>>,
    pub subs: Arc<SubFrame>,
}

impl egui_wgpu::CallbackTrait for VideoCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &egui_wgpu::ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        res: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(gpu) = res.get_mut::<Gpu>() else {
            return Vec::new();
        };
        if let Some(f) = &self.frame
            && f.id != gpu.uploaded_frame
        {
            gpu.upload_frame(device, queue, f);
        }
        if self.subs.generation != gpu.uploaded_subs {
            gpu.upload_subs(device, queue, &self.subs);
        }
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        res: &egui_wgpu::CallbackResources,
    ) {
        let Some(gpu) = res.get::<Gpu>() else {
            return;
        };
        if let Some(yuv) = &gpu.yuv {
            pass.set_pipeline(&gpu.video_pipe);
            pass.set_bind_group(0, &yuv.bind, &[]);
            pass.draw(0..4, 0..1);
        }
        if let Some(atlas) = &gpu.atlas
            && gpu.inst_count > 0
        {
            pass.set_pipeline(&gpu.sub_pipe);
            pass.set_bind_group(0, &atlas.bind, &[]);
            pass.set_vertex_buffer(0, gpu.inst_buf.slice(..));
            pass.draw(0..4, 0..gpu.inst_count);
        }
    }
}

use eframe::egui;

impl Gpu {
    fn upload_frame(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, f: &VideoFrame) {
        let wide = f.bits > 8 && self.has_16bit;
        let key = (
            f.width,
            f.height,
            f.planes[1].width as u32,
            f.planes[1].height as u32,
            wide,
        );
        if self.yuv.as_ref().is_none_or(|y| y.key != key) {
            let format = if wide {
                wgpu::TextureFormat::R16Unorm
            } else {
                wgpu::TextureFormat::R8Unorm
            };
            let mk = |w: u32, h: u32| {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("yuv plane"),
                    size: wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                })
            };
            let tex = [mk(key.0, key.1), mk(key.2, key.3), mk(key.2, key.3)];
            let views: Vec<_> = tex
                .iter()
                .map(|t| t.create_view(&Default::default()))
                .collect();
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("yuv bind"),
                layout: &self.video_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.video_ubuf.as_entire_binding(),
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
            self.yuv = Some(YuvTextures { key, tex, bind });
        }
        let yuv = self.yuv.as_ref().expect("textures just made");
        for (tex, plane) in yuv.tex.iter().zip(&f.planes) {
            let (data, stride): (&[u8], usize) = if f.bits > 8 && !wide {
                // No 16-bit textures: shift down to 8 bits on the CPU.
                let shift = f.bits - 8;
                self.scratch.clear();
                for row in 0..plane.height {
                    let line = &plane.data[row * plane.stride..][..plane.width * 2];
                    self.scratch.extend(
                        line.as_chunks::<2>()
                            .0
                            .iter()
                            .map(|p| (u16::from_le_bytes(*p) >> shift) as u8),
                    );
                }
                (&self.scratch, plane.width)
            } else {
                (&plane.data, plane.stride)
            };
            queue.write_texture(
                tex.as_image_copy(),
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride as u32),
                    rows_per_image: None,
                },
                wgpu::Extent3d {
                    width: plane.width as u32,
                    height: plane.height as u32,
                    depth_or_array_layers: 1,
                },
            );
        }
        let u = VideoUniform {
            m: matrix(&f.color),
            range: range(&f.color, f.bits, wide),
            flags: [if self.srgb { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0],
        };
        queue.write_buffer(&self.video_ubuf, 0, bytemuck::bytes_of(&u));
        self.uploaded_frame = f.id;
    }

    fn upload_subs(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, s: &SubFrame) {
        self.uploaded_subs = s.generation;
        self.inst_count = s.quads.len() as u32;
        if s.quads.is_empty() {
            return;
        }
        if self
            .atlas
            .as_ref()
            .is_none_or(|a| a.w < s.atlas_w || a.h < s.atlas_h)
        {
            let (w, h) = (s.atlas_w, s.atlas_h.next_power_of_two().max(256));
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("sub atlas"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = tex.create_view(&Default::default());
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("sub bind"),
                layout: &self.sub_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.sub_ubuf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                ],
            });
            self.atlas = Some(Atlas { w, h, tex, bind });
        }
        let atlas = self.atlas.as_ref().expect("atlas just made");
        queue.write_texture(
            atlas.tex.as_image_copy(),
            &s.atlas,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(s.atlas_w),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width: s.atlas_w,
                height: s.atlas_h,
                depth_or_array_layers: 1,
            },
        );
        // UVs were normalized to the packed size; rescale to the texture.
        let (sx, sy) = (
            s.atlas_w as f32 / atlas.w as f32,
            s.atlas_h as f32 / atlas.h as f32,
        );
        let quads: Vec<SubQuad> = s
            .quads
            .iter()
            .map(|q| SubQuad {
                uv: [q.uv[0] * sx, q.uv[1] * sy, q.uv[2] * sx, q.uv[3] * sy],
                ..*q
            })
            .collect();
        if quads.len() > self.inst_cap {
            self.inst_cap = quads.len().next_power_of_two();
            self.inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("sub inst"),
                size: (self.inst_cap * std::mem::size_of::<SubQuad>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        queue.write_buffer(&self.inst_buf, 0, bytemuck::cast_slice(&quads));
        let u = SubUniform {
            frame_px: [s.frame_px.0 as f32, s.frame_px.1 as f32],
            srgb: if self.srgb { 1.0 } else { 0.0 },
            _pad: 0.0,
        };
        queue.write_buffer(&self.sub_ubuf, 0, bytemuck::bytes_of(&u));
    }
}
