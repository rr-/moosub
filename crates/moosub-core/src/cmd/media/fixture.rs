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
pub(crate) struct Machine {
    pub(crate) core: Core,
    pub(crate) registry: Registry,
    pub(crate) log: Rc<RefCell<Log>>,
    pub(crate) dir: TempDir,
}

impl Machine {
    pub(crate) fn new(lines: usize) -> Self {
        Self::with_tracks(lines, Vec::new())
    }

    pub(crate) fn with_tracks(lines: usize, tracks: Vec<AudioTrackInfo>) -> Self {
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
            .services
            .media
            .install(Box::new(hub_with_tracks(&log, tracks)));
        core.editor.services.media.follow(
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

    pub(crate) fn ex(&mut self, line: &str) {
        ex(&mut self.core, &self.registry, line);
    }

    pub(crate) fn flash(&self) -> &str {
        self.core.editor.flash.as_deref().unwrap_or_default()
    }
}
