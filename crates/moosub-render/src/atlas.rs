//! Subtitle images packed for the GPU: one R8 coverage atlas and a quad
//! per image, from `spikes/video/src/render.rs`.
//!
//! An [`Atlas`] is kept across frames and refilled: [`Atlas::begin`]
//! empties it without giving back its buffers, so a steady frame (or any
//! frame no bigger than one before it) packs without allocating.

use moosub_core::media::subtitle_render::SubtitleImage;

/// The widest atlas: a common texture limit.
const MAX_WIDTH: usize = 4096;
/// The narrowest, so small frames still pack several images a shelf.
const MIN_WIDTH: usize = 256;

/// One image's place: where it goes on the frame and where its coverage
/// is in the atlas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quad {
    /// Left, top, width and height, in frame pixels.
    pub dst: [f32; 4],
    /// The atlas rectangle's left, top, right and bottom, from 0 to 1
    /// once [`Atlas::finish`]ed (pixels before).
    pub uv: [f32; 4],
    /// Straight RGBA, 0 to 1.
    pub rgba: [f32; 4],
}

/// Shelf-packed coverage bitmaps.
#[derive(Debug, Default)]
pub struct Atlas {
    width: usize,
    height: usize,
    x: usize,
    y: usize,
    shelf: usize,
    data: Vec<u8>,
    quads: Vec<Quad>,
}

impl Atlas {
    /// Empty it for a frame `frame_width` pixels wide, keeping the
    /// buffers.
    pub fn begin(&mut self, frame_width: u32) {
        self.width = (frame_width as usize).clamp(MIN_WIDTH, MAX_WIDTH);
        self.height = 0;
        self.x = 0;
        self.y = 0;
        self.shelf = 0;
        self.data.clear();
        self.quads.clear();
    }

    /// Pack `image`; one wider than the atlas loses its right part.
    #[expect(
        clippy::cast_precision_loss,
        reason = "pixel positions are far below f32's exact range"
    )]
    pub fn add(&mut self, image: &SubtitleImage<'_>) {
        let (width, height) = (
            (image.width as usize).min(self.width),
            image.height as usize,
        );
        if self.x + width > self.width {
            self.x = 0;
            self.y += self.shelf + 1;
            self.shelf = 0;
        }
        let (left, top) = (self.x, self.y);
        self.x += width + 1;
        self.shelf = self.shelf.max(height);
        let need = (top + height) * self.width;
        if self.data.len() < need {
            self.data.resize(need, 0);
        }
        for row in 0..height {
            let source = &image.row(u32::try_from(row).unwrap_or(u32::MAX))[..width];
            let at = (top + row) * self.width + left;
            self.data[at..at + width].copy_from_slice(source);
        }
        self.quads.push(Quad {
            dst: [image.x as f32, image.y as f32, width as f32, height as f32],
            uv: [
                left as f32,
                top as f32,
                (left + width) as f32,
                (top + height) as f32,
            ],
            rgba: image.rgba.map(|c| f32::from(c) / 255.0),
        });
    }

    /// Pad the atlas to its last shelf and turn the quads' atlas
    /// rectangles into texture coordinates.
    #[expect(
        clippy::cast_precision_loss,
        reason = "atlas sizes are far below f32's exact range"
    )]
    pub fn finish(&mut self) {
        self.height = (self.y + self.shelf).max(1);
        self.data.resize(self.height * self.width, 0);
        let (width, height) = (self.width as f32, self.height as f32);
        for quad in &mut self.quads {
            let [left, top, right, bottom] = quad.uv;
            quad.uv = [left / width, top / height, right / width, bottom / height];
        }
    }

    pub fn width(&self) -> u32 {
        u32::try_from(self.width).unwrap_or(u32::MAX)
    }

    pub fn height(&self) -> u32 {
        u32::try_from(self.height).unwrap_or(u32::MAX)
    }

    /// `width * height` coverage bytes, row after row.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    pub fn quads(&self) -> &[Quad] {
        &self.quads
    }
}

#[cfg(test)]
mod tests {
    use moosub_core::media::subtitle_render::ImageKind;

    use super::*;

    fn image(coverage: &[u8], width: u32, x: i32) -> SubtitleImage<'_> {
        SubtitleImage {
            width,
            height: u32::try_from(coverage.len()).unwrap() / width,
            stride: width as usize,
            coverage,
            rgba: [255, 0, 0, 255],
            x,
            y: 0,
            kind: ImageKind::Character,
        }
    }

    #[test]
    fn images_pack_along_a_shelf_then_onto_the_next() {
        let mut atlas = Atlas::default();
        atlas.begin(100);
        assert_eq!(atlas.width(), 256);
        let wide = vec![7; 200];
        atlas.add(&image(&[1, 2, 3, 4], 2, 5));
        atlas.add(&image(&wide, 100, 9));
        atlas.add(&image(&wide, 200, 0));
        atlas.finish();
        assert_eq!(atlas.height(), 4, "two rows, a gap, then one row");
        assert_eq!(atlas.data().len(), 256 * 4);
        assert_eq!(atlas.data()[..2], [1, 2]);
        assert_eq!(atlas.data()[256..258], [3, 4]);
        assert_eq!(atlas.data()[3], 7, "the second image starts past a gap");
        let quads = atlas.quads();
        assert_eq!(quads[0].dst, [5.0, 0.0, 2.0, 2.0]);
        assert_eq!(quads[0].rgba, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(quads[2].uv, [0.0, 0.75, 200.0 / 256.0, 1.0]);
    }

    #[test]
    fn a_refill_keeps_the_buffers() {
        let mut atlas = Atlas::default();
        let coverage = vec![9; 64 * 16];
        for _ in 0..2 {
            atlas.begin(1920);
            atlas.add(&image(&coverage, 64, 0));
            atlas.finish();
        }
        let (data, quads) = (atlas.data().as_ptr(), atlas.quads().as_ptr());
        atlas.begin(1920);
        atlas.add(&image(&coverage, 64, 0));
        atlas.finish();
        assert_eq!(
            (atlas.data().as_ptr(), atlas.quads().as_ptr()),
            (data, quads)
        );
    }
}
