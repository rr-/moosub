//! Thin lines (borders, separators, lane edges, marks), drawn a whole
//! number of screen pixels wide on the screen's pixel grid, so each one
//! is as crisp and as thick as the others at any scale. A line one point
//! wide is 1.25 or 1.5 pixels at a fractional scale, and comes out one or
//! two pixels thick by where it falls.
//!
//! The width is the `ui.line_width` setting, in pixels; the app puts it
//! in the context each frame ([`set_width`]) for the painters to read.

use eframe::egui::{Color32, Context, Id, Painter, Rangef, Rect, Stroke, pos2};

/// Where the width is kept in the context's data.
fn key() -> Id {
    Id::unique("moosub_line_width")
}

/// Makes thin lines `pixels` screen pixels wide, from this frame on.
pub(crate) fn set_width(ctx: &Context, pixels: i64) {
    #[expect(clippy::cast_precision_loss, reason = "a width of a few pixels")]
    let pixels = pixels.max(1) as f32;
    ctx.data_mut(|data| data.insert_temp(key(), pixels));
}

/// The thin lines of one painter: their width and the pixel grid.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Lines {
    /// The width in screen pixels, whole.
    pixels: f32,
    /// Screen pixels per point.
    ppp: f32,
}

impl Lines {
    pub(crate) fn of(painter: &Painter) -> Self {
        let pixels = painter
            .ctx()
            .data(|data| data.get_temp::<f32>(key()))
            .unwrap_or(1.0);
        Self::new(pixels, painter.pixels_per_point())
    }

    pub(crate) const fn new(pixels: f32, ppp: f32) -> Self {
        Self { pixels, ppp }
    }

    /// The width in points.
    pub(crate) fn width(self) -> f32 {
        self.pixels / self.ppp
    }

    /// A line `times` as wide as the others, as a stroke.
    pub(crate) fn stroke(self, times: f32, color: Color32) -> Stroke {
        Stroke::new(self.width() * times, color)
    }

    /// The middle of a line `times` as wide as the others whose first
    /// pixel is the one at `at`, in points.
    fn middle(self, at: f32, times: f32) -> f32 {
        let first = (at * self.ppp).round();
        (first + self.pixels * times / 2.0) / self.ppp
    }

    /// A vertical line from `top` to `bottom`, its left edge at `x`.
    pub(crate) fn vline(self, painter: &Painter, x: f32, top: f32, bottom: f32, color: Color32) {
        self.wide_vline(painter, x, top, bottom, 1.0, color);
    }

    /// [`Self::vline`], `times` as wide.
    pub(crate) fn wide_vline(
        self,
        painter: &Painter,
        x: f32,
        top: f32,
        bottom: f32,
        times: f32,
        color: Color32,
    ) {
        let x = self.middle(x, times);
        painter.line_segment([pos2(x, top), pos2(x, bottom)], self.stroke(times, color));
    }

    /// A horizontal line across `x`, its top edge at `y`.
    pub(crate) fn hline(self, painter: &Painter, x: impl Into<Rangef>, y: f32, color: Color32) {
        painter.hline(x, self.middle(y, 1.0), self.stroke(1.0, color));
    }

    /// A horizontal line along `rect`'s top edge, inside it.
    pub(crate) fn top(self, painter: &Painter, rect: Rect, color: Color32) {
        self.hline(painter, rect.x_range(), rect.top(), color);
    }

    /// A horizontal line along `rect`'s bottom edge, inside it.
    pub(crate) fn bottom(self, painter: &Painter, rect: Rect, color: Color32) {
        self.hline(painter, rect.x_range(), rect.bottom() - self.width(), color);
    }

    /// A border `times` as wide as a line, inside `rect`.
    pub(crate) fn outline(self, painter: &Painter, rect: Rect, times: f32, color: Color32) {
        let width = self.width() * times;
        let rect = self.snap(rect);
        let sides = [
            Rect::from_min_max(rect.min, pos2(rect.right(), rect.top() + width)),
            Rect::from_min_max(pos2(rect.left(), rect.bottom() - width), rect.max),
            Rect::from_min_max(rect.min, pos2(rect.left() + width, rect.bottom())),
            Rect::from_min_max(pos2(rect.right() - width, rect.top()), rect.max),
        ];
        for side in sides {
            painter.rect_filled(side, 0.0, color);
        }
    }

    /// What a border `times` as wide as a line leaves inside `rect`, on
    /// the pixel grid as the border is.
    pub(crate) fn inside(self, rect: Rect, times: f32) -> Rect {
        self.snap(rect).shrink(self.width() * times)
    }

    /// `rect` with its edges moved onto the pixel grid.
    fn snap(self, rect: Rect) -> Rect {
        let edge = |at: f32| (at * self.ppp).round() / self.ppp;
        Rect::from_min_max(
            pos2(edge(rect.left()), edge(rect.top())),
            pos2(edge(rect.right()), edge(rect.bottom())),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The screen pixels a line of `width` points centred on `middle`
    /// (points) covers: the first and how many.
    fn covered(lines: Lines, middle: f32, width: f32) -> (f32, f32) {
        let from = (middle - width / 2.0) * lines.ppp;
        let to = (middle + width / 2.0) * lines.ppp;
        (from, to - from)
    }

    #[test]
    fn a_line_covers_whole_pixels_wherever_it_falls_at_any_scale() {
        for ppp in [1.0, 1.25, 1.5, 1.75, 2.0] {
            for pixels in [1.0, 2.0] {
                let lines = Lines::new(pixels, ppp);
                for step in 0..40 {
                    #[expect(clippy::cast_precision_loss, reason = "a small step")]
                    let at = 10.0 + step as f32 * 0.13;
                    let (from, count) = covered(lines, lines.middle(at, 1.0), lines.width());
                    let case = format!("ppp {ppp}, {pixels} px, at {at}");
                    assert!(
                        (from - from.round()).abs() < 1e-3,
                        "{case}: starts at {from}"
                    );
                    assert!((count - pixels).abs() < 1e-3, "{case}: {count} px");
                }
            }
        }
    }

    #[test]
    fn a_border_leaves_its_inside_on_the_pixel_grid() {
        let lines = Lines::new(1.0, 1.5);
        let rect = Rect::from_min_max(pos2(4.1, 4.1), pos2(100.2, 50.3));
        let inside = lines.inside(rect, 1.0);
        for edge in [inside.left(), inside.top(), inside.right(), inside.bottom()] {
            assert!(((edge * 1.5) - (edge * 1.5).round()).abs() < 1e-3, "{edge}");
        }
        assert!((lines.snap(rect).width() - inside.width() - 2.0 / 1.5).abs() < 1e-4);
    }

    #[test]
    fn a_line_starts_at_the_pixel_nearest_its_edge() {
        let lines = Lines::new(1.0, 1.5);
        // 10 points is pixel 15: the line covers pixel 15 alone
        let (from, count) = covered(lines, lines.middle(10.0, 1.0), lines.width());
        assert_eq!((from.round(), count.round()), (15.0, 1.0));
    }
}
