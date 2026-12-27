//! The field editor: the current line's text, edited in place in the
//! grid's row. To port from `bubblesub2_qt/field_editor.py`; a
//! placeholder until then.

use eframe::egui::Ui;
use visub_core::changes::Topic;

use crate::pane::{Pane, PaneCx, PaneSetup, placeholder};

/// The field editor, hosted by [`crate::grid::Grid`].
#[derive(Debug)]
pub(crate) struct FieldEditor {}

impl FieldEditor {
    pub(crate) const fn new(_setup: &mut PaneSetup<'_>) -> Self {
        Self {}
    }
}

impl Pane for FieldEditor {
    fn topics(&self) -> Topic {
        Topic::DOCUMENT | Topic::CURSOR | Topic::MODE
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        placeholder(ui, cx, "field editor");
    }
}
