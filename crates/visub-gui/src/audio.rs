//! The media row's right column: the spectrogram with its lanes over the
//! video band (keyframes, scene changes) and the subtitle snapshot strip.
//! To port from `bubblesub2_qt/spectrogram.py` and `timeline.py`, with
//! what `spikes/spectro` learnt; a placeholder until then. The column
//! lays out its three parts itself (the spectrogram stretches).

use std::sync::mpsc::{self, Receiver};

use eframe::egui::Ui;
use visub_core::changes::Topic;
use visub_core::session::SessionEvent;

use crate::pane::{Pane, PaneCx, PaneSetup, placeholder};

/// The spectrogram, video band and snapshot strip column.
#[derive(Debug)]
pub(crate) struct Audio {
    /// The session's events, which its spectrogram's manager follows
    /// (the active document, its media, an evicted document): an inbox,
    /// as a bus callback cannot borrow the pane. The video band is the
    /// core's (`media.video_band()`), which it only reads.
    session_events: Receiver<SessionEvent>,
}

impl Audio {
    pub(crate) fn new(setup: &mut PaneSetup<'_>) -> Self {
        let (to_pane, session_events) = mpsc::channel();
        // an eviction has no topic, so nothing else asks for the frame
        // that drains it
        let wake = setup.repaint.waker();
        setup.buses.session.subscribe(move |_, event| {
            if to_pane.send(*event).is_ok() {
                wake();
            }
        });
        Self { session_events }
    }
}

impl Pane for Audio {
    fn topics(&self) -> Topic {
        Topic::MEDIA | Topic::PLAYBACK | Topic::DOCUMENT | Topic::CURSOR | Topic::VIEWPORT
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        // the spectrogram's manager will follow these; the stub drops them.
        // Drained here, not in refresh: an eviction has no topic.
        for _ in self.session_events.try_iter() {}
        placeholder(ui, cx, "spectrogram");
    }
}
