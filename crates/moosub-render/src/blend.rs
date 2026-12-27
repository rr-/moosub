//! Subtitle images painted onto a picture on the CPU: onto an RGBA
//! buffer (a screenshot, an export, a frontend without shaders) or onto a
//! decoded YUV [`VideoFrame`] (burning subtitles into the frame itself).
//!
//! The rendering half of what bubblesub2 leaves to mpv; the GPU path
//! packs the same images into an [`Atlas`](crate::atlas::Atlas) instead.
//! Both blends work in place on the caller's buffer and allocate
//! nothing.
//!
//! Each image's colour is mixed in by its coverage times its alpha. YUV
//! frames take the colour converted once per image with the frame's own
//! matrix and range; chroma planes smaller than the picture take the
//! coverage averaged over the pixels each chroma sample covers. Samples
//! wider than 8 bits are little-endian `u16`s, as the decoder writes
//! them.

use moosub_core::media::subtitle_render::SubtitleImage;
use moosub_core::media::video_frame::{ColorInfo, Matrix, Plane, VideoFrame};

/// 255 * 255: full coverage at full alpha.
const FULL: u32 = 255 * 255;

/// A packed RGBA picture with straight alpha, borrowed mutably.
#[derive(Debug)]
pub struct RgbaTarget<'a> {
    pub data: &'a mut [u8],
    pub width: u32,
    pub height: u32,
    /// Bytes from one row to the next (at least `width * 4`).
    pub stride: usize,
}

/// The part of an image that lands on a `width` by `height` picture:
/// the image's columns and rows, and where its first pixel goes.
struct Clip {
    columns: std::ops::Range<usize>,
    rows: std::ops::Range<usize>,
    x: usize,
    y: usize,
}

fn clip(image: &SubtitleImage<'_>, width: u32, height: u32) -> Option<Clip> {
    let span = |at: i32, size: u32, limit: u32| {
        let start = i64::from(at).max(0);
        let end = (i64::from(at) + i64::from(size)).min(i64::from(limit));
        (start < end).then(|| {
            let skip = usize::try_from(start - i64::from(at)).unwrap_or(0);
            let count = usize::try_from(end - start).unwrap_or(0);
            (skip..skip + count, usize::try_from(start).unwrap_or(0))
        })
    };
    let (columns, x) = span(image.x, image.width, width)?;
    let (rows, y) = span(image.y, image.height, height)?;
    Some(Clip {
        columns,
        rows,
        x,
        y,
    })
}

fn mix(dst: u32, src: u32, weight: u32) -> u32 {
    // dst + (src - dst) * weight / FULL, rounded, without going negative
    (dst * (FULL - weight) + src * weight + FULL / 2) / FULL
}

/// Paint `image` over `target`, the "over" operator on straight alpha.
pub fn blend_rgba(target: &mut RgbaTarget<'_>, image: &SubtitleImage<'_>) {
    let [r, g, b, a] = image.rgba.map(u32::from);
    if a == 0 {
        return;
    }
    let Some(clip) = clip(image, target.width, target.height) else {
        return;
    };
    for (row_at, row) in clip.rows.clone().enumerate() {
        let coverage = &image.row(u32::try_from(row).unwrap_or(u32::MAX))[clip.columns.clone()];
        let start = (clip.y + row_at) * target.stride + clip.x * 4;
        let pixels = &mut target.data[start..start + coverage.len() * 4];
        for (pixel, &cover) in pixels.as_chunks_mut::<4>().0.iter_mut().zip(coverage) {
            let weight = u32::from(cover) * a;
            if weight == 0 {
                continue;
            }
            let dst_a = u32::from(pixel[3]);
            if dst_a == 255 {
                for (channel, src) in pixel[..3].iter_mut().zip([r, g, b]) {
                    *channel = u8::try_from(mix(u32::from(*channel), src, weight)).unwrap_or(255);
                }
                continue;
            }
            // alpha out, scaled by FULL: the source's plus what of the
            // destination shows through it
            let rest = u64::from(dst_a) * u64::from(FULL - weight);
            let total = u64::from(weight) * 255 + rest;
            for (channel, src) in pixel[..3].iter_mut().zip([r, g, b]) {
                let value = (u64::from(src) * u64::from(weight) * 255
                    + u64::from(*channel) * rest
                    + total / 2)
                    / total;
                *channel = u8::try_from(value).unwrap_or(255);
            }
            pixel[3] = u8::try_from((total + u64::from(FULL) / 2) / u64::from(FULL)).unwrap_or(255);
        }
    }
}

/// `rgba`'s colour as a frame encoded like `color` at `bits` bits holds
/// it: luma, Cb, Cr.
pub fn yuv_of(rgba: [u8; 4], color: ColorInfo, bits: u8) -> [u32; 3] {
    let (kr, kb) = match color.matrix {
        Matrix::Bt601 => (0.299, 0.114),
        Matrix::Bt709 => (0.2126, 0.0722),
        Matrix::Bt2020 => (0.2627, 0.0593),
    };
    let [r, g, b] = [rgba[0], rgba[1], rgba[2]].map(|c| f64::from(c) / 255.0);
    let y = kr * r + (1.0 - kr - kb) * g + kb * b;
    let cb = (b - y) / (2.0 * (1.0 - kb));
    let cr = (r - y) / (2.0 * (1.0 - kr));
    let max = f64::from((1_u32 << bits) - 1);
    let scale = f64::from(1_u32 << bits.saturating_sub(8));
    let (luma, chroma) = if color.full_range {
        (
            y * max,
            [cb, cr].map(|c| f64::from(1_u32 << (bits - 1)) + c * max),
        )
    } else {
        (
            (16.0 + 219.0 * y) * scale,
            [cb, cr].map(|c| (128.0 + 224.0 * c) * scale),
        )
    };
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to the sample range first"
    )]
    let sample = |value: f64| value.round().clamp(0.0, max) as u32;
    [sample(luma), sample(chroma[0]), sample(chroma[1])]
}

fn read(plane: &Plane, wide: bool, x: usize, y: usize) -> u32 {
    let at = y * plane.stride;
    if wide {
        let at = at + x * 2;
        u32::from(u16::from_le_bytes([plane.data[at], plane.data[at + 1]]))
    } else {
        u32::from(plane.data[at + x])
    }
}

fn write(plane: &mut Plane, wide: bool, x: usize, y: usize, value: u32) {
    let at = y * plane.stride;
    if wide {
        let at = at + x * 2;
        let bytes = u16::try_from(value).unwrap_or(u16::MAX).to_le_bytes();
        plane.data[at..at + 2].copy_from_slice(&bytes);
    } else {
        plane.data[at + x] = u8::try_from(value).unwrap_or(u8::MAX);
    }
}

/// Paint `image` onto `frame`'s planes.
pub fn blend_yuv(frame: &mut VideoFrame, image: &SubtitleImage<'_>) {
    let alpha = u32::from(image.rgba[3]);
    if alpha == 0 {
        return;
    }
    let layout = frame.layout;
    let Some(clip) = clip(image, layout.width, layout.height) else {
        return;
    };
    let wide = layout.bits > 8;
    let values = yuv_of(image.rgba, frame.color, layout.bits);
    let [luma, cb, cr] = &mut frame.planes;

    for row in clip.rows.clone() {
        let coverage = image.row(u32::try_from(row).unwrap_or(u32::MAX));
        let y = clip.y + row - clip.rows.start;
        for column in clip.columns.clone() {
            let weight = u32::from(coverage[column]) * alpha;
            if weight != 0 {
                let x = clip.x + column - clip.columns.start;
                let value = mix(read(luma, wide, x, y), values[0], weight);
                write(luma, wide, x, y, value);
            }
        }
    }

    // each chroma sample covers a (1 << sx) by (1 << sy) block of pixels:
    // the image's coverage of it is the block's average, the pixels
    // outside the image counting as uncovered
    let (sx, sy) = (
        usize::from(layout.chroma_shift.0),
        usize::from(layout.chroma_shift.1),
    );
    let (left, top) = (clip.x, clip.y);
    let (right, bottom) = (left + clip.columns.len(), top + clip.rows.len());
    let block = 1_u32 << (sx + sy);
    for chroma_y in top >> sy..=(bottom - 1) >> sy {
        for chroma_x in left >> sx..=(right - 1) >> sx {
            let mut sum = 0;
            for y in (chroma_y << sy).max(top)..((chroma_y + 1) << sy).min(bottom) {
                let coverage = image.row(u32::try_from(y - top + clip.rows.start).unwrap_or(0));
                let first = (chroma_x << sx).max(left) - left + clip.columns.start;
                let last = ((chroma_x + 1) << sx).min(right) - left + clip.columns.start;
                sum += coverage[first..last]
                    .iter()
                    .map(|&c| u32::from(c))
                    .sum::<u32>();
            }
            let weight = (sum * alpha + block / 2) / block;
            if weight == 0 {
                continue;
            }
            for (plane, value) in [(&mut *cb, values[1]), (&mut *cr, values[2])] {
                let mixed = mix(read(plane, wide, chroma_x, chroma_y), value, weight);
                write(plane, wide, chroma_x, chroma_y, mixed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use moosub_core::media::subtitle_render::ImageKind;
    use moosub_core::media::video_frame::{FrameLayout, FramePool};

    use super::*;

    fn image(coverage: &[u8], width: u32, rgba: [u8; 4], x: i32, y: i32) -> SubtitleImage<'_> {
        SubtitleImage {
            width,
            height: u32::try_from(coverage.len()).unwrap() / width,
            stride: width as usize,
            coverage,
            rgba,
            x,
            y,
            kind: ImageKind::Character,
        }
    }

    #[test]
    fn full_coverage_replaces_an_opaque_pixel_and_half_mixes() {
        let mut data = [10_u8, 20, 30, 255].repeat(4);
        let mut target = RgbaTarget {
            data: &mut data,
            width: 2,
            height: 2,
            stride: 8,
        };
        blend_rgba(
            &mut target,
            &image(&[255, 128], 2, [200, 100, 0, 255], 0, 1),
        );
        assert_eq!(data[..8], [10, 20, 30, 255, 10, 20, 30, 255]);
        assert_eq!(data[8..12], [200, 100, 0, 255]);
        assert_eq!(data[12..], [105, 60, 15, 255]);
    }

    #[test]
    fn a_transparent_target_takes_the_colour_and_its_alpha() {
        let mut data = [0_u8; 4];
        let mut target = RgbaTarget {
            data: &mut data,
            width: 1,
            height: 1,
            stride: 4,
        };
        blend_rgba(&mut target, &image(&[255], 1, [40, 80, 120, 128], 0, 0));
        assert_eq!(data, [40, 80, 120, 128]);
        // over itself: alpha 128 + 127 * (1 - 128/255)
        let mut target = RgbaTarget {
            data: &mut data,
            width: 1,
            height: 1,
            stride: 4,
        };
        blend_rgba(&mut target, &image(&[255], 1, [40, 80, 120, 128], 0, 0));
        assert_eq!(data, [40, 80, 120, 192]);
    }

    #[test]
    fn images_past_the_edges_are_clipped() {
        let mut data = [0_u8, 0, 0, 255].repeat(4);
        let mut target = RgbaTarget {
            data: &mut data,
            width: 2,
            height: 2,
            stride: 8,
        };
        let coverage = [255; 9];
        blend_rgba(
            &mut target,
            &image(&coverage, 3, [255, 255, 255, 255], 1, -2),
        );
        assert_eq!(target.data[..8], [0, 0, 0, 255, 255, 255, 255, 255]);
        assert_eq!(target.data[8..], [0, 0, 0, 255, 0, 0, 0, 255]);
        blend_rgba(
            &mut target,
            &image(&coverage, 3, [255, 255, 255, 255], 5, 5),
        );
        blend_rgba(
            &mut target,
            &image(&coverage, 3, [255, 255, 255, 255], -3, 0),
        );
        assert_eq!(data[8..], [0, 0, 0, 255, 0, 0, 0, 255]);
    }

    #[test]
    fn white_and_black_in_limited_and_full_range() {
        let limited = ColorInfo::default();
        assert_eq!(yuv_of([255, 255, 255, 255], limited, 8), [235, 128, 128]);
        assert_eq!(yuv_of([0, 0, 0, 255], limited, 8), [16, 128, 128]);
        assert_eq!(yuv_of([255, 255, 255, 255], limited, 10), [940, 512, 512]);
        let full = ColorInfo {
            full_range: true,
            ..ColorInfo::default()
        };
        assert_eq!(yuv_of([255, 255, 255, 255], full, 8), [255, 128, 128]);
        // pure red is all Cr
        let [_, cb, cr] = yuv_of([255, 0, 0, 255], limited, 8);
        assert!(cb < 128 && cr == 240, "{cb} {cr}");
    }

    fn frame(pool: &FramePool, bits: u8) -> VideoFrame {
        let layout = FrameLayout {
            width: 4,
            height: 2,
            bits,
            chroma_shift: (1, 1),
        };
        pool.frame(layout, ColorInfo::default(), 0, 0)
    }

    #[test]
    fn a_yuv_frame_takes_luma_per_pixel_and_chroma_per_block() {
        for bits in [8, 10] {
            let pool = FramePool::new(1);
            let mut frame = frame(&pool, bits);
            let wide = bits > 8;
            // the left two pixels of the top row, fully covered
            blend_yuv(
                &mut frame,
                &image(&[255, 255], 2, [255, 255, 255, 255], 0, 0),
            );
            let white = yuv_of([255; 4], frame.color, bits);
            assert_eq!(read(&frame.planes[0], wide, 0, 0), white[0]);
            assert_eq!(read(&frame.planes[0], wide, 1, 0), white[0]);
            assert_eq!(read(&frame.planes[0], wide, 0, 1), 0);
            // half the first block is covered: halfway to the white's Cb
            let cb = read(&frame.planes[1], wide, 0, 0);
            assert!(cb.abs_diff(white[1] / 2) <= 1, "{bits}: {cb}");
            assert_eq!(read(&frame.planes[1], wide, 1, 0), 0);
        }
    }
}
