//! A core over the fake media backend.

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;

use crate::cmd::Registry;
use crate::media::backend::AudioTrackInfo;
use crate::session::Core;
use crate::session::SessionEvent;
use crate::testing::hub::{Log, hub_with_tracks};
use crate::testing::{ex, setup};
use moosub_base::temp_dir::TempDir;

/// An open document of `lines` lines in a temp directory whose
/// `clip.mkv` is its video, driven by the fake backend.
#[expect(
    missing_debug_implementations,
    reason = "a test fake: its parts don't print"
)]
pub struct Machine {
    pub core: Core,
    pub registry: Registry,
    pub log: Rc<RefCell<Log>>,
    pub dir: TempDir,
}

impl Machine {
    pub fn new(lines: usize) -> Self {
        Self::with_tracks(lines, Vec::new())
    }

    pub fn with_tracks(lines: usize, tracks: Vec<AudioTrackInfo>) -> Self {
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

    pub fn ex(&mut self, line: &str) {
        ex(&mut self.core, &self.registry, line);
    }

    pub fn flash(&self) -> &str {
        self.core.editor.flash.as_deref().unwrap_or_default()
    }
}
