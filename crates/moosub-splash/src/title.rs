//! The name and the version, set in `Sniglet ExtraBold` (SIL Open Font
//! License, see `assets/fonts/Sniglet-OFL.txt`) once at start-up, at the
//! window's scale, into premultiplied sprites the frames blit.

use fontdue::layout::{CoordinateSystem, Layout, LayoutSettings, TextStyle};
use fontdue::{Font, FontSettings};

use crate::noise::lerp;

const FONT: &[u8] = include_bytes!("../assets/fonts/Sniglet-ExtraBold.ttf");

/// An image in premultiplied RGBA, each channel 0..=1.
#[derive(Debug, Clone)]
pub(crate) struct Sprite {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) pixels: Vec<[f32; 4]>,
}

/// One coverage value per pixel, row by row.
struct Coverage {
    width: usize,
    height: usize,
    alpha: Vec<f32>,
}

impl Coverage {
    fn at(&self, x: isize, y: isize) -> f32 {
        if x < 0 || y < 0 {
            return 0.0;
        }
        #[expect(clippy::cast_sign_loss, reason = "checked above")]
        let (x, y) = (x as usize, y as usize);
        if x >= self.width || y >= self.height {
            return 0.0;
        }
        self.alpha[y * self.width + x]
    }
}

/// The splash's font, parsed.
pub(crate) fn font() -> Font {
    Font::from_bytes(FONT, FontSettings::default()).expect("the splash font parses")
}

/// `text` at `px` pixels, its ink tight in the result with `pad` pixels
/// all round.
fn rasterize(font: &Font, text: &str, px: f32, pad: usize) -> Coverage {
    let mut layout = Layout::new(CoordinateSystem::PositiveYDown);
    layout.reset(&LayoutSettings::default());
    layout.append(&[font], &TextStyle::new(text, px, 0));
    let glyphs: Vec<_> = layout
        .glyphs()
        .iter()
        .filter(|glyph| glyph.width > 0 && glyph.height > 0)
        .map(|glyph| (glyph.x, glyph.y, font.rasterize_config(glyph.key)))
        .collect();
    let left = glyphs.iter().map(|g| g.0).fold(f32::MAX, f32::min);
    let top = glyphs.iter().map(|g| g.1).fold(f32::MAX, f32::min);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "glyph boxes are small and positive past the pad"
    )]
    let place = |x: f32, y: f32| ((x - left) as usize + pad, (y - top) as usize + pad);
    let (mut width, mut height) = (0, 0);
    for (x, y, (metrics, _)) in &glyphs {
        let (gx, gy) = place(*x, *y);
        width = width.max(gx + metrics.width + pad);
        height = height.max(gy + metrics.height + pad);
    }
    let mut alpha = vec![0.0_f32; width * height];
    for (x, y, (metrics, bitmap)) in &glyphs {
        let (gx, gy) = place(*x, *y);
        for row in 0..metrics.height {
            for col in 0..metrics.width {
                let cell = &mut alpha[(gy + row) * width + gx + col];
                let value = f32::from(bitmap[row * metrics.width + col]) / 255.0;
                *cell = cell.max(value);
            }
        }
    }
    Coverage {
        width,
        height,
        alpha,
    }
}

/// The largest coverage within `radius` pixels of each pixel.
fn dilate(coverage: &Coverage, radius: f32) -> Coverage {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a glow's reach, a few pixels"
    )]
    let reach = radius.ceil() as isize;
    let offsets: Vec<(isize, isize)> = (-reach..=reach)
        .flat_map(|dy| (-reach..=reach).map(move |dx| (dx, dy)))
        .filter(|&(dx, dy)| {
            #[expect(clippy::cast_precision_loss, reason = "small offsets")]
            let distance = ((dx * dx + dy * dy) as f32).sqrt();
            distance <= radius
        })
        .collect();
    map(coverage, |x, y| {
        offsets
            .iter()
            .map(|&(dx, dy)| coverage.at(x + dx, y + dy))
            .fold(0.0, f32::max)
    })
}

/// A 3×3 box blur.
fn blur(coverage: &Coverage) -> Coverage {
    map(coverage, |x, y| {
        let mut sum = 0.0;
        for dy in -1..=1 {
            for dx in -1..=1 {
                sum += coverage.at(x + dx, y + dy);
            }
        }
        sum / 9.0
    })
}

fn map(coverage: &Coverage, f: impl Fn(isize, isize) -> f32) -> Coverage {
    let mut alpha = Vec::with_capacity(coverage.alpha.len());
    for y in 0..coverage.height {
        for x in 0..coverage.width {
            #[expect(clippy::cast_possible_wrap, reason = "small images")]
            alpha.push(f(x as isize, y as isize));
        }
    }
    Coverage {
        width: coverage.width,
        height: coverage.height,
        alpha,
    }
}

/// `color` (straight RGB, 0..=1) at `alpha`, premultiplied.
fn premultiplied(color: [f32; 3], alpha: f32) -> [f32; 4] {
    [color[0] * alpha, color[1] * alpha, color[2] * alpha, alpha]
}

/// `top` over `bottom`, both premultiplied.
pub(crate) fn over(top: [f32; 4], bottom: [f32; 4]) -> [f32; 4] {
    let keep = 1.0 - top[3];
    [
        top[0] + bottom[0] * keep,
        top[1] + bottom[1] * keep,
        top[2] + bottom[2] * keep,
        top[3] + bottom[3] * keep,
    ]
}

/// The name in `color` at `px` pixels over a glow of `glow` at
/// `glow_alpha`, spread `spread` pixels round the letters.
pub(crate) fn title(
    font: &Font,
    text: &str,
    px: f32,
    color: [f32; 3],
    glow: [f32; 3],
    glow_alpha: f32,
    spread: f32,
) -> Sprite {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a few pixels"
    )]
    let pad = spread.ceil() as usize + 2;
    let letters = rasterize(font, text, px, pad);
    let halo = blur(&dilate(&letters, spread));
    let pixels = letters
        .alpha
        .iter()
        .zip(&halo.alpha)
        .map(|(&ink, &halo)| {
            over(
                premultiplied(color, ink),
                premultiplied(glow, (halo * glow_alpha).min(1.0)),
            )
        })
        .collect();
    Sprite {
        width: letters.width,
        height: letters.height,
        pixels,
    }
}

/// `text` in `color` at `px` pixels, with no glow.
pub(crate) fn plain(font: &Font, text: &str, px: f32, color: [f32; 3]) -> Sprite {
    let letters = rasterize(font, text, px, 1);
    Sprite {
        width: letters.width,
        height: letters.height,
        pixels: letters
            .alpha
            .iter()
            .map(|&ink| premultiplied(color, ink))
            .collect(),
    }
}

impl Sprite {
    /// The pixel at `x`, a fractional `y` rows down: the two rows it
    /// falls between, blended, so a sprite moved by a fraction of a pixel
    /// moves smoothly.
    pub(crate) fn sample(&self, col: usize, y: f32) -> [f32; 4] {
        let row = y.floor();
        let frac = y - row;
        #[expect(clippy::cast_possible_truncation, reason = "a row index")]
        let row = row as isize;
        let pick = |row: isize| -> [f32; 4] {
            if row < 0 || col >= self.width {
                return [0.0; 4];
            }
            #[expect(clippy::cast_sign_loss, reason = "checked above")]
            let row = row as usize;
            if row >= self.height {
                return [0.0; 4];
            }
            self.pixels[row * self.width + col]
        };
        let (upper, lower) = (pick(row), pick(row + 1));
        std::array::from_fn(|i| lerp(upper[i], lower[i], frac))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_has_ink_and_a_glow_round_it() {
        let sprite = title(&font(), "moosub", 96.0, [1.0; 3], [1.0, 0.0, 0.0], 0.6, 4.0);
        assert!(
            sprite.width > sprite.height,
            "{}x{}",
            sprite.width,
            sprite.height
        );
        let ink = sprite.pixels.iter().filter(|p| p[3] > 0.99).count();
        let glow = sprite
            .pixels
            .iter()
            .filter(|p| p[3] > 0.05 && p[3] < 0.99 && p[1] < p[0] * 0.5)
            .count();
        assert!(ink > 0 && glow > 0, "{ink} inked, {glow} glowing");
    }

    #[test]
    fn half_a_row_down_blends_two_rows() {
        let sprite = Sprite {
            width: 1,
            height: 2,
            pixels: vec![[1.0; 4], [0.0; 4]],
        };
        assert_eq!(sprite.sample(0, 0.5), [0.5; 4]);
        assert_eq!(sprite.sample(0, -1.0), [0.0; 4]);
    }
}
