//! What the editor reaches outward with: the media backend, the checkers
//! and their caches, the background jobs and the script trust list.
//!
//! The first group of the [`Editor`](crate::editor::Editor) split: these
//! fields are injected by a frontend or built on first use, and no
//! command's modal state depends on them.

use std::cell::RefCell;
use std::rc::Rc;

use crate::autobreak::MeasurerSlot;
use crate::include_snap::CutSource;
use crate::jobs::Jobs;
use crate::key_observer::KeyObserver;
use crate::media::host::Media;
use crate::media::preview::PreviewSync;
use crate::problems::Problems;
use crate::scripting::TrustStore;
use crate::spellcheck::SpellState;

#[derive(Debug, Default)]
pub struct Services {
    /// Background jobs' progress and the work they post back.
    pub jobs: Jobs,
    /// Playback and the media backend.
    pub media: Media,
    /// The problem checkers and their caches. Behind a cell because the
    /// grid motions that jump between problems only borrow the editor.
    pub problems: RefCell<Problems>,
    /// Where the video's scene cuts come from, for `:snap`; set by a
    /// frontend that has a media backend.
    pub cuts: Option<Box<dyn CutSource>>,
    /// How wide text draws, for autobreak when a document is written; set
    /// by a frontend that has a renderer.
    pub measurer: Rc<MeasurerSlot>,
    /// What the video was last given to show over the frame.
    pub preview: PreviewSync,
    /// The spell checker of the active document's language, made on first
    /// use; a cell for the same reason.
    pub spell: RefCell<SpellState>,
    /// Which documents' scripts may run: in memory until the frontend
    /// opens `TrustStore::at(config_dir/TRUST_FILE)`. The one list the
    /// commands, the preview and the linter read.
    pub trust: TrustStore,
    /// Told about every finished key chord; set by a frontend whose
    /// plugins listen for keys.
    pub key_observer: Option<Rc<dyn KeyObserver>>,
}
