//! What the list popups share (`styles_editor.py`'s `_title_label`,
//! `_content_list` and `_hint_label`, which `text_list_popup.py` and
//! `metadata_editor.py` are built from): the font, a title bar in the
//! window's colours swapped, a hint bar styled as the footer, the list
//! between them bordered above and below, and how many rows it holds.

use std::sync::Arc;

use eframe::egui::{FontId, Galley, Painter, Rect, pos2, vec2};

use crate::colors::ThemedColors;

/// The popups' font size (Python inherited the system's monospace).
const FONT_SIZE: f32 = 13.0;
/// The title's, the list's and the hint's padding (Python's `padding: 4px`).
pub(crate) const PADDING: f32 = 4.0;
/// The list's top and bottom border (Python's `2px solid window_fg`).
const LIST_BORDER: f32 = 2.0;

pub(crate) fn font() -> FontId {
    FontId::monospace(FONT_SIZE)
}

/// Paints the title bar, the hint bar and the list's borders over `rect`
/// with `painter`, the galleys laid out with [`font`]; returns where the
/// list's rows go.
pub(crate) fn paint_frame(
    painter: &Painter,
    colors: &ThemedColors,
    rect: Rect,
    title: &Arc<Galley>,
    hint: &Arc<Galley>,
) -> Rect {
    // the title bar: the window's colours swapped
    let title_rect =
        Rect::from_min_size(rect.min, vec2(rect.width(), title.size().y + 2.0 * PADDING));
    painter.rect_filled(title_rect, 0.0, colors.window_fg);
    painter.galley(
        title_rect.min + vec2(PADDING, PADDING),
        Arc::clone(title),
        colors.window_bg,
    );
    // the hint bar, styled as the footer
    let hint_height = hint.size().y + 2.0 * PADDING;
    let hint_rect = Rect::from_min_max(pos2(rect.left(), rect.bottom() - hint_height), rect.max);
    painter.rect_filled(hint_rect, 0.0, colors.footer_bg);
    painter.galley(
        hint_rect.min + vec2(PADDING, PADDING),
        Arc::clone(hint),
        colors.footer_fg,
    );
    // the list between, bordered above and below
    let list = Rect::from_min_max(
        pos2(rect.left(), title_rect.bottom()),
        pos2(rect.right(), hint_rect.top()),
    );
    let border =
        |y: f32| Rect::from_min_size(pos2(list.left(), y), vec2(list.width(), LIST_BORDER));
    painter.rect_filled(border(list.top()), 0.0, colors.window_fg);
    painter.rect_filled(border(list.bottom() - LIST_BORDER), 0.0, colors.window_fg);
    list.shrink2(vec2(PADDING, LIST_BORDER + PADDING))
}

/// How many rows of `row_height` fit in `height`, at least one.
pub(crate) fn rows_that_fit(height: f32, row_height: f32) -> usize {
    if row_height <= 0.0 {
        return 1;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a screenful of rows, floored at 0 first"
    )]
    let rows = (height / row_height).max(0.0).floor() as usize;
    rows.max(1)
}

#[cfg(test)]
mod tests {
    use super::rows_that_fit;

    #[test]
    fn only_so_many_fit() {
        assert_eq!(rows_that_fit(100.0, 20.0), 5);
        assert_eq!(rows_that_fit(10.0, 20.0), 1);
        assert_eq!(rows_that_fit(100.0, 0.0), 1);
    }
}
