//! The text list popup: the editor's overlay (help, `:ls`, problems...),
//! a filtered list of rows. To port from
//! `bubblesub2_qt/text_list_popup.py`; a placeholder until then.

use eframe::egui::{Sense, Ui};
use visub_core::changes::Topic;
use visub_core::session::Core;

use crate::pane::{Pane, PaneCx, PaneSetup, Popup, placeholder};

/// The text list popup, open while the editor has an overlay.
#[derive(Debug)]
pub(crate) struct TextListPopup {}

impl TextListPopup {
    pub(crate) const fn new(_setup: &mut PaneSetup<'_>) -> Self {
        Self {}
    }
}

impl Pane for TextListPopup {
    fn topics(&self) -> Topic {
        Topic::MODE | Topic::INPUT
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        let title = cx
            .core()
            .editor
            .overlay
            .as_ref()
            .map_or("", |o| o.title.as_str());
        placeholder(ui, cx, title);
        // until the list is ported, a click closes it, as Escape does
        let rect = ui.max_rect();
        if ui
            .interact(rect, ui.scope_id().with("close"), Sense::click())
            .clicked()
        {
            cx.run("close_overlay");
        }
    }
}

impl Popup for TextListPopup {
    fn is_open(&self, core: &Core) -> bool {
        core.editor.overlay.is_some()
    }
}
