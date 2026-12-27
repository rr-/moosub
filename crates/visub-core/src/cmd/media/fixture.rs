//! A core over the fake media backend, for this module's tests.

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;

use crate::cmd::Registry;
use crate::cmd::testing::{ex, setup};
use crate::media::backend::AudioTrackInfo;
use crate::media::host::fakes::{Log, hub_with_tracks};
use crate::session::Core;
use crate::session::SessionEvent;
use crate::test_support::TempDir;

/// An open document of `lines` lines in a temp directory whose
/// `clip.mkv` is its video, driven by the fake backend.
pub(super) struct Machine {
    pub(super) core: Core,
    pub(super) registry: Registry,
    pub(super) log: Rc<RefCell<Log>>,
    #[expect(dead_code, reason = "read once the savers are tested")]
    pub(super) dir: TempDir,
}

impl Machine {
    pub(super) fn new(lines: usize) -> Self {
        Self::with_tracks(lines, Vec::new())
    }

    pub(super) fn with_tracks(lines: usize, tracks: Vec<AudioTrackInfo>) -> Self {
        let (mut core, registry) = setup(lines);
        let dir = TempDir::new();
        fs::write(dir.path().join("clip.mkv"), b"").unwrap();
        let document = &mut core.documents.active_mut().unwrap().document;
        document.source_path = Some(dir.path().join("episode.bsub"));
        document
            .script_info
            .insert("Video File", "clip.mkv".to_owned());
        document.refresh_video_entries();
        let log = Rc::default();
        core.editor
            .media
            .install(Box::new(hub_with_tracks(&log, tracks)));
        core.editor.media.follow(
            SessionEvent::ActiveDocumentChanged(Some(0)),
            &core.documents,
        );
        Self {
            core,
            registry,
            log,
            dir,
        }
    }

    pub(super) fn ex(&mut self, line: &str) {
        ex(&mut self.core, &self.registry, line);
    }

    pub(super) fn flash(&self) -> &str {
        self.core.editor.flash.as_deref().unwrap_or_default()
    }
}
