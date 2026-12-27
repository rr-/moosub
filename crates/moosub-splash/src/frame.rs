//! One frame of the splash, painted into a window-sized pixel buffer:
//! strawberry milk, the pink spots, the bobbing name and the version.

use crate::noise::{lerp, spot_mask, to_f32};
use crate::title::{Sprite, over};

/// The milk under the spots.
pub(crate) const MILK: [f32; 3] = rgb(0xff, 0xf3, 0xf7);
/// The spots.
pub(crate) const SPOT: [f32; 3] = rgb(0xff, 0xad, 0xc8);
/// The name's letters.
pub(crate) const TITLE: [f32; 3] = rgb(0xff, 0xfd, 0xfb);
/// The glow round the name.
pub(crate) const GLOW: [f32; 3] = rgb(0xff, 0x5c, 0x8f);
/// The version in the corner.
pub(crate) const VERSION: [f32; 3] = rgb(0xe0, 0x66, 0x8f);

/// How many window points one texel of the spots covers.
const TEXEL: f32 = 2.0;
/// How far the title bobs up and down, in points.
const BOB: f32 = 3.0;
/// The version's distance from the corner, in points.
const INSET: f32 = 8.0;

const fn rgb(r: u8, g: u8, b: u8) -> [f32; 3] {
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0]
}

/// What a frame draws, set once for the window's scale.
#[derive(Debug)]
pub(crate) struct Scene {
    /// Physical pixels per point.
    pub(crate) scale: f32,
    pub(crate) title: Sprite,
    pub(crate) version: Sprite,
}

/// Paints the scene at `t` seconds into `buffer`, `width`×`height`
/// pixels of 0RGB.
pub(crate) fn paint(scene: &Scene, t: f32, buffer: &mut [u32], width: usize, height: usize) {
    let texel = TEXEL * scene.scale;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a window's size in texels"
    )]
    let texels = |pixels: usize| ((to_f32(pixels) / texel).ceil() as usize).max(1);
    let (mask_w, mask_h) = (texels(width), texels(height));
    let mask: Vec<f32> = spot_mask([mask_w, mask_h], TEXEL, t)
        .into_iter()
        .map(|alpha| f32::from(alpha) / 255.0)
        .collect();
    // bilinear between texel centres: where each column falls, once
    let columns: Vec<Between> = (0..width)
        .map(|x| Between::new(to_f32(x), texel, mask_w))
        .collect();
    // the milk's colour depends only on how spotted it is
    let shades: [u32; 256] = std::array::from_fn(|level| {
        let s = to_f32(level) / 255.0;
        pack([
            lerp(MILK[0], SPOT[0], s),
            lerp(MILK[1], SPOT[1], s),
            lerp(MILK[2], SPOT[2], s),
            1.0,
        ])
    });
    let mut row = vec![0.0; mask_w];
    for (y, line) in buffer.chunks_exact_mut(width).take(height).enumerate() {
        let rows = Between::new(to_f32(y), texel, mask_h);
        let (upper, lower) = (
            &mask[rows.low * mask_w..][..mask_w],
            &mask[rows.high * mask_w..][..mask_w],
        );
        for ((cell, &a), &b) in row.iter_mut().zip(upper).zip(lower) {
            *cell = lerp(a, b, rows.t);
        }
        for (pixel, column) in line.iter_mut().zip(&columns) {
            let s = lerp(row[column.low], row[column.high], column.t);
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "coverage is in 0..=1"
            )]
            let level = (s * 255.0 + 0.5) as u8;
            *pixel = shades[usize::from(level)];
        }
    }
    let bob = (t * 2.4).sin() * BOB * scene.scale;
    let title_left = (to_f32(width) - to_f32(scene.title.width)) / 2.0;
    let title_top = (to_f32(height) - to_f32(scene.title.height)) / 2.0 + bob;
    let inset = INSET * scene.scale;
    let version_left = to_f32(width) - inset - to_f32(scene.version.width);
    let version_top = to_f32(height) - inset - to_f32(scene.version.height);
    blit(&scene.title, title_left, title_top, buffer, width, height);
    blit(
        &scene.version,
        version_left,
        version_top.round(),
        buffer,
        width,
        height,
    );
}

/// Where a pixel's centre falls between two texels' centres.
struct Between {
    low: usize,
    high: usize,
    t: f32,
}

impl Between {
    fn new(pixel: f32, texel: f32, texels: usize) -> Self {
        let at = ((pixel + 0.5) / texel - 0.5).clamp(0.0, to_f32(texels - 1));
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped to the texels"
        )]
        let low = at as usize;
        Self {
            low,
            high: (low + 1).min(texels - 1),
            t: at - to_f32(low),
        }
    }
}

/// `sprite` over what `buffer` holds, its corner at `left`, `top`; a
/// fractional `top` blends between rows.
fn blit(sprite: &Sprite, left: f32, top: f32, buffer: &mut [u32], width: usize, height: usize) {
    #[expect(clippy::cast_possible_truncation, reason = "a window's coordinates")]
    let (left, first) = (left.round() as isize, top.floor() as isize);
    for y in first.max(0)..(first + 2 + sprite.height.cast_signed()).min(height.cast_signed()) {
        for x in left.max(0)..(left + sprite.width.cast_signed()).min(width.cast_signed()) {
            let (sx, py) = ((x - left).cast_unsigned(), y.cast_unsigned());
            let pixel = sprite.sample(sx, to_f32(py) - top);
            if pixel[3] > 0.0 {
                let at = py * width + x.cast_unsigned();
                buffer[at] = pack(over(pixel, unpack(buffer[at])));
            }
        }
    }
}

/// 0RGB as an opaque colour.
fn unpack(pixel: u32) -> [f32; 4] {
    let channel = |shift: u32| f32::from(((pixel >> shift) & 0xff) as u8) / 255.0;
    [channel(16), channel(8), channel(0), 1.0]
}

/// A premultiplied, opaque colour as 0RGB.
fn pack(color: [f32; 4]) -> u32 {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "channels are in 0..=1"
    )]
    let channel = |c: f32| u32::from((c.clamp(0.0, 1.0) * 255.0).round() as u8);
    (channel(color[0]) << 16) | (channel(color[1]) << 8) | channel(color[2])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::title::{font, plain, title};

    #[test]
    fn a_frame_is_milk_spots_and_a_title() {
        let font = font();
        let scene = Scene {
            scale: 1.0,
            title: title(&font, "moosub", 64.0, TITLE, GLOW, 0.6, 2.5),
            version: plain(&font, "v0.1.0", 11.0, VERSION),
        };
        let (width, height) = (320, 240);
        let mut buffer = vec![0; width * height];
        paint(&scene, 0.7, &mut buffer, width, height);
        let milk = pack([MILK[0], MILK[1], MILK[2], 1.0]);
        let spot = pack([SPOT[0], SPOT[1], SPOT[2], 1.0]);
        assert!(buffer.contains(&milk) && buffer.contains(&spot));
        let centre = buffer[height / 2 * width..(height / 2 + 1) * width].to_vec();
        let white = pack([TITLE[0], TITLE[1], TITLE[2], 1.0]);
        assert!(centre.contains(&white), "the title crosses the middle");
    }
}
