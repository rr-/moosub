//! The interface the core renders subtitles through: what bubblesub2 asks
//! of libass (`bubblesub2/libass.py`, and mpv's own subtitle renderer),
//! as a trait the render crate implements, so the core carries no libass
//! dependency.
//!
//! A renderer holds one track (the subtitles shown) and draws it at a
//! time as a list of [`SubtitleImage`]s: coverage bitmaps in one colour
//! each, placed on the frame. The images are lent, not copied: they
//! borrow the renderer's own buffers and are valid only inside the
//! callback [`SubtitleRenderer::render`] calls for each, so a steady
//! stream of frames allocates nothing on either side. Whoever paints them
//! (a GPU atlas, a blend onto a decoded frame) copies what it needs there.

use std::path::Path;

use crate::media::backend::MediaError;

/// What part of the text an image draws; libass draws them in the order
/// shadow, outline, character for each glyph run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageKind {
    Character,
    Outline,
    Shadow,
}

/// One coverage bitmap in one colour, borrowed from the renderer.
#[derive(Debug, Clone, Copy)]
pub struct SubtitleImage<'a> {
    pub width: u32,
    pub height: u32,
    /// Bytes from one row of `coverage` to the next (at least `width`).
    pub stride: usize,
    /// How much of each pixel the colour covers, 0 to 255; `stride *
    /// (height - 1) + width` bytes.
    pub coverage: &'a [u8],
    /// Straight (not premultiplied) RGBA; alpha 255 is opaque.
    pub rgba: [u8; 4],
    /// Where the bitmap's top left goes on the frame, in frame pixels.
    pub x: i32,
    pub y: i32,
    pub kind: ImageKind,
}

impl SubtitleImage<'_> {
    /// Row `y`'s coverage, without the stride's padding.
    pub fn row(&self, y: u32) -> &[u8] {
        let start = y as usize * self.stride;
        &self.coverage[start..start + self.width as usize]
    }
}

/// How a frame differs from the one rendered before it, so a painter can
/// skip the work when nothing moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// The same images as last time, in the same places.
    None,
    /// The same bitmaps, moved.
    Moved,
    /// Different bitmaps.
    Content,
}

/// The sizes a renderer draws at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderSize {
    /// The output, in pixels: the video's rectangle on screen, so glyphs
    /// rasterise at the size they are shown.
    pub frame: (u32, u32),
    /// The video's own size, which blur and borders scale against.
    pub storage: (u32, u32),
}

/// Draws one subtitle track.
pub trait SubtitleRenderer {
    /// Replace the track with `ass_text`, a whole ASS script.
    fn load_track(&mut self, ass_text: &str) -> Result<(), MediaError>;

    /// Drop the track: nothing draws until the next load.
    fn clear_track(&mut self);

    fn set_size(&mut self, size: RenderSize);

    /// Look for fonts in `dir` too, besides the system's; `None` for the
    /// system's alone. Fonts already laid out are laid out again.
    fn set_fonts_dir(&mut self, dir: Option<&Path>);

    /// Draw the track at `time_ms`, calling `each` for every image in
    /// painting order, and say how it differs from the last frame drawn.
    /// With no track, nothing is called and the change is
    /// [`Change::None`].
    fn render(&mut self, time_ms: i64, each: &mut dyn FnMut(&SubtitleImage<'_>)) -> Change;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A renderer that draws a 2x2 box, lent from its own buffer.
    #[derive(Default)]
    struct Boxes {
        coverage: Vec<u8>,
        last_ms: Option<i64>,
    }

    impl SubtitleRenderer for Boxes {
        fn load_track(&mut self, ass_text: &str) -> Result<(), MediaError> {
            if ass_text.is_empty() {
                return Err(MediaError::Decode("empty".to_owned()));
            }
            self.coverage = vec![255, 128, 0, 64, 32, 0];
            Ok(())
        }

        fn clear_track(&mut self) {
            self.coverage.clear();
        }

        fn set_size(&mut self, _size: RenderSize) {}

        fn set_fonts_dir(&mut self, _dir: Option<&Path>) {}

        fn render(&mut self, time_ms: i64, each: &mut dyn FnMut(&SubtitleImage<'_>)) -> Change {
            if self.coverage.is_empty() {
                return Change::None;
            }
            each(&SubtitleImage {
                width: 2,
                height: 2,
                stride: 3,
                coverage: &self.coverage[..5],
                rgba: [255, 255, 255, 255],
                x: 10,
                y: 20,
                kind: ImageKind::Character,
            });
            let change = if self.last_ms.is_some() {
                Change::None
            } else {
                Change::Content
            };
            self.last_ms = Some(time_ms);
            change
        }
    }

    #[test]
    fn a_renderer_lends_its_images_and_reports_changes() {
        let mut renderer = Boxes::default();
        assert!(renderer.load_track("").is_err());
        renderer.load_track("[Script Info]").unwrap();
        let mut rows = Vec::new();
        let change = renderer.render(0, &mut |image| {
            rows.push(image.row(0).to_vec());
            rows.push(image.row(1).to_vec());
        });
        assert_eq!(change, Change::Content);
        assert_eq!(rows, [vec![255, 128], vec![64, 32]]);
        assert_eq!(renderer.render(40, &mut |_| {}), Change::None);
        renderer.clear_track();
        let mut called = false;
        assert_eq!(renderer.render(80, &mut |_| called = true), Change::None);
        assert!(!called);
    }
}
