//! Where the picture goes in the pane: what mpv works out (`keepaspect`,
//! `video-crop`) and the framebuffer's rounding.

use eframe::egui::{Rect, Vec2, pos2, vec2};
use moosub_core::media::video_crop::Crop;
use moosub_render::libass::Margins;

/// The part of a decoded picture that is shown: left, top, width and
/// height in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Source {
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

impl Source {
    /// The whole `width` by `height` picture, or the part `crop` cuts
    /// out of it; a crop reaching past the picture is clipped to it, and
    /// one left empty by that is ignored (mpv's `video-crop`).
    pub(crate) fn of(width: u32, height: u32, crop: Option<Crop>) -> Self {
        let whole = Self {
            x: 0,
            y: 0,
            width,
            height,
        };
        let Some(crop) = crop else {
            return whole;
        };
        let cut_width = crop.width.min(width.saturating_sub(crop.x));
        let cut_height = crop.height.min(height.saturating_sub(crop.y));
        if cut_width == 0 || cut_height == 0 {
            return whole;
        }
        Self {
            x: crop.x,
            y: crop.y,
            width: cut_width,
            height: cut_height,
        }
    }

    /// Its rectangle in texture coordinates of the `width` by `height`
    /// picture: left, top, right, bottom.
    #[expect(
        clippy::cast_precision_loss,
        reason = "picture sizes are far below f32's exact range"
    )]
    pub(crate) fn uv(self, width: u32, height: u32) -> [f32; 4] {
        let (w, h) = (width.max(1) as f32, height.max(1) as f32);
        [
            self.x as f32 / w,
            self.y as f32 / h,
            (self.x + self.width) as f32 / w,
            (self.y + self.height) as f32 / h,
        ]
    }

    /// Width over height as displayed, its pixels `sample_aspect` times
    /// as wide as tall.
    #[expect(
        clippy::cast_precision_loss,
        reason = "picture sizes are far below f32's exact range"
    )]
    pub(crate) fn display_aspect(self, sample_aspect: f32) -> f32 {
        self.width as f32 * sample_aspect / self.height.max(1) as f32
    }
}

/// The largest rectangle of `aspect` centred in `area`, its corners on
/// whole device pixels (`ppp` of them a point) so the picture is not
/// resampled across a seam; the rest of `area` is the letterbox.
pub(crate) fn fit(area: Rect, aspect: f32, ppp: f32) -> Rect {
    if !(aspect.is_finite() && aspect > 0.0) || area.width() <= 0.0 || area.height() <= 0.0 {
        return area;
    }
    let size = if area.width() / area.height() > aspect {
        vec2(area.height() * aspect, area.height())
    } else {
        vec2(area.width(), area.width() / aspect)
    };
    // a bar that rounds to a pixel or none is a rounding's, not the
    // picture's: the picture fills that side, stretched by too little to
    // see
    let fills = |room: f32, side: f32| (room - side) * ppp < 1.5;
    let size = vec2(
        if fills(area.width(), size.x) {
            area.width()
        } else {
            size.x
        },
        if fills(area.height(), size.y) {
            area.height()
        } else {
            size.y
        },
    );
    let min = area.center() - size / 2.0;
    let snap = |v: Vec2| (v * ppp).round() / ppp;
    let min = snap(min.to_vec2());
    let max = snap(min + size);
    Rect::from_min_max(pos2(min.x, min.y), pos2(max.x, max.y)).intersect(area)
}

/// The device-pixel size of a `width` by `height` point rectangle at
/// `ratio` pixels a point, each side rounded to the nearest pixel as Qt
/// sizes a framebuffer: libass must lay out for exactly the pixels the
/// picture covers.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "floored and clamped to non-negative first"
)]
pub(crate) fn framebuffer_size(width: f32, height: f32, ratio: f32) -> (u32, u32) {
    let side = |v: f32| (f64::from(v) * f64::from(ratio) + 0.5).floor().max(0.0) as u32;
    (side(width), side(height))
}

/// The picture's rectangle inside the pane, in device pixels: libass is
/// given the whole pane (`frame`, as mpv draws its OSD over the whole
/// widget) with the letterbox around the picture as margins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Placement {
    /// The pane's size.
    pub(crate) frame: (u32, u32),
    /// The picture's left, top, width and height in the pane.
    pub(crate) picture: [u32; 4],
}

impl Placement {
    /// Where `picture` (from [`fit`]) is in `area`, at `ppp` pixels a
    /// point; `None` when either is empty.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "rounded screen positions, clamped to non-negative"
    )]
    pub(crate) fn of(area: Rect, picture: Rect, ppp: f32) -> Option<Self> {
        let frame = framebuffer_size(area.width(), area.height(), ppp);
        let edge = |v: f32| (v * ppp).round();
        let left = (edge(picture.min.x) - edge(area.min.x)).max(0.0) as u32;
        let top = (edge(picture.min.y) - edge(area.min.y)).max(0.0) as u32;
        let width = ((edge(picture.max.x) - edge(picture.min.x)).max(0.0) as u32)
            .min(frame.0.saturating_sub(left));
        let height = ((edge(picture.max.y) - edge(picture.min.y)).max(0.0) as u32)
            .min(frame.1.saturating_sub(top));
        (width > 0 && height > 0).then_some(Self {
            frame,
            picture: [left, top, width, height],
        })
    }

    /// The bands around the picture.
    pub(crate) const fn margins(&self) -> Margins {
        let [left, top, width, height] = self.picture;
        Margins {
            top,
            bottom: self.frame.1.saturating_sub(top + height),
            left,
            right: self.frame.0.saturating_sub(left + width),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_letterbox_becomes_the_margins() {
        // a 4:3 picture pillarboxed in a 200x100 pane at 1.5 px a point
        let area = Rect::from_min_size(pos2(10.0, 20.0), vec2(200.0, 100.0));
        let picture = fit(area, 4.0 / 3.0, 1.5);
        let place = Placement::of(area, picture, 1.5).expect("not empty");
        assert_eq!(place.frame, (300, 150));
        assert_eq!(place.picture, [50, 0, 200, 150]);
        assert_eq!(
            place.margins(),
            Margins {
                top: 0,
                bottom: 0,
                left: 50,
                right: 50
            }
        );
    }

    #[test]
    fn an_empty_picture_has_no_placement() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 100.0));
        let picture = Rect::from_min_size(pos2(0.0, 0.0), vec2(0.0, 100.0));
        assert_eq!(Placement::of(area, picture, 1.0), None);
    }

    #[test]
    fn framebuffer_size_rounds_instead_of_truncating() {
        // 958 * 1.1 = 1053.8: Qt's framebuffer is 1054 px wide
        assert_eq!(framebuffer_size(958.0, 699.0, 1.1), (1054, 769));
    }

    #[test]
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "small positive sizes"
    )]
    fn framebuffer_size_matches_qt_scaling() {
        // Qt's `QSize * qreal` rounds each side half up (`qRound`)
        for ratio in [1.0_f32, 1.1, 1.25, 1.5, 1.65, 2.0] {
            for width in (1_u16..2000).step_by(7) {
                let height = width * 9 / 16 + 1;
                let q_round = |v: u16| (f64::from(v) * f64::from(ratio) + 0.5).floor() as u32;
                assert_eq!(
                    framebuffer_size(f32::from(width), f32::from(height), ratio),
                    (q_round(width), q_round(height)),
                    "{width}x{height} at {ratio}"
                );
            }
        }
    }

    #[test]
    fn a_wide_picture_is_letterboxed_top_and_bottom() {
        let area = Rect::from_min_size(pos2(10.0, 20.0), vec2(400.0, 400.0));
        let rect = fit(area, 2.0, 1.0);
        assert_eq!(
            rect,
            Rect::from_min_size(pos2(10.0, 120.0), vec2(400.0, 200.0))
        );
    }

    #[test]
    fn a_pixel_bar_left_by_rounding_is_filled() {
        // 16:9 at 300 points high is 533.3 wide: in a pane 534 wide at
        // 1.5 px a point the bar would be one pixel
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(534.0, 300.0));
        assert_eq!(fit(area, 16.0 / 9.0, 1.5), area);
        // two pixels is a bar
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(534.7, 300.0));
        assert!(fit(area, 16.0 / 9.0, 1.5).width() < 534.0);
    }

    #[test]
    fn a_tall_picture_is_pillarboxed_and_snapped_to_pixels() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(301.0, 100.0));
        let rect = fit(area, 4.0 / 3.0, 2.0);
        assert!((rect.height() - 100.0).abs() < f32::EPSILON);
        assert!((rect.width() - 133.5).abs() < 0.51);
        assert!((rect.left() * 2.0).fract().abs() < 1e-4);
        assert!((rect.center().x - 150.5).abs() < 0.5);
    }

    #[test]
    fn no_aspect_fills_the_area() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(30.0, 10.0));
        assert_eq!(fit(area, f32::NAN, 1.0), area);
        assert_eq!(fit(area, 0.0, 1.0), area);
    }

    #[test]
    fn a_crop_cuts_the_source_and_its_aspect() {
        let crop = Crop {
            x: 240,
            y: 0,
            width: 1440,
            height: 1080,
        };
        let source = Source::of(1920, 1080, Some(crop));
        assert_eq!(source.uv(1920, 1080), [0.125, 0.0, 0.875, 1.0]);
        assert!((source.display_aspect(1.0) - 4.0 / 3.0).abs() < 1e-6);
    }

    #[test]
    fn a_crop_past_the_picture_is_clipped_or_ignored() {
        let past = Crop {
            x: 100,
            y: 50,
            width: 1000,
            height: 1000,
        };
        assert_eq!(
            Source::of(200, 100, Some(past)),
            Source {
                x: 100,
                y: 50,
                width: 100,
                height: 50
            }
        );
        let outside = Crop { x: 300, ..past };
        assert_eq!(
            Source::of(200, 100, Some(outside)),
            Source::of(200, 100, None)
        );
    }

    #[test]
    fn anamorphic_pixels_widen_the_picture() {
        let source = Source::of(1440, 1080, None);
        assert!((source.display_aspect(4.0 / 3.0) - 16.0 / 9.0).abs() < 1e-6);
    }
}
