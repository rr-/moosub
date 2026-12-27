//! The subtitle grid: one row per line, with the field editor inline in
//! the current row. To port from `bubblesub2_qt/grid.py` and the row
//! models of `bubblesub2_qt/models.py`; a placeholder until then.
//!
//! The grid owns the [`FieldEditor`] and calls its [`Pane::ui`] with the
//! current row's field rect, as Python's grid hosts the editor widget.

use eframe::egui::Ui;
use visub_core::changes::Topic;
use visub_core::session::Core;

use crate::editors::field::FieldEditor;
use crate::pane::{Pane, PaneCx, PaneSetup, placeholder};

/// The grid pane.
#[derive(Debug)]
pub(crate) struct Grid {
    field_editor: FieldEditor,
}

impl Grid {
    pub(crate) fn new(setup: &mut PaneSetup<'_>) -> Self {
        Self {
            field_editor: FieldEditor::new(setup),
        }
    }
}

impl Pane for Grid {
    fn topics(&self) -> Topic {
        Topic::DOCUMENT | Topic::CURSOR | Topic::VIEWPORT | Topic::MODE | Topic::SETTINGS
    }

    fn refresh(&mut self, topics: Topic, core: &Core) {
        crate::pane::refresh_if_stale(&mut self.field_editor, topics, core);
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        placeholder(ui, cx, "grid");
    }
}
