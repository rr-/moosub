//! The which-key popup: a box over the bottom left of the window's
//! middle, above the footer, listing the keys that may follow a typed
//! prefix (`g`, `z`, `<c-w>`) and what each runs. What it lists is the
//! core's [`moosub_core::which_key::hints`]; this pane decides when.
//!
//! It shows once the prefix has waited `ui.which_key_delay`
//! milliseconds, so a chord typed fluently never flashes it; a typed
//! key that changes the prefix restarts the wait. The rows are laid out
//! once per prefix, in as many columns as the room needs, not per frame.

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{FontId, Galley, Rect, Stroke, StrokeKind, Ui, pos2, vec2};
use moosub_core::changes::Topic;
use moosub_core::session::Core;
use moosub_core::state::VimMode;
use moosub_core::which_key::hints;

use crate::fonts::FONT_SIZE;
use crate::pane::{Pane, PaneCx};

const PADDING: f32 = 6.0;
const BORDER: f32 = 1.0;
/// The gap between a row's key, action and description, and between
/// columns.
const GAP: f32 = 12.0;
/// The share of the middle's height the box may take before it adds a
/// column.
const MAX_HEIGHT_SHARE: f32 = 0.6;

/// One hint laid out: its key, action and description.
#[derive(Debug)]
struct Row {
    key: Arc<Galley>,
    action: Arc<Galley>,
    description: Arc<Galley>,
}

#[derive(Debug, Default)]
pub(crate) struct WhichKey {
    /// The mode and prefix the hints are for, to tell a new prefix from
    /// an unrelated mode refresh.
    mode: Option<VimMode>,
    prefix: Vec<String>,
    /// When the prefix was typed; `None` while none waits.
    since: Option<Instant>,
    /// The hints need reading again (in `ui`, which has the registry).
    stale: bool,
    rows: Vec<Row>,
    rows_ppp: f32,
}

impl WhichKey {
    /// Lays the hints of the prefix out as rows.
    fn layout(&mut self, ui: &Ui, cx: &PaneCx<'_>) {
        let colors = cx.colors;
        let font = FontId::proportional(FONT_SIZE);
        let painter = ui.painter();
        self.rows.clear();
        self.rows.extend(
            hints(&cx.core().editor, cx.registry)
                .into_iter()
                .map(|hint| {
                    let layout =
                        |text: String, color| painter.layout_no_wrap(text, font.clone(), color);
                    Row {
                        key: layout(hint.key, colors.grid_match_fg),
                        action: layout(hint.action, colors.window_fg),
                        description: layout(hint.description, colors.placeholder_fg),
                    }
                }),
        );
        self.rows_ppp = ui.ctx().pixels_per_point();
    }
}

impl Pane for WhichKey {
    fn topics(&self) -> Topic {
        Topic::MODE
    }

    fn refresh(&mut self, _topics: Topic, core: &Core) {
        let modal = &core.editor.modal;
        let keys = modal.input.keys.as_slice();
        if keys.is_empty() {
            self.mode = None;
            self.prefix.clear();
            self.since = None;
            self.rows.clear();
            return;
        }
        if self.mode != Some(modal.mode) || self.prefix != keys {
            self.mode = Some(modal.mode);
            self.prefix.clear();
            self.prefix.extend_from_slice(keys);
            self.since = Some(Instant::now());
            self.stale = true;
        }
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        let Some(since) = self.since else {
            return;
        };
        let Ok(delay) = u64::try_from(cx.core().editor.settings.ui.which_key_delay) else {
            return;
        };
        let wait = Duration::from_millis(delay).saturating_sub(since.elapsed());
        if !wait.is_zero() {
            cx.repaint.after(wait);
            return;
        }
        let ppp = ui.ctx().pixels_per_point();
        if std::mem::take(&mut self.stale) || (self.rows_ppp - ppp).abs() > f32::EPSILON {
            self.layout(ui, cx);
        }
        let Some(first) = self.rows.first() else {
            return;
        };
        let room = ui.max_rect();
        let row_height = first.key.size().y;
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a row count of a window's height"
        )]
        let per_column = ((room.height() * MAX_HEIGHT_SHARE - 2.0 * PADDING) / row_height)
            .floor()
            .max(1.0) as usize;
        let columns: Vec<_> = self.rows.chunks(per_column).map(widths).collect();
        #[expect(clippy::cast_precision_loss, reason = "a column count")]
        let width = columns.iter().map(|w| w.iter().sum::<f32>()).sum::<f32>()
            + GAP * (3 * columns.len() - 1) as f32
            + 2.0 * PADDING;
        #[expect(clippy::cast_precision_loss, reason = "a row count")]
        let height = per_column.min(self.rows.len()) as f32 * row_height + 2.0 * PADDING;
        let rect = Rect::from_min_size(
            pos2(room.left(), room.bottom() - height),
            vec2(width.min(room.width()), height),
        );
        let painter = ui.painter_at(rect);
        let colors = cx.colors;
        painter.rect(
            rect,
            0.0,
            colors.mode_overlay_bg,
            Stroke::new(BORDER, colors.window_fg),
            StrokeKind::Inside,
        );
        let mut left = rect.left() + PADDING;
        for (rows, [key_w, action_w, description_w]) in self.rows.chunks(per_column).zip(&columns) {
            let mut top = rect.top() + PADDING;
            for row in rows {
                painter.galley(pos2(left, top), Arc::clone(&row.key), colors.window_fg);
                let action_left = left + key_w + GAP;
                painter.galley(
                    pos2(action_left, top),
                    Arc::clone(&row.action),
                    colors.window_fg,
                );
                painter.galley(
                    pos2(action_left + action_w + GAP, top),
                    Arc::clone(&row.description),
                    colors.window_fg,
                );
                top += row_height;
            }
            left += key_w + action_w + description_w + 3.0 * GAP;
        }
    }
}

/// The widths of a column's key, action and description cells.
fn widths(rows: &[Row]) -> [f32; 3] {
    rows.iter().fold([0.0; 3], |[k, a, d], row| {
        [
            k.max(row.key.size().x),
            a.max(row.action.size().x),
            d.max(row.description.size().x),
        ]
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use moosub_core::app_setup::load_bundled_keymap;
    use moosub_core::cmd::{Registry, builtin};
    use moosub_core::document::subtitle::SubtitleLine;
    use moosub_core::document::{Document, SubsNamespace};
    use moosub_core::settings::{Settings, SettingsStore};

    use super::*;
    use crate::keys::press;

    fn editor() -> (Core, Registry) {
        let mut core = Core::new(SettingsStore::new(Settings::default()));
        let mut registry = Registry::new();
        builtin::register(&mut registry).unwrap();
        core.editor.keymap = Arc::new(load_bundled_keymap(&registry).0);
        core.open(Document {
            subs: SubsNamespace::new(vec![SubtitleLine::with_text("one")]),
            ..Document::default()
        });
        (core, registry)
    }

    #[test]
    fn the_wait_starts_with_a_prefix_and_ends_with_it() {
        let (mut core, registry) = editor();
        let mut which_key = WhichKey::default();
        which_key.refresh(Topic::MODE, &core);
        assert!(which_key.since.is_none());
        press(&mut core, &registry, "g");
        which_key.refresh(Topic::MODE, &core);
        let since = which_key.since;
        assert!(since.is_some() && which_key.stale);
        // a refresh for something else keeps the wait going
        which_key.stale = false;
        which_key.refresh(Topic::MODE, &core);
        assert_eq!(which_key.since, since);
        assert!(!which_key.stale);
        press(&mut core, &registry, "<esc>");
        which_key.refresh(Topic::MODE, &core);
        assert!(which_key.since.is_none());
    }
}
