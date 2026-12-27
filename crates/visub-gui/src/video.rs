//! The video pane: the active video's frames with the subtitles burnt
//! in. To port from `bubblesub2_qt/video.py`, with what `spikes/video`
//! learnt; a placeholder until then. The window draws its border.

use eframe::egui::Ui;
use visub_core::changes::Topic;

use eframe::egui_wgpu::RenderState;

use crate::pane::{Pane, PaneCx, PaneSetup, placeholder};

/// The video pane. It reads what the player shows from
/// `core.editor.media.shown()` and plays, seeks and pauses through the
/// commands; the app drives the player (see PANES.md).
pub(crate) struct Video {
    /// Where its YUV pipeline will live (`callback_resources`).
    render_state: Option<RenderState>,
}

impl std::fmt::Debug for Video {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Video").finish_non_exhaustive()
    }
}

impl Video {
    pub(crate) fn new(setup: &mut PaneSetup<'_>) -> Self {
        Self {
            render_state: setup.render_state.clone(),
        }
    }
}

impl Pane for Video {
    fn topics(&self) -> Topic {
        Topic::MEDIA | Topic::PLAYBACK | Topic::DOCUMENT | Topic::SETTINGS
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        let name = if self.render_state.is_some() {
            "video"
        } else {
            "video (no wgpu)"
        };
        placeholder(ui, cx, name);
    }
}
