// One instanced quad per 5-second bin. The callback's viewport is the
// spectrogram rect, so x0/x1 are fractions of its width.

struct Uniforms {
    // atlas x offset and width of the chosen level, atlas width,
    // and atlas texels per physical pixel at that level
    level: vec4<f32>,
    // floor, ceiling (0..1 of the byte range), stop count, linearize flag
    contrast: vec4<f32>,
    stops: array<vec4<f32>, 8>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var tex: texture_2d_array<f32>;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) layer: u32,
};

@vertex
fn vs(
    @builtin(vertex_index) vi: u32,
    @location(0) span: vec2<f32>,
    @location(1) layer: u32,
) -> VOut {
    let corner = vec2<f32>(f32(vi & 1u), f32(vi >> 1u));
    let x = mix(span.x, span.y, corner.x);
    var out: VOut;
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - corner.y * 2.0, 0.0, 1.0);
    out.uv = corner;
    out.layer = layer % 256u;
    return out;
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let off = u.level.x;
    let w = u.level.y;
    let atlas_w = u.level.z;
    let k = u.level.w;
    let tx = off + in.uv.x * w;
    // Box-filter the pixel's horizontal footprint: up to 16 taps, and the
    // CPU picks a level that keeps the footprint within 16 texels.
    let n = clamp(ceil(k), 1.0, 16.0);
    let taps = u32(n);
    var acc = 0.0;
    for (var i = 0u; i < taps; i++) {
        let dx = ((f32(i) + 0.5) / n - 0.5) * max(k, 1.0);
        let x = clamp(tx + dx, off + 0.5, off + w - 0.5);
        acc += textureSampleLevel(tex, samp, vec2<f32>(x / atlas_w, in.uv.y), in.layer, 0.0).r;
    }
    let v = acc / n;
    let t = clamp((v - u.contrast.x) / max(u.contrast.y - u.contrast.x, 1e-4), 0.0, 1.0);
    let last = u32(u.contrast.z) - 1u;
    let s = t * f32(last);
    let i0 = min(u32(floor(s)), last);
    let i1 = min(i0 + 1u, last);
    var rgb = mix(u.stops[i0].rgb, u.stops[i1].rgb, fract(s));
    if u.contrast.w > 0.5 {
        rgb = to_linear(rgb);
    }
    return vec4<f32>(rgb, 1.0);
}
