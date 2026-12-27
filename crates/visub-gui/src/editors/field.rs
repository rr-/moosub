//! The field editor: the current line's text, edited in place in the
//! grid's row. To port from `bubblesub2_qt/field_editor.py`; a
//! placeholder until then.
//!
//! The grid hosts it: it calls [`FieldEditor::show`] with the current
//! row's field rect each frame, as Python's grid hosts the editor widget.
//! It is also an input method's seat ([`ImeSeat`]) in insert mode: it
//! shows the preedit at its caret and hands back the caret it painted.

use eframe::egui::{Rect, Ui, UiBuilder, vec2};
use visub_core::changes::Topic;
use visub_core::session::Core;

use crate::editors::ime::ImeSeat;
use crate::pane::{Pane, PaneCx, PaneSetup, placeholder};

/// The field editor, hosted by [`crate::grid::Grid`].
#[derive(Debug, Default)]
pub(crate) struct FieldEditor {
    /// What an input method is composing, shown at the caret.
    preedit: String,
    /// The caret and the field, as painted last.
    caret_rect: Option<Rect>,
    field_rect: Option<Rect>,
}

impl FieldEditor {
    pub(crate) fn new(_setup: &mut PaneSetup<'_>) -> Self {
        Self::default()
    }

    /// Paints the editor over `rect`, the current row's field, in the
    /// grid's `ui`.
    pub(crate) fn show(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>, rect: Rect) {
        let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
        child.set_clip_rect(rect.intersect(ui.clip_rect()));
        self.ui(&mut child, cx);
    }
}

impl Pane for FieldEditor {
    fn topics(&self) -> Topic {
        Topic::DOCUMENT | Topic::CURSOR | Topic::MODE
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        let rect = ui.max_rect();
        let name = if self.preedit.is_empty() {
            "field editor"
        } else {
            &self.preedit
        };
        placeholder(ui, cx, name);
        // until the text is laid out, the caret sits at the field's start
        self.field_rect = Some(rect);
        self.caret_rect = Some(Rect::from_min_size(rect.min, vec2(1.0, rect.height())));
    }
}

impl ImeSeat for FieldEditor {
    fn set_preedit(&mut self, preedit: &str, _core: &Core) {
        self.preedit.clear();
        self.preedit.push_str(preedit);
    }

    fn caret_rect(&self) -> Option<Rect> {
        self.caret_rect
    }

    fn text_rect(&self) -> Option<Rect> {
        self.field_rect
    }
}
