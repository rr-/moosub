//! The media row's right column: the spectrogram with its lanes over the
//! video band (keyframes, scene changes) and the subtitle snapshot strip.
//! To port from `bubblesub2_qt/spectrogram.py` and `timeline.py`, with
//! what `spikes/spectro` learnt; a placeholder until then. The column
//! lays out its three parts itself (the spectrogram stretches).

use eframe::egui::Ui;
use visub_core::changes::Topic;

use crate::pane::{Pane, PaneCx, PaneSetup, placeholder};

/// The spectrogram, video band and snapshot strip column.
#[derive(Debug)]
pub(crate) struct Audio {}

impl Audio {
    pub(crate) const fn new(_setup: &mut PaneSetup<'_>) -> Self {
        Self {}
    }
}

impl Pane for Audio {
    fn topics(&self) -> Topic {
        Topic::MEDIA | Topic::PLAYBACK | Topic::DOCUMENT | Topic::CURSOR | Topic::VIEWPORT
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        placeholder(ui, cx, "spectrogram");
    }
}
