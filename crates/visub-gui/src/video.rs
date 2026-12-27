//! The video pane: the active video's frames with the subtitles burnt
//! in. To port from `bubblesub2_qt/video.py`, with what `spikes/video`
//! learnt; a placeholder until then. The window draws its border.

use eframe::egui::Ui;
use visub_core::changes::Topic;

use crate::pane::{Pane, PaneCx, PaneSetup, placeholder};

/// The video pane.
#[derive(Debug)]
pub(crate) struct Video {}

impl Video {
    pub(crate) const fn new(_setup: &mut PaneSetup<'_>) -> Self {
        Self {}
    }
}

impl Pane for Video {
    fn topics(&self) -> Topic {
        Topic::MEDIA | Topic::PLAYBACK | Topic::DOCUMENT | Topic::SETTINGS
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        placeholder(ui, cx, "video");
    }
}
