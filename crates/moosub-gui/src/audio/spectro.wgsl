// One instanced quad per slot; the callback's viewport is the
// spectrogram's rect, so x0/x1 are fractions of its width, and u0/u1 the
// part of the slot it shows. Each slot is a layer of the texture, its bytes the magnitude 0..255, coloured on a
// gradient from the window's background to its foreground, as Qt's
// colour table did.

struct Uniforms {
    // background rgb, texels per pixel
    bg: vec4<f32>,
    // foreground rgb, 1 to convert to linear for an sRGB target
    fg: vec4<f32>,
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
    @location(1) u_span: vec2<f32>,
    @location(2) layer: u32,
) -> VOut {
    let corner = vec2<f32>(f32(vi & 1u), f32(vi >> 1u));
    let x = mix(span.x, span.y, corner.x);
    var out: VOut;
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - corner.y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(mix(u_span.x, u_span.y, corner.x), corner.y);
    out.layer = layer;
    return out;
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let width = f32(textureDimensions(tex).x);
    let k = u.bg.w;
    // box-filter the pixel's footprint when zoomed out: up to 16 taps
    let n = clamp(ceil(k), 1.0, 16.0);
    let taps = u32(n);
    let tx = in.uv.x * width;
    var acc = 0.0;
    for (var i = 0u; i < taps; i++) {
        let dx = ((f32(i) + 0.5) / n - 0.5) * max(k, 1.0);
        let x = clamp(tx + dx, 0.5, width - 0.5);
        acc += textureSampleLevel(tex, samp, vec2<f32>(x / width, in.uv.y), in.layer, 0.0).r;
    }
    var rgb = mix(u.bg.rgb, u.fg.rgb, acc / n);
    if u.fg.w > 0.5 {
        rgb = to_linear(rgb);
    }
    return vec4<f32>(rgb, 1.0);
}
