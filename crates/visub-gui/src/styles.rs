//! The styles editor popup (`:styles`) and its live style preview. To
//! port from `bubblesub2_qt/styles_editor.py` and `style_preview.py`;
//! closed until then.

use eframe::egui::Ui;
use visub_core::changes::Topic;
use visub_core::session::Core;

use crate::pane::{Pane, PaneCx, PaneSetup, Popup, placeholder};

/// The styles editor popup.
#[derive(Debug)]
pub(crate) struct StylesEditor {}

impl StylesEditor {
    pub(crate) const fn new(_setup: &mut PaneSetup<'_>) -> Self {
        Self {}
    }
}

impl Pane for StylesEditor {
    fn topics(&self) -> Topic {
        Topic::DOCUMENT | Topic::MODE
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        placeholder(ui, cx, "styles");
    }
}

impl Popup for StylesEditor {
    fn is_open(&self, _core: &Core) -> bool {
        false
    }

    // the preview strip's height goes here (Python's
    // `extra_height = content_width * composite_height / BAND_WIDTH`)
}
