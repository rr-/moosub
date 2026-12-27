//! The subtitle grid: one row per line, with the field editor inline in
//! the current row. To port from `bubblesub2_qt/grid.py` and the row
//! models of `bubblesub2_qt/models.py`; a placeholder until then.
//!
//! The grid owns the [`FieldEditor`] and calls [`FieldEditor::show`] with
//! the current row's field rect, as Python's grid hosts the editor
//! widget; the stub shows it in a fixed strip at the top.

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the grid's painting reads the rows, next")
)]
mod model;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the grid's painting uses it, next")
)]
mod text;

use eframe::egui::{Rect, Ui, vec2};
use visub_core::changes::Topic;
use visub_core::session::Core;

use crate::editors::field::FieldEditor;
use crate::grid::model::GridModel;
use crate::pane::{Pane, PaneCx, PaneSetup, placeholder};

/// The grid pane.
#[derive(Debug)]
pub(crate) struct Grid {
    field_editor: FieldEditor,
    model: GridModel,
}

impl Grid {
    pub(crate) fn new(setup: &mut PaneSetup<'_>) -> Self {
        Self {
            field_editor: FieldEditor::new(setup),
            model: GridModel::default(),
        }
    }

    /// The field editor, an input method's seat in insert mode.
    pub(crate) const fn field_editor(&mut self) -> &mut FieldEditor {
        &mut self.field_editor
    }
}

/// The stub's field editor strip's height.
const FIELD_STRIP: f32 = 24.0;

impl Pane for Grid {
    fn topics(&self) -> Topic {
        Topic::DOCUMENT | Topic::CURSOR | Topic::VIEWPORT | Topic::MODE | Topic::SETTINGS
    }

    fn refresh(&mut self, topics: Topic, core: &Core) {
        self.model.update(core);
        crate::pane::refresh_if_stale(&mut self.field_editor, topics, core);
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        placeholder(ui, cx, "grid");
        let rect = ui.max_rect();
        let strip = Rect::from_min_size(rect.min, vec2(rect.width(), FIELD_STRIP));
        self.field_editor.show(ui, cx, strip);
    }
}
