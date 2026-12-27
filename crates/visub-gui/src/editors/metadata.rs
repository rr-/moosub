//! The metadata editor popup (`:metadata`): the document's script info.
//! To port from `bubblesub2_qt/metadata_editor.py`; closed until then.

use eframe::egui::Ui;
use visub_core::changes::Topic;
use visub_core::session::Core;

use crate::pane::{Pane, PaneCx, PaneSetup, Popup, placeholder};

/// The metadata editor popup.
#[derive(Debug)]
pub(crate) struct MetadataEditor {}

impl MetadataEditor {
    pub(crate) const fn new(_setup: &mut PaneSetup<'_>) -> Self {
        Self {}
    }
}

impl Pane for MetadataEditor {
    fn topics(&self) -> Topic {
        Topic::DOCUMENT | Topic::MODE
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        placeholder(ui, cx, "metadata");
    }
}

impl Popup for MetadataEditor {
    fn is_open(&self, _core: &Core) -> bool {
        false
    }
}
