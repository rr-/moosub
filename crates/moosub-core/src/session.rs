//! The open documents and the loop turn that keeps them in step, plus the
//! event plumbing over `EventHook` subscriptions (editor, `app_setup`,
//! `disk_sync`, recovery).
//!
//! A [`Session`] owns a [`Core`] (documents and editor state: what
//! commands and subscribers see) and the event buses whose subscribers
//! get that core. The buses cannot live inside the core they are handed,
//! hence the split. Frontends call only [`Session::pump`] once per loop
//! turn (and after feeding input): it drains every outbox through its bus,
//! asks the file watcher what changed on disk and folds that in, and lets
//! recovery write its copies, then hands back the [`Topic`]s to redraw.
//!
//! Differences from Python: the session's own events go through an
//! [`Outbox`] and [`EventBus`] like every other model's, and the change
//! topics they mean are announced by a subscriber [`Session::new`]
//! installs (Python's `_announce_*` handlers). Delivery is capped at
//! [`MAX_ROUNDS`] per pump, for all buses and all of the pump's
//! deliveries together, where Python would recurse until
//! `RecursionError`. Media and the field editor are not ported yet.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use crate::changes::Topic;
use crate::config::Paths;
use crate::disk_sync::{DiskSync, DiskSyncEvent, Viewer};
use crate::document::Document;
use crate::document::namespace::SubsEvent;
use crate::editor::Editor;
use crate::event_hook::{EventBus, MAX_ROUNDS, Outbox, Runaway};
use crate::file_watch::{PathWatcher, WatchFailure};
use crate::overlay::conflicts_overlay;
use crate::recovery::{Recovery, RecoveryEvent, RecoverySource};
use crate::registers::ReadOnly;
use crate::settings::{SettingChanged, SettingId, SettingsStore};
use crate::state::VimMode;
use crate::theme::react_to_theme_change;
use crate::undo::UndoHistory;
use crate::{playback_follow, viewport_sync};

/// A document and what keeps it company while it is open.
#[derive(Debug)]
pub struct OpenDocument {
    pub document: Document,
    pub history: UndoHistory,
    pub sync: DiskSync,
    /// Identifies the document while it is open (recovery's key).
    pub key: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEvent {
    ActiveDocumentChanged(Option<usize>),
    PathChanged(usize),
    /// The document with this [`OpenDocument::key`] closed.
    DocumentEvicted(u64),
    /// The active document's video, audio or audio track changed, and the
    /// media was reopened (Python's `reload_media` and `audio_track`
    /// paths): what is cached from the old file is stale.
    MediaChanged,
}

impl SessionEvent {
    /// What a frontend redraws for it, as Python's `_announce_*` handlers.
    pub fn topics(self) -> Topic {
        match self {
            Self::ActiveDocumentChanged(_) => {
                Topic::CURSOR | Topic::DOCUMENT | Topic::MODE | Topic::MEDIA | Topic::VIEWPORT
            }
            Self::PathChanged(_) => Topic::CURSOR | Topic::DOCUMENT,
            Self::DocumentEvicted(_) => Topic::ALL,
            Self::MediaChanged => Topic::MEDIA,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionError {
    NoSuchDocument(usize),
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSuchDocument(index) => write!(f, "No document at index {index}"),
        }
    }
}

impl std::error::Error for SessionError {}

/// Port of `SessionState`'s document list.
#[derive(Debug, Default)]
pub struct Documents {
    open: Vec<OpenDocument>,
    active: Option<usize>,
    next_key: u64,
    /// A document opened, closed or changed its file since the session
    /// last set the watched paths.
    paths_changed: bool,
    pub outbox: Outbox<SessionEvent>,
}

impl Documents {
    pub fn len(&self) -> usize {
        self.open.len()
    }

    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &OpenDocument> {
        self.open.iter()
    }

    pub fn get(&self, index: usize) -> Option<&OpenDocument> {
        self.open.get(index)
    }

    pub fn get_mut(&mut self, index: usize) -> Option<&mut OpenDocument> {
        self.open.get_mut(index)
    }

    pub const fn active_index(&self) -> Option<usize> {
        self.active
    }

    /// The open document with [`OpenDocument::key`] `key`.
    pub fn by_key_mut(&mut self, key: u64) -> Option<&mut OpenDocument> {
        self.open.iter_mut().find(|open| open.key == key)
    }

    pub fn active(&self) -> Option<&OpenDocument> {
        self.open.get(self.active?)
    }

    pub fn active_mut(&mut self) -> Option<&mut OpenDocument> {
        self.open.get_mut(self.active?)
    }

    /// Opens `document`; the first one becomes active. Returns its index.
    pub fn add(&mut self, document: Document, undolevels: usize) -> usize {
        let mut history = UndoHistory::new();
        history.set_levels(undolevels);
        let sync = DiskSync::open(&document, &mut history);
        self.next_key += 1;
        self.open.push(OpenDocument {
            document,
            history,
            sync,
            key: self.next_key,
        });
        let index = self.open.len() - 1;
        self.paths_changed = true;
        if self.active.is_none() {
            self.active = Some(index);
            self.outbox
                .push(SessionEvent::ActiveDocumentChanged(Some(index)));
        }
        index
    }

    pub fn set_active(&mut self, index: Option<usize>) -> Result<(), SessionError> {
        if let Some(index) = index
            && index >= self.open.len()
        {
            return Err(SessionError::NoSuchDocument(index));
        }
        if self.active != index {
            self.active = index;
            self.outbox.push(SessionEvent::ActiveDocumentChanged(index));
        }
        Ok(())
    }

    /// Puts `document` in place of the active one, with a fresh history,
    /// or opens it if none is active (Python's `replace_active_document`).
    /// Returns its index.
    pub fn replace_active(&mut self, document: Document, undolevels: usize) -> usize {
        let Some(index) = self.active else {
            let index = self.add(document, undolevels);
            self.set_active(Some(index)).expect("just added");
            return index;
        };
        let mut history = UndoHistory::new();
        history.set_levels(undolevels);
        let sync = DiskSync::open(&document, &mut history);
        self.next_key += 1;
        let mut old = std::mem::replace(
            &mut self.open[index],
            OpenDocument {
                document,
                history,
                sync,
                key: self.next_key,
            },
        );
        old.sync.forget(&mut old.history);
        self.paths_changed = true;
        self.outbox.push(SessionEvent::DocumentEvicted(old.key));
        self.outbox
            .push(SessionEvent::ActiveDocumentChanged(Some(index)));
        index
    }

    /// Records that the document at `index` now has `path` as its file.
    pub fn set_path(&mut self, index: usize, path: Option<PathBuf>) -> Result<(), SessionError> {
        let open = self
            .open
            .get_mut(index)
            .ok_or(SessionError::NoSuchDocument(index))?;
        open.document.source_path = path;
        open.sync = DiskSync::open(&open.document, &mut open.history);
        self.paths_changed = true;
        self.outbox.push(SessionEvent::PathChanged(index));
        Ok(())
    }

    /// Closes the document at `index`, forgetting its history, and moves
    /// the active document to its neighbour.
    pub fn close(&mut self, index: usize) -> Result<OpenDocument, SessionError> {
        if index >= self.open.len() {
            return Err(SessionError::NoSuchDocument(index));
        }
        let mut closed = self.open.remove(index);
        closed.sync.forget(&mut closed.history);
        self.paths_changed = true;
        self.outbox.push(SessionEvent::DocumentEvicted(closed.key));
        let active = match self.active {
            _ if self.open.is_empty() => None,
            Some(active) if active > index => Some(active - 1),
            Some(active) => Some(active.min(self.open.len() - 1)),
            None => None,
        };
        if active != self.active || self.active == Some(index) {
            self.active = active;
            self.outbox
                .push(SessionEvent::ActiveDocumentChanged(active));
        }
        Ok(closed)
    }

    fn recovery_sources(&self) -> impl Iterator<Item = RecoverySource<'_>> + Clone {
        self.open.iter().map(|open| RecoverySource {
            key: open.key,
            document: &open.document,
            history: &open.history,
        })
    }
}

/// What commands and subscribers work on.
#[derive(Debug, Default)]
pub struct Core {
    pub documents: Documents,
    pub editor: Editor,
    pub recovery: Option<Recovery>,
    pub paths: Option<Paths>,
}

impl Core {
    pub fn new(settings: SettingsStore) -> Self {
        let mut editor = Editor::new(settings);
        editor
            .services
            .media
            .set_audio_delay_ms(editor.settings.audio_delay);
        editor
            .services
            .media
            .set_audio_device(&editor.settings.audio_device);
        editor
            .services
            .media
            .set_frame_cache_mib(editor.settings.frame_cache_mib);
        editor
            .services
            .media
            .set_autobreak(editor.settings.autobreak);
        Self {
            editor,
            ..Self::default()
        }
    }

    pub fn undolevels(&self) -> usize {
        usize::try_from(self.editor.settings.undolevels).unwrap_or(1)
    }

    /// Tells the editor the active document's content version, for the
    /// problem checkers' caches (see [`Editor::content_version`]).
    pub fn sync_content_version(&mut self) {
        self.editor.content_version = self.content_version();
    }

    /// The active document's identity and edit count in one number.
    pub fn content_version(&self) -> u64 {
        // the document's key too: two documents (or a file closed and
        // opened again) can have the same count of edits
        self.documents.active().map_or(0, |open| {
            let mut hasher = DefaultHasher::new();
            (open.key, open.history.content_version()).hash(&mut hasher);
            hasher.finish()
        })
    }

    /// The active document's [`edit_count`](crate::undo::UndoHistory::edit_count),
    /// told apart from another document's as [`content_version`](Self::content_version) is.
    pub fn edit_count(&self) -> u64 {
        self.documents.active().map_or(0, |open| {
            let mut hasher = DefaultHasher::new();
            (open.key, open.history.edit_count()).hash(&mut hasher);
            hasher.finish()
        })
    }

    /// Opens `document` with the configured undo levels.
    pub fn open(&mut self, document: Document) -> usize {
        let levels = self.undolevels();
        self.documents.add(document, levels)
    }
}

/// The event buses, one per kind of model event. Frontends add their own
/// subscribers here; [`Session::new`] adds the ones that turn events into
/// change topics.
#[derive(Default)]
pub struct Buses {
    pub subs: EventBus<Core, SubsEvent>,
    pub settings: EventBus<Core, SettingChanged>,
    pub session: EventBus<Core, SessionEvent>,
    pub disk_sync: EventBus<Core, DiskSyncEvent>,
    pub recovery: EventBus<Core, RecoveryEvent>,
}

impl std::fmt::Debug for Buses {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Buses").finish_non_exhaustive()
    }
}

impl Buses {
    /// One round over every outbox; whether anything was delivered.
    fn round(&mut self, core: &mut Core) -> bool {
        let mut any = false;
        for index in 0..core.documents.len() {
            any |= self.subs.round(core, |core| {
                Some(&mut core.documents.get_mut(index)?.document.subs.outbox)
            });
            any |= self.disk_sync.round(core, |core| {
                Some(&mut core.documents.get_mut(index)?.sync.outbox)
            });
        }
        any |= self
            .settings
            .round(core, |core| Some(core.editor.settings.outbox_mut()));
        any |= self
            .session
            .round(core, |core| Some(&mut core.documents.outbox));
        any |= self
            .session
            .round(core, |core| Some(&mut core.editor.services.media.outbox));
        any |= self.recovery.round(core, |core| {
            core.recovery.as_mut().map(|recovery| &mut recovery.outbox)
        });
        any
    }

    fn drop_queued(core: &mut Core) {
        for open in &mut core.documents.open {
            open.document.subs.outbox.clear();
            open.sync.outbox.clear();
        }
        core.editor.settings.outbox_mut().clear();
        core.documents.outbox.clear();
        core.editor.services.media.outbox.clear();
        // a skip whose line change was just dropped must not eat the next
        core.editor.services.media.take_follow_skip();
        if let Some(recovery) = core.recovery.as_mut() {
            recovery.outbox.clear();
        }
    }

    fn install_announcers(&mut self) {
        self.subs.subscribe(|core, _| {
            core.editor.changes.notify(Topic::CURSOR);
            follow_cursor(core);
        });
        self.session.subscribe(|core, event| {
            if let SessionEvent::ActiveDocumentChanged(Some(index))
            | SessionEvent::PathChanged(index) = *event
                && let Some(path) = core
                    .documents
                    .get(index)
                    .and_then(|open| open.document.source_path.as_deref())
            {
                core.editor.remember_file(path);
            }
            if matches!(
                event,
                SessionEvent::ActiveDocumentChanged(_) | SessionEvent::PathChanged(_)
            ) {
                let name = core
                    .documents
                    .active()
                    .and_then(|open| open.document.source_path.as_deref())
                    .map_or_default(|path| path.to_string_lossy().into_owned());
                core.editor.registers.set_read_only(ReadOnly::File, &name);
            }
            core.editor.changes.notify(event.topics());
            let topics = core.editor.services.media.follow(*event, &core.documents);
            core.editor.changes.notify(topics);
            follow_cursor(core);
        });
        self.settings.subscribe(|core, event| {
            core.editor.changes.notify(Topic::SETTINGS);
            if event.id() == SettingId::Scrolloff
                && let Some(open) = core.documents.active()
            {
                viewport_sync::sync(&mut core.editor, &open.document);
            }
            if event.id() == SettingId::AudioDelay {
                let delay_ms = core.editor.settings.audio_delay;
                core.editor.services.media.set_audio_delay_ms(delay_ms);
            }
            if event.id() == SettingId::AudioDevice {
                let editor = &mut core.editor;
                editor
                    .services
                    .media
                    .set_audio_device(&editor.settings.audio_device);
            }
            if event.id() == SettingId::FrameCache {
                let mib = core.editor.settings.frame_cache_mib;
                core.editor.services.media.set_frame_cache_mib(mib);
            }
            if event.id() == SettingId::Autobreak {
                let enabled = core.editor.settings.autobreak;
                core.editor.services.media.set_autobreak(enabled);
            }
            // as Python drops its problems memo on any setting
            core.editor.services.problems.borrow_mut().invalidate();
            if event.id() == SettingId::Undolevels {
                let levels = core.undolevels();
                for open in &mut core.documents.open {
                    open.history.set_levels(levels);
                }
            }
            if event.is_theme()
                && let Some(paths) = core.paths.as_ref()
                && let Err(error) = react_to_theme_change(&mut core.editor.settings, paths, event)
            {
                core.editor.flash(error.to_string());
            }
        });
        self.disk_sync.subscribe(|core, event| {
            core.editor.changes.notify(Topic::DOCUMENT | Topic::CURSOR);
            if let Some(message) = event.message() {
                core.editor.flash(message);
            }
            if matches!(event, DiskSyncEvent::Merged { list: true, .. })
                && let Some(open) = core.documents.active()
            {
                let overlay = conflicts_overlay(&open.sync, &open.history);
                core.editor.enter_overlay_mode(overlay);
            }
        });
        self.recovery.subscribe(|core, event| {
            if let Some(message) = event.message() {
                core.editor.flash(message);
            }
        });
    }
}

/// What Python's `ActiveDocumentSubscription` users do: the viewport
/// scrolls to the current line, and playback seeks to it.
fn follow_cursor(core: &mut Core) {
    if let Some(open) = core.documents.active() {
        viewport_sync::sync(&mut core.editor, &open.document);
        playback_follow::apply(&mut core.editor, &open.document);
    }
}

pub struct Session {
    pub core: Core,
    pub buses: Buses,
    watcher: Option<Box<dyn PathWatcher>>,
    changed_paths: Vec<PathBuf>,
    from_threads: Option<Receiver<Topic>>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("core", &self.core)
            .field("watching", &self.watcher.is_some())
            .finish_non_exhaustive()
    }
}

impl Session {
    pub fn new(core: Core) -> Self {
        let mut buses = Buses::default();
        buses.install_announcers();
        Self {
            core,
            buses,
            watcher: None,
            changed_paths: Vec::new(),
            from_threads: None,
        }
    }

    pub fn set_watcher(&mut self, watcher: Box<dyn PathWatcher>) {
        self.watcher = Some(watcher);
        self.core.documents.paths_changed = true;
    }

    /// Topics worker threads send (a job finished) join the next pump's.
    pub fn set_thread_topics(&mut self, from_threads: Receiver<Topic>) {
        self.from_threads = Some(from_threads);
    }

    /// One loop turn: runs the work jobs posted, delivers every queued
    /// event, folds in files changed on disk, lets recovery write, and
    /// returns what to redraw. Allocates nothing when there is nothing to
    /// do.
    ///
    /// When subscribers keep emitting for [`MAX_ROUNDS`] rounds, counted
    /// over the whole pump (its three deliveries share one count), the
    /// events still queued are dropped, everything is marked for redraw,
    /// and the error says so (the frontend logs it).
    pub fn pump(&mut self) -> Result<Topic, Runaway> {
        if let Some(from_threads) = &self.from_threads {
            self.core.editor.changes.receive(from_threads);
        }
        crate::jobs::run_posted(&mut self.core);
        let mut rounds = 0;
        let mut result = self.deliver(&mut rounds);
        if self.core.documents.paths_changed && self.watcher.is_some() {
            self.core.documents.paths_changed = false;
            for failure in self.watch_paths() {
                let message = format!(
                    "Cannot watch {}: {}",
                    failure.directory.display(),
                    failure.error
                );
                self.core.editor.flash(message);
            }
        }
        self.pump_watcher();
        if result.is_ok() {
            result = self.deliver(&mut rounds);
        }
        self.core.sync_merged_edit();
        let preview = self.core.sync_preview();
        self.core.editor.changes.notify(preview);
        let topics = self.core.editor.changes.take();
        let core = &mut self.core;
        if let Some(recovery) = core.recovery.as_mut() {
            recovery.on_changed(topics, core.documents.recovery_sources());
            recovery.pump(core.documents.recovery_sources());
        }
        if result.is_ok()
            && !self
                .core
                .recovery
                .as_ref()
                .is_none_or(|r| r.outbox.is_empty())
        {
            result = self.deliver(&mut rounds);
        }
        let topics = topics | self.core.editor.changes.take();
        if result.is_err() {
            // what the dropped events would have announced is unknown
            self.core.editor.changes.notify(Topic::ALL);
        }
        result.map(|()| topics)
    }

    /// How long the frontend may sleep before the next [`pump`](Self::pump)
    /// has timed work to do.
    pub fn next_wake(&self) -> Option<Duration> {
        let watcher = self
            .watcher
            .as_ref()
            .and_then(|watcher| watcher.next_wake());
        let recovery = self.core.recovery.as_ref().and_then(Recovery::next_wake);
        match (watcher, recovery) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Delivers until nothing is queued, counting each round that
    /// delivered something in `rounds`, which one pump shares across its
    /// phases: at [`MAX_ROUNDS`] the rest is dropped.
    fn deliver(&mut self, rounds: &mut usize) -> Result<(), Runaway> {
        while self.buses.round(&mut self.core) {
            *rounds += 1;
            if *rounds >= MAX_ROUNDS {
                Buses::drop_queued(&mut self.core);
                return Err(Runaway);
            }
        }
        Ok(())
    }

    fn watch_paths(&mut self) -> Vec<WatchFailure> {
        let Some(watcher) = self.watcher.as_mut() else {
            return Vec::new();
        };
        let paths: Vec<&Path> = self
            .core
            .documents
            .open
            .iter()
            .filter_map(|open| open.sync.watched_path())
            .collect();
        watcher.set_paths(&paths)
    }

    fn pump_watcher(&mut self) {
        let Some(watcher) = self.watcher.as_mut() else {
            return;
        };
        watcher.pump(&mut self.changed_paths);
        if self.changed_paths.is_empty() {
            return;
        }
        let list_may_open = matches!(
            self.core.editor.modal.mode,
            VimMode::Normal | VimMode::TextNormal
        );
        for path in self.changed_paths.drain(..) {
            for open in &mut self.core.documents.open {
                let viewer = Viewer {
                    edit: None,
                    list_may_open,
                };
                open.sync
                    .file_changed(&path, &mut open.document, &mut open.history, viewer);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::ass::DumpOptions;
    use crate::cmd::testing::ex;
    use crate::cmd::{Registry, builtin};
    use crate::document::SubtitleLine;
    use crate::includes::IncludeCache;
    use crate::input::dispatch_key;
    use crate::subtitle_files::{load_subtitles, save_subtitles};
    use crate::test_support::TempDir;

    fn session() -> Session {
        Session::new(Core::default())
    }

    #[test]
    fn add_document_activates_the_first_and_announces_it() {
        let mut session = session();
        let first = session.core.open(Document::new());
        let second = session.core.open(Document::new());
        assert_eq!((first, second), (0, 1));
        assert_eq!(session.core.documents.active_index(), Some(0));
        let topics = session.pump().unwrap();
        assert!(topics.contains(SessionEvent::ActiveDocumentChanged(None).topics()));
        assert_eq!(session.pump(), Ok(Topic::NONE));
    }

    #[test]
    fn opening_switching_to_and_renaming_a_file_make_it_recent() {
        let mut session = session();
        let mut document = Document::new();
        document.source_path = Some(PathBuf::from("/subs/a.moo"));
        session.core.open(document);
        session.core.open(Document::new());
        session.pump().unwrap();
        assert_eq!(session.core.editor.recent_files, ["/subs/a.moo"]);
        session.core.documents.set_active(Some(1)).unwrap();
        session.pump().unwrap();
        assert_eq!(session.core.editor.recent_files, ["/subs/a.moo"]);
        let path = Some(PathBuf::from("/subs/b.moo"));
        session.core.documents.set_path(1, path).unwrap();
        session.core.documents.set_active(Some(0)).unwrap();
        session.pump().unwrap();
        assert_eq!(
            session.core.editor.recent_files,
            ["/subs/b.moo", "/subs/a.moo"]
        );
    }

    #[test]
    fn set_active_switches_clears_and_rejects_bad_indices() {
        let mut session = session();
        session.core.open(Document::new());
        session.core.open(Document::new());
        session.pump().unwrap();
        session.core.documents.set_active(Some(1)).unwrap();
        assert_eq!(session.core.documents.active_index(), Some(1));
        session.core.documents.set_active(None).unwrap();
        assert!(session.core.documents.active().is_none());
        assert_eq!(
            session.core.documents.set_active(Some(5)),
            Err(SessionError::NoSuchDocument(5))
        );
        let seen = Rc::new(RefCell::new(Vec::new()));
        let log = Rc::clone(&seen);
        session
            .buses
            .session
            .subscribe(move |_, event| log.borrow_mut().push(*event));
        session.pump().unwrap();
        assert_eq!(
            *seen.borrow(),
            [
                SessionEvent::ActiveDocumentChanged(Some(1)),
                SessionEvent::ActiveDocumentChanged(None)
            ]
        );
    }

    #[test]
    fn close_moves_the_active_document_and_evicts() {
        let mut session = session();
        for _ in 0..3 {
            session.core.open(Document::new());
        }
        session.core.documents.set_active(Some(2)).unwrap();
        session.core.documents.close(2).unwrap();
        assert_eq!(session.core.documents.active_index(), Some(1));
        session.core.documents.close(0).unwrap();
        assert_eq!(session.core.documents.active_index(), Some(0));
        session.core.documents.close(0).unwrap();
        assert_eq!(session.core.documents.active_index(), None);
        assert_eq!(session.pump(), Ok(Topic::ALL));
        assert!(session.core.documents.close(0).is_err());
    }

    #[test]
    fn subs_events_mean_cursor_and_undolevels_reach_every_history() {
        let mut session = session();
        session.core.open(Document::new());
        session.pump().unwrap();
        let open = session.core.documents.active_mut().unwrap();
        open.document.subs.insert_line(0, None);
        open.document.subs.set_current(Some(0));
        assert!(session.pump().unwrap().contains(Topic::CURSOR));
        session
            .core
            .editor
            .settings
            .set_by_name("undolevels", "1")
            .unwrap();
        assert_eq!(session.pump(), Ok(Topic::SETTINGS));
        let open = session.core.documents.active_mut().unwrap();
        for text in ["a", "b"] {
            open.history.dispatch(&mut open.document, None, |document| {
                document.subs.insert_line(0, None);
                let _ = text;
            });
        }
        assert_eq!(open.history.undo_len(), 1);
    }

    #[test]
    fn a_setting_change_forgets_the_problem_caches() {
        let mut session = session();
        session.core.open(Document::new());
        session.pump().unwrap();
        let problems = &session.core.editor.services.problems;
        problems.borrow_mut().text_problems("a", "en");
        problems.borrow_mut().text_problems("a", "en");
        assert_eq!(problems.borrow().stats().text_hits, 1);
        session
            .core
            .editor
            .settings
            .set_by_name("undolevels", "3")
            .unwrap();
        session.pump().unwrap();
        let problems = &session.core.editor.services.problems;
        problems.borrow_mut().text_problems("a", "en");
        assert_eq!(problems.borrow().stats().text_misses, 2);
    }

    #[test]
    fn two_documents_never_share_a_content_version() {
        let mut core = session().core;
        let first = core.open(Document::new());
        core.documents.set_active(Some(first)).unwrap();
        core.sync_content_version();
        let one = core.editor.content_version;
        let second = core.open(Document::new());
        core.documents.set_active(Some(second)).unwrap();
        core.sync_content_version();
        assert_ne!(core.editor.content_version, one);
    }

    #[test]
    fn subscribers_that_keep_emitting_are_stopped() {
        let mut session = session();
        session.buses.settings.subscribe(|core, _| {
            let next = core.editor.settings.scrolloff + 1;
            core.editor
                .settings
                .edit(|settings| settings.scrolloff = next);
        });
        session
            .core
            .editor
            .settings
            .edit(|settings| settings.scrolloff = 1);
        assert_eq!(session.pump(), Err(Runaway));
        assert_eq!(
            session.core.editor.settings.scrolloff,
            1 + i64::try_from(MAX_ROUNDS).unwrap()
        );
        assert_eq!(session.pump(), Ok(Topic::ALL));
    }

    #[test]
    fn a_runaway_drops_a_pending_follow_skip_with_its_event() {
        let mut session = session();
        session.buses.settings.subscribe(|core, _| {
            let next = core.editor.settings.scrolloff + 1;
            core.editor
                .settings
                .edit(|settings| settings.scrolloff = next);
        });
        session.core.editor.services.media.skip_next_follow();
        session
            .core
            .editor
            .settings
            .edit(|settings| settings.scrolloff = 1);
        assert_eq!(session.pump(), Err(Runaway));
        assert!(!session.core.editor.services.media.take_follow_skip());
    }

    #[test]
    fn deliveries_share_one_round_cap() {
        // `pump` delivers up to three times with one count; two bursts of
        // two thirds of the cap each fit alone but not together
        let stop = i64::try_from(MAX_ROUNDS * 2 / 3).unwrap();
        let mut session = session();
        session.buses.settings.subscribe(move |core, _| {
            let next = core.editor.settings.scrolloff + 1;
            if next < stop {
                core.editor
                    .settings
                    .edit(|settings| settings.scrolloff = next);
            }
        });
        let mut rounds = 0;
        session
            .core
            .editor
            .settings
            .edit(|settings| settings.scrolloff = 1);
        assert_eq!(session.deliver(&mut rounds), Ok(()));
        assert_eq!(rounds, usize::try_from(stop - 1).unwrap());
        session
            .core
            .editor
            .settings
            .edit(|settings| settings.scrolloff = 1);
        assert_eq!(session.deliver(&mut rounds), Err(Runaway));
        assert_eq!(rounds, MAX_ROUNDS);
    }

    #[derive(Default)]
    struct FakeWatcher {
        set: Rc<RefCell<Vec<PathBuf>>>,
        changed: Rc<RefCell<Vec<PathBuf>>>,
    }

    impl PathWatcher for FakeWatcher {
        fn set_paths(&mut self, paths: &[&Path]) -> Vec<WatchFailure> {
            *self.set.borrow_mut() = paths.iter().map(|path| path.to_path_buf()).collect();
            Vec::new()
        }

        fn pump(&mut self, changed: &mut Vec<PathBuf>) {
            changed.append(&mut self.changed.borrow_mut());
        }

        fn next_wake(&self) -> Option<Duration> {
            None
        }
    }

    #[test]
    fn the_watcher_follows_the_documents_paths() {
        let mut session = session();
        let watcher = FakeWatcher::default();
        let set = Rc::clone(&watcher.set);
        let changed = Rc::clone(&watcher.changed);
        session.set_watcher(Box::new(watcher));
        let index = session.core.open(Document::new());
        session.pump().unwrap();
        assert!(set.borrow().is_empty());
        let dir = TempDir::new();
        let path = dir.path().join("a.bsub");
        std::fs::write(&path, "").unwrap();
        session
            .core
            .documents
            .set_path(index, Some(path.clone()))
            .unwrap();
        session.pump().unwrap();
        assert_eq!(set.borrow().as_slice(), std::slice::from_ref(&path));
        std::fs::remove_file(&path).unwrap();
        // a change to a file that cannot be read keeps the document
        changed.borrow_mut().push(path);
        session.pump().unwrap();
        assert_eq!(session.core.documents.len(), 1);
    }

    fn save(document: &Document, path: &Path) {
        save_subtitles(
            document,
            path,
            &mut IncludeCache::new(),
            DumpOptions::default(),
        )
        .unwrap();
    }

    // test_conflict_keeps_yours_and_lists_it
    #[test]
    fn a_merge_with_a_conflict_opens_the_list_whose_keys_go_and_take() {
        let dir = TempDir::new();
        let path = dir.path().join("subs.ass");
        let mut document = Document::new();
        document
            .subs
            .set_lines((0..6).map(|i| SubtitleLine::with_text(&format!("line {i}"))));
        save(&document, &path);
        let mut session = session();
        let watcher = FakeWatcher::default();
        let changed = Rc::clone(&watcher.changed);
        session.set_watcher(Box::new(watcher));
        session.core.open(load_subtitles(&path).unwrap());
        session.pump().unwrap();
        let open = session.core.documents.active_mut().unwrap();
        open.history.dispatch(&mut open.document, None, |d| {
            d.subs.line_mut(3).text = "mine".to_owned();
        });
        let mut theirs = load_subtitles(&path).unwrap();
        theirs.subs.line_mut(3).text = "theirs".to_owned();
        save(&theirs, &path);
        changed.borrow_mut().push(path);
        session.pump().unwrap();

        let text = |session: &Session| {
            let subs = &session.core.documents.active().unwrap().document.subs;
            subs.line(3).text.clone()
        };
        let overlay = session.core.editor.modal.overlay.as_ref().unwrap();
        assert_eq!(overlay.rows, ["   4  text: yours mine  disk theirs"]);
        assert_eq!(overlay.title, "Conflicts with the file on disk (1)");
        assert_eq!(text(&session), "mine");
        let mut registry = Registry::new();
        builtin::register(&mut registry).unwrap();
        dispatch_key(&mut session.core, &registry, "<enter>").unwrap();
        assert!(session.core.editor.modal.overlay.is_none());
        let subs = &session.core.documents.active().unwrap().document.subs;
        assert_eq!(subs.current_sub(), Some(3));

        ex(&mut session.core, &registry, "conflicts");
        assert!(session.core.editor.modal.overlay.is_some());
        dispatch_key(&mut session.core, &registry, "t").unwrap();
        assert_eq!(text(&session), "theirs");
        assert!(session.core.editor.modal.overlay.is_none());
        ex(&mut session.core, &registry, "undo");
        assert_eq!(text(&session), "mine");
        ex(&mut session.core, &registry, "conflicts");
        let overlay = session.core.editor.modal.overlay.as_ref().unwrap();
        assert_eq!(overlay.rows, ["no conflicts"]);
    }
}
