//! The grid's empty state: with no document open, its body shows
//! `moosub_core::start_screen`'s commands and recent files instead of
//! rows, so a first run is not a blank table.
//!
//! It is painted as plain text each frame it is on show; egui caches the
//! galleys, and the screen goes as soon as a document opens.

use eframe::egui::{Align2, Color32, FontId, Painter, Pos2, Rect, vec2};
use moosub_core::session::Core;
use moosub_core::start_screen::{start_hints, start_recent_files};

use crate::colors::ThemedColors;

/// The gap between the body's corner and the text, in points.
const MARGIN: f32 = 24.0;

/// Paints the start screen into `body`, one monospace line per `unit`.
pub(super) fn paint_start_screen(
    painter: &Painter,
    colors: &ThemedColors,
    font: &FontId,
    unit: f32,
    body: Rect,
    core: &Core,
) {
    let painter = painter.with_clip_rect(body.intersect(painter.clip_rect()));
    let text = |at: Pos2, text: &str, color: Color32| {
        painter.text(at, Align2::LEFT_TOP, text, font.clone(), color);
    };
    let mut at = body.min + vec2(MARGIN, MARGIN);
    text(at, "No document is open.", colors.window_fg);
    at.y += 2.0 * unit;
    let hints = start_hints(&core.editor);
    let width = hints
        .iter()
        .map(|hint| hint.keys.chars().count())
        .max()
        .unwrap_or(0);
    // the descriptions line up past the widest keys, as in the cheat sheet
    let indent = painter
        .layout_no_wrap(" ".repeat(width + 2), font.clone(), colors.window_fg)
        .size()
        .x;
    for hint in &hints {
        text(at, &hint.keys, colors.window_fg);
        text(at + vec2(indent, 0.0), hint.what, colors.placeholder_fg);
        at.y += unit;
    }
    let mut recent = start_recent_files(&core.editor).peekable();
    if recent.peek().is_none() {
        return;
    }
    at.y += unit;
    text(at, "Recent files", colors.window_fg);
    for path in recent {
        text(at + vec2(indent, 0.0), path, colors.placeholder_fg);
        at.y += unit;
    }
}
