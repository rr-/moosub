//! The window's layout maths: the two-pane splitters and their saved sizes,
//! the video's 16:9 share of the media row and where a popup goes. Pure
//! functions on [`Rect`]s, so they are tested without a window;
//! [`Splitter`] adds the drag handle.
//!
//! Differences from Python: Qt's `QSplitter` keeps pixel sizes and hands
//! extra space out by stretch factor; here a splitter keeps its two sizes
//! and scales them to whatever room it gets, which is what Qt's
//! `setSizes` does with sizes saved at another window size. The sizes
//! are saved (`ui.main_splitter_sizes` and friends, as `"a,b"` pixel
//! counts, as Qt's) when a drag ends, not on every step of it.

use crate::lines::Lines;
use eframe::egui::{CursorIcon, Id, Rect, Sense, Ui, Vec2, pos2, vec2};

/// How thick a splitter's handle is, in points: the room it grabs, and
/// the gap between the panes of a splitter that has one.
pub(crate) const HANDLE: f32 = 6.0;

/// The popups' comfortable size: a fixed target, shrunk only to fit a
/// smaller window (Python's `_POPUP_TARGET_WIDTH` and `_HEIGHT`).
pub(crate) const POPUP_WIDTH: f32 = 700.0;
pub(crate) const POPUP_HEIGHT: f32 = 560.0;

/// Which way a splitter stacks its two panes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Axis {
    /// Side by side, the handle vertical.
    Horizontal,
    /// One above the other, the handle horizontal.
    Vertical,
}

/// A saved `"a,b"` splitter setting; `None` when empty, malformed (the
/// caller logs it) or not two sizes.
pub(crate) fn parse_sizes(text: &str) -> Option<[f32; 2]> {
    let (first, second) = text.split_once(',')?;
    let parse = |part: &str| part.trim().parse::<u32>().ok();
    #[expect(
        clippy::cast_precision_loss,
        reason = "pixel sizes are far below f32's exact range"
    )]
    let sizes = [parse(first)? as f32, parse(second)? as f32];
    (sizes[0] + sizes[1] > 0.0).then_some(sizes)
}

/// Sizes as the setting saves them, whole pixels.
pub(crate) fn format_sizes(sizes: [f32; 2]) -> String {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "rounded, non-negative pixel sizes"
    )]
    let [a, b] = sizes.map(|size| size.max(0.0).round() as u32);
    format!("{a},{b}")
}

/// `sizes` scaled to fill `length` (the room minus the handle).
pub(crate) fn scale_sizes(sizes: [f32; 2], length: f32) -> [f32; 2] {
    let total = sizes[0] + sizes[1];
    let length = length.max(0.0);
    if total <= 0.0 {
        return [length / 2.0, length / 2.0];
    }
    let first = (sizes[0] / total * length).round();
    [first, length - first]
}

/// The media row's split when no size is saved: the video as wide as
/// 16:9 at the row's height, the spectrogram the rest (Python's
/// `_fit_video_to_16_9`).
pub(crate) fn video_16_9(row: Vec2) -> [f32; 2] {
    let video = (row.y * 16.0 / 9.0).floor().min(row.x).max(0.0);
    [video, (row.x - video).max(0.0)]
}

/// The media row's split, `gap` between its panes, that sizes the video
/// pane to `aspect` (width over height) at the row's height, its `border`
/// on every side; the spectrogram the rest. The video takes the whole row
/// when it is narrower than that.
pub(crate) fn video_fit(row: Vec2, aspect: f32, border: f32, gap: f32) -> [f32; 2] {
    let room = (row.x - gap).max(0.0);
    let inner = (row.y - 2.0 * border).max(0.0);
    let video = (inner * aspect + 2.0 * border).round().clamp(0.0, room);
    [video, room - video]
}

/// The two panes' rects and the `gap` between them, for `sizes` scaled
/// to `rect`.
pub(crate) fn split(rect: Rect, axis: Axis, sizes: [f32; 2], gap: f32) -> [Rect; 3] {
    let length = match axis {
        Axis::Horizontal => rect.width(),
        Axis::Vertical => rect.height(),
    };
    let [first, _] = scale_sizes(sizes, length - gap);
    match axis {
        Axis::Horizontal => {
            let handle_x = rect.left() + first;
            [
                Rect::from_min_max(rect.min, pos2(handle_x, rect.bottom())),
                Rect::from_min_max(pos2(handle_x + gap, rect.top()), rect.max),
                Rect::from_min_max(
                    pos2(handle_x, rect.top()),
                    pos2(handle_x + gap, rect.bottom()),
                ),
            ]
        }
        Axis::Vertical => {
            let handle_y = rect.top() + first;
            [
                Rect::from_min_max(rect.min, pos2(rect.right(), handle_y)),
                Rect::from_min_max(pos2(rect.left(), handle_y + gap), rect.max),
                Rect::from_min_max(
                    pos2(rect.left(), handle_y),
                    pos2(rect.right(), handle_y + gap),
                ),
            ]
        }
    }
}

/// Where a popup goes in `parent`: the target size, shrunk to fit,
/// `extra_height` taller (the style preview's strip), centred.
pub(crate) fn popup_rect(parent: Rect, extra_height: f32) -> Rect {
    let size = vec2(
        POPUP_WIDTH.min(parent.width()),
        (POPUP_HEIGHT + extra_height).min(parent.height()),
    );
    let offset = ((parent.size() - size) / 2.0).max(Vec2::ZERO);
    Rect::from_min_size(parent.min + offset, size)
}

/// How many steps of [`Splitter::nudge`] cross a splitter.
const NUDGE_STEPS: f32 = 20.0;

/// A two-pane splitter: its sizes, while dragged or once restored.
#[derive(Debug, Clone)]
pub(crate) struct Splitter {
    id: Id,
    axis: Axis,
    /// The room between the panes, which the handle sits over.
    gap: f32,
    /// Where the handle grabs and the panes' lengths, as last laid out.
    grab: Rect,
    lengths: [f32; 2],
    /// The sizes in use; `None` until restored or dragged, when the
    /// caller's default applies.
    sizes: Option<[f32; 2]>,
}

impl Splitter {
    /// Puts the handle where `sizes` say, as a drag would.
    pub(crate) const fn set(&mut self, sizes: [f32; 2]) {
        self.sizes = Some(sizes);
    }

    /// A splitter with `gap` between its panes; its handle grabs
    /// [`HANDLE`] around the gap's middle, over the panes' edges when the
    /// gap is thinner.
    pub(crate) fn new(id: &str, axis: Axis, saved: &str, gap: f32) -> Self {
        let sizes = parse_sizes(saved);
        if sizes.is_none() && !saved.is_empty() {
            log::warn!("invalid splitter sizes setting: {saved:?}");
        }
        Self {
            id: Id::unique(id),
            axis,
            gap,
            grab: Rect::NOTHING,
            lengths: [0.0; 2],
            sizes,
        }
    }

    /// Moves the handle by `steps` twentieths of the length last laid out
    /// (negative: toward the first pane), as a drag would: the sizes to
    /// save.
    pub(crate) fn nudge(&mut self, steps: i64) -> [f32; 2] {
        let [a, b] = self.lengths;
        #[expect(clippy::cast_precision_loss, reason = "a few steps")]
        let moved = (a + steps as f32 * (a + b) / NUDGE_STEPS).clamp(0.0, a + b);
        let sizes = [moved, a + b - moved];
        self.sizes = Some(sizes);
        sizes
    }

    /// The room between the panes.
    pub(crate) const fn gap(&self) -> f32 {
        self.gap
    }

    /// Lays out `rect` with the restored or dragged sizes, else
    /// `default`: the panes' rects. [`drag`](Self::drag) handles the
    /// handle once the panes are shown.
    pub(crate) fn show(&mut self, rect: Rect, default: [f32; 2]) -> [Rect; 2] {
        let sizes = self.sizes.unwrap_or(default);
        let [first, second, gap] = split(rect, self.axis, sizes, self.gap);
        let grow = (HANDLE - self.gap).max(0.0) / 2.0;
        self.grab = match self.axis {
            Axis::Horizontal => gap.expand2(vec2(grow, 0.0)),
            Axis::Vertical => gap.expand2(vec2(0.0, grow)),
        };
        self.lengths = [first, second].map(|r| match self.axis {
            Axis::Horizontal => r.width(),
            Axis::Vertical => r.height(),
        });
        [first, second]
    }

    /// Handles a drag of the handle laid out by the last
    /// [`show`](Self::show), after the panes so it wins over their edges;
    /// the sizes to save when a drag just ended. A drag moves the panes
    /// from the next frame.
    pub(crate) fn drag(
        &mut self,
        ui: &Ui,
        handle_color: eframe::egui::Color32,
    ) -> Option<[f32; 2]> {
        let response = ui.interact(self.grab, self.id, Sense::drag());
        let cursor = match self.axis {
            Axis::Horizontal => CursorIcon::ResizeHorizontal,
            Axis::Vertical => CursorIcon::ResizeVertical,
        };
        if response.hovered() || response.dragged() {
            ui.ctx().set_cursor_icon(cursor);
            let (painter, lines, grab) = (ui.painter(), Lines::of(ui.painter()), self.grab);
            let center = grab.center();
            match self.axis {
                Axis::Horizontal => {
                    let x = center.x - lines.width() / 2.0;
                    lines.vline(painter, x, grab.top(), grab.bottom(), handle_color);
                }
                Axis::Vertical => {
                    let y = center.y - lines.width() / 2.0;
                    lines.hline(painter, grab.x_range(), y, handle_color);
                }
            }
        }
        if response.dragged() {
            let delta = match self.axis {
                Axis::Horizontal => response.drag_delta().x,
                Axis::Vertical => response.drag_delta().y,
            };
            let [a, b] = self.lengths;
            let moved = (a + delta).clamp(0.0, a + b);
            self.sizes = Some([moved, a + b - moved]);
            ui.ctx().request_repaint();
        }
        if response.drag_stopped() {
            self.sizes
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Pos2;

    #[test]
    fn saved_sizes_parse_as_two_pixel_counts() {
        assert_eq!(parse_sizes("300,700"), Some([300.0, 700.0]));
        assert_eq!(parse_sizes(" 1 , 2 "), Some([1.0, 2.0]));
    }

    #[test]
    fn bad_saved_sizes_are_ignored() {
        for text in ["", "300", "a,b", "1,2,3", "-1,5", "0,0"] {
            assert_eq!(parse_sizes(text), None, "{text:?}");
        }
    }

    #[test]
    fn sizes_save_as_whole_pixels() {
        assert_eq!(format_sizes([299.6, 700.2]), "300,700");
        assert_eq!(parse_sizes(&format_sizes([12.0, 34.0])), Some([12.0, 34.0]));
    }

    #[test]
    fn sizes_scale_to_the_room_keeping_their_ratio() {
        assert_eq!(scale_sizes([200.0, 500.0], 1400.0), [400.0, 1000.0]);
        assert_eq!(scale_sizes([0.0, 0.0], 100.0), [50.0, 50.0]);
        assert_eq!(scale_sizes([1.0, 1.0], -5.0), [0.0, 0.0]);
    }

    #[test]
    fn the_video_takes_16_9_of_the_row_height() {
        assert_eq!(video_16_9(vec2(1000.0, 180.0)), [320.0, 680.0]);
        // a narrow row: the video takes it all
        assert_eq!(video_16_9(vec2(100.0, 180.0)), [100.0, 0.0]);
    }

    #[test]
    fn a_fitted_video_pane_shows_the_picture_without_bars() {
        // 4:3 at 300 high, 1 px border: 298 * 4/3 + 2
        assert_eq!(
            video_fit(vec2(1006.0, 300.0), 4.0 / 3.0, 1.0, HANDLE),
            [399.0, 601.0]
        );
        let [video, rest] = video_fit(vec2(1006.0, 300.0), 16.0 / 9.0, 0.0, HANDLE);
        assert_eq!((video, video + rest + HANDLE), (533.0, 1006.0));
        // too narrow a row: the video takes it all
        assert_eq!(
            video_fit(vec2(206.0, 300.0), 4.0 / 3.0, 0.0, HANDLE),
            [200.0, 0.0]
        );
        // no gap: the spectrogram takes the handle's room too
        assert_eq!(
            video_fit(vec2(1006.0, 300.0), 4.0 / 3.0, 1.0, 0.0),
            [399.0, 607.0]
        );
    }

    #[test]
    fn split_leaves_the_handle_between_the_panes() {
        let rect = Rect::from_min_size(pos2(10.0, 0.0), vec2(106.0, 50.0));
        let [left, right, handle] = split(rect, Axis::Horizontal, [1.0, 1.0], HANDLE);
        assert_eq!(left, Rect::from_min_max(pos2(10.0, 0.0), pos2(60.0, 50.0)));
        assert_eq!(handle.width(), HANDLE);
        assert_eq!(
            right,
            Rect::from_min_max(pos2(66.0, 0.0), pos2(116.0, 50.0))
        );
        let [top, bottom, _] = split(rect, Axis::Vertical, [2.0, 5.0], HANDLE);
        assert_eq!(top.height() + bottom.height() + HANDLE, 50.0);
        assert_eq!(top.top(), 0.0);
        assert_eq!(bottom.bottom(), 50.0);
        let [left, right, gap] = split(rect, Axis::Horizontal, [1.0, 1.0], 0.0);
        assert_eq!((left.right(), gap.width(), right.left()), (63.0, 0.0, 63.0));
    }

    #[test]
    fn a_gapless_handle_grabs_over_the_panes_edges() {
        let mut splitter = Splitter::new("s", Axis::Horizontal, "", 0.0);
        let rect = Rect::from_min_size(pos2(10.0, 0.0), vec2(100.0, 50.0));
        let [left, right] = splitter.show(rect, [1.0, 1.0]);
        assert_eq!((left.right(), right.left()), (60.0, 60.0));
        assert_eq!((splitter.grab.left(), splitter.grab.right()), (57.0, 63.0));
        assert_eq!(splitter.lengths, [50.0, 50.0]);
    }

    #[test]
    fn a_popup_is_centred_at_its_target_size() {
        let parent = Rect::from_min_size(pos2(0.0, 20.0), vec2(1400.0, 900.0));
        let popup = popup_rect(parent, 0.0);
        assert_eq!(popup.size(), vec2(POPUP_WIDTH, POPUP_HEIGHT));
        assert_eq!(popup.center(), parent.center());
    }

    #[test]
    fn a_popup_shrinks_to_a_small_window_and_grows_by_its_extra() {
        let small = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0));
        assert_eq!(popup_rect(small, 0.0), small);
        let big = Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0));
        assert_eq!(popup_rect(big, 100.0).height(), POPUP_HEIGHT + 100.0);
        assert_eq!(popup_rect(big, 1000.0).height(), 900.0);
    }
}
