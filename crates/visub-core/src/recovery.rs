//! Port of bubblesub2/recovery.py: crash recovery, a copy of each document
//! with unsaved changes, kept up to date while it is edited.
//!
//! The copy of a document is written in its file's own format under the
//! state dir ([`Paths::recovery_dir`]), named by a hash of the file's
//! absolute path (the same names Python gives, so the two read each
//! other's copies). It is written once edits settle ([`RECOVERY_DELAY`]
//! after the last one), or at once when constant editing has kept it
//! from being written for [`RECOVERY_MAX_WAIT`]. It is deleted when the
//! document is saved (or its changes undone) and when the app quits
//! cleanly ([`Recovery::close`]). A document opened while a copy newer
//! than its file exists is offered it ([`Recovery::offer`]);
//! [`Recovery::recover`] loads the copy as unsaved changes. Documents
//! with no file yet have no copy.
//!
//! Differences from Python:
//!
//! - Nothing subscribes: the owner calls [`Recovery::on_changed`] with
//!   the topics of a change, and [`Recovery::pump`] each loop turn (the
//!   debouncer is a deadline, see [`debounce`](crate::debounce), where
//!   Python posts a callback). The documents come as an iterator of
//!   [`RecoverySource`]s, a document with its history and a key that
//!   stays the same while it is open (Python's `id(document)`), so
//!   nothing is collected per call and an idle pump allocates nothing.
//! - What Python tells the editor to flash and to log is a
//!   [`RecoveryEvent`] in [`Recovery::outbox`].
//! - Copies are written with [`write_atomic`] (a temp file beside the
//!   copy, renamed over it) in one reused buffer.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha1::{Digest, Sha1};

use crate::ass::DumpOptions;
use crate::changes::Topic;
use crate::config::{Paths, abspath, write_atomic};
use crate::debounce::{Clock, Debouncer, SystemClock};
use crate::disk_merge::DiskContent;
use crate::document::Document;
use crate::event_hook::Outbox;
use crate::includes::IncludeCache;
use crate::subtitle_files::{parse_subtitles, write_subtitles};
use crate::undo::UndoHistory;

pub const RECOVERY_DELAY: Duration = Duration::from_secs(2);
pub const RECOVERY_MAX_WAIT: Duration = Duration::from_secs(30);

/// What the owner of the editor is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryEvent {
    /// A document has a copy newer than its file.
    Offered { source: PathBuf },
    /// The copy of a document could not be written (Python logs this).
    WriteFailed { source: PathBuf, error: String },
    /// The copy of a document could not be read back.
    RecoverFailed { source: PathBuf, error: String },
}

impl RecoveryEvent {
    /// The flash message, as Python words it.
    pub fn message(&self) -> Option<String> {
        match self {
            Self::Offered { source } => Some(format!(
                "Unsaved changes to {} were recovered: :recover loads them",
                source.display()
            )),
            Self::RecoverFailed { source, error } => Some(format!(
                "Cannot read the recovery copy of {}: {error}",
                source.display()
            )),
            Self::WriteFailed { .. } => None,
        }
    }
}

/// An open document, as recovery sees it.
#[derive(Debug, Clone, Copy)]
pub struct RecoverySource<'a> {
    /// Identifies the document while it is open.
    pub key: u64,
    pub document: &'a Document,
    pub history: &'a UndoHistory,
}

impl RecoverySource<'_> {
    /// The file, if it has one and has unsaved changes.
    fn unsaved_file(&self) -> Option<&Path> {
        self.document
            .source_path
            .as_deref()
            .filter(|path| !path.as_os_str().is_empty() && self.history.is_modified())
    }
}

/// The content version a copy holds.
#[derive(Debug)]
struct Written {
    key: u64,
    source: PathBuf,
    version: u64,
}

#[derive(Debug)]
pub struct Recovery<C: Clock = SystemClock> {
    directory: PathBuf,
    clock: C,
    last_write: Duration,
    written: Vec<Written>,
    offered: HashSet<PathBuf>,
    debouncer: Debouncer,
    includes: IncludeCache,
    scratch: String,
    pub outbox: Outbox<RecoveryEvent>,
}

impl Recovery {
    pub fn new(paths: &Paths) -> Self {
        Self::with_clock(paths.recovery_dir(), SystemClock::new())
    }
}

impl<C: Clock> Recovery<C> {
    pub fn with_clock(directory: PathBuf, clock: C) -> Self {
        let last_write = clock.now();
        Self {
            directory,
            clock,
            last_write,
            written: Vec::new(),
            offered: HashSet::new(),
            debouncer: Debouncer::new(RECOVERY_DELAY),
            includes: IncludeCache::new(),
            scratch: String::new(),
            outbox: Outbox::new(),
        }
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Where the copy of the document whose file is `source` goes: a hash
    /// of its absolute path, with the file's extension.
    pub fn path_for(&self, source: &Path) -> PathBuf {
        copy_path(&self.directory, source)
    }

    /// The copy of `document` if it is newer than the document's file.
    pub fn newer_copy(&self, document: &Document) -> Option<PathBuf> {
        let source = document
            .source_path
            .as_deref()
            .filter(|path| !path.as_os_str().is_empty())?;
        let copy = self.path_for(source);
        let copy_time = fs::metadata(&copy).and_then(|meta| meta.modified()).ok()?;
        match fs::metadata(source).and_then(|meta| meta.modified()) {
            Ok(source_time) if source_time >= copy_time => None,
            _ => Some(copy),
        }
    }

    /// Says that `document` has a newer copy, once per file.
    pub fn offer(&mut self, document: &Document) {
        let Some(source) = document
            .source_path
            .as_deref()
            .filter(|path| !path.as_os_str().is_empty())
        else {
            return;
        };
        if self.offered.contains(source) || self.newer_copy(document).is_none() {
            return;
        }
        self.offered.insert(source.to_owned());
        self.outbox.push(RecoveryEvent::Offered {
            source: source.to_owned(),
        });
    }

    /// Loads the newer copy of `document` into it, as one undo step, still
    /// unsaved. Whether there was one to load.
    pub fn recover(&mut self, document: &mut Document, history: &mut UndoHistory) -> bool {
        let Some(copy) = self.newer_copy(document) else {
            return false;
        };
        let Some(source) = document.source_path.clone() else {
            return false;
        };
        let parsed = fs::read(&copy)
            .map_err(|error| error.to_string())
            .and_then(|data| parse_subtitles(&data, &source).map_err(|error| error.to_string()));
        let recovered = match parsed {
            Ok(recovered) => DiskContent::from_document(recovered),
            Err(error) => {
                self.outbox
                    .push(RecoveryEvent::RecoverFailed { source, error });
                return false;
            }
        };
        history.dispatch(document, None, |d| {
            recovered.apply_to(d);
            let subs = &mut d.subs;
            let current =
                (!subs.lines.is_empty()).then(|| subs.clamp_index(subs.current_sub().unwrap_or(0)));
            subs.set_current(current);
        });
        true
    }

    /// Brings every copy up to date: writes the changed documents',
    /// deletes those of the documents now saved.
    pub fn write_all<'a>(&mut self, sources: impl Iterator<Item = RecoverySource<'a>> + Clone) {
        self.last_write = self.clock.now();
        self.discard_saved(&sources);
        for source in sources {
            let Some(file) = source.unsaved_file() else {
                continue;
            };
            let version = source.history.content_version();
            let seen = self
                .written
                .iter()
                .position(|w| w.key == source.key && w.source == file);
            if seen.is_some_and(|at| self.written[at].version == version) {
                continue;
            }
            if self.write(source.document, file) {
                match seen {
                    Some(at) => self.written[at].version = version,
                    None => self.written.push(Written {
                        key: source.key,
                        source: file.to_owned(),
                        version,
                    }),
                }
            }
        }
    }

    /// On a clean quit: deletes every copy written.
    pub fn close(&mut self) {
        self.debouncer.cancel();
        for written in std::mem::take(&mut self.written) {
            let _ = fs::remove_file(self.path_for(&written.source));
        }
    }

    /// Something changed: `topics` says what. Schedules the copies, or
    /// writes them now after a long stretch of editing.
    pub fn on_changed<'a>(
        &mut self,
        topics: Topic,
        sources: impl Iterator<Item = RecoverySource<'a>> + Clone,
    ) {
        if !topics.contains(Topic::DOCUMENT) {
            return;
        }
        self.discard_saved(&sources);
        if !self.pending(sources.clone()) {
            return;
        }
        let now = self.clock.now();
        if now.saturating_sub(self.last_write) >= RECOVERY_MAX_WAIT {
            self.debouncer.cancel();
            self.write_all(sources);
        } else {
            self.debouncer.schedule(now);
        }
    }

    /// Writes the copies if the edits have settled. Call each loop turn.
    pub fn pump<'a>(&mut self, sources: impl Iterator<Item = RecoverySource<'a>> + Clone) {
        if self.debouncer.poll(self.clock.now()) {
            self.write_all(sources);
        }
    }

    /// How long until [`Recovery::pump`] has something to do.
    pub fn next_wake(&self) -> Option<Duration> {
        self.debouncer.time_left(self.clock.now())
    }

    fn write(&mut self, document: &Document, source: &Path) -> bool {
        let copy = self.path_for(source);
        self.scratch.clear();
        let result = write_subtitles(
            &mut self.scratch,
            document,
            source,
            &mut self.includes,
            DumpOptions::default(),
        )
        .map_err(|error| error.to_string())
        .and_then(|()| write_atomic(&copy, self.scratch.as_bytes()).map_err(|e| e.to_string()));
        match result {
            Ok(()) => true,
            Err(error) => {
                self.outbox.push(RecoveryEvent::WriteFailed {
                    source: source.to_owned(),
                    error,
                });
                false
            }
        }
    }

    /// Deletes the copies of documents saved, renamed or closed.
    fn discard_saved<'a>(&mut self, sources: &(impl Iterator<Item = RecoverySource<'a>> + Clone)) {
        let directory = &self.directory;
        self.written.retain(|written| {
            let live = sources.clone().any(|source| {
                source.key == written.key && source.unsaved_file() == Some(written.source.as_path())
            });
            if !live {
                let _ = fs::remove_file(copy_path(directory, &written.source));
            }
            live
        });
    }

    /// Whether any document has changes its copy does not hold.
    fn pending<'a>(&self, sources: impl Iterator<Item = RecoverySource<'a>>) -> bool {
        sources.into_iter().any(|source| {
            source.unsaved_file().is_some_and(|file| {
                !self.written.iter().any(|w| {
                    w.key == source.key
                        && w.source == file
                        && w.version == source.history.content_version()
                })
            })
        })
    }
}

fn copy_path(directory: &Path, source: &Path) -> PathBuf {
    let digest = Sha1::digest(abspath(source).as_os_str().as_encoded_bytes());
    let mut name = String::with_capacity(24);
    for byte in &digest[..8] {
        let _ = write!(name, "{byte:02x}");
    }
    if let Some(extension) = source.extension() {
        name.push('.');
        name.push_str(&extension.to_string_lossy());
    }
    directory.join(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debounce::ManualClock;
    use crate::document::SubtitleLine;
    use crate::subtitle_files::{load_subtitles, save_subtitles};
    use crate::test_support::TempDir;
    use std::fs::File;
    use std::iter::{Once, once};
    use std::time::SystemTime;

    const KEY: u64 = 7;

    struct Machine<'c> {
        dir: TempDir,
        document: Document,
        history: UndoHistory,
        recovery: Recovery<&'c ManualClock>,
    }

    /// A three-line document saved to `doc.ass`.
    fn saved(clock: &ManualClock) -> Machine<'_> {
        let dir = TempDir::new();
        let path = dir.path().join("doc.ass");
        let mut document = Document::new();
        document.subs.lines = (0..3)
            .map(|i| SubtitleLine {
                text: format!("line {i}"),
                start_time_ms: i * 3000,
                end_time_ms: i * 3000 + 2000,
                ..SubtitleLine::default()
            })
            .collect();
        save_subtitles(
            &document,
            &path,
            &mut IncludeCache::new(),
            DumpOptions::default(),
        )
        .expect("saves");
        let document = load_subtitles(&path).expect("loads");
        let recovery = Recovery::with_clock(dir.path().join("recovery"), clock);
        Machine {
            dir,
            document,
            history: UndoHistory::new(),
            recovery,
        }
    }

    fn source<'a>(document: &'a Document, history: &'a UndoHistory) -> Once<RecoverySource<'a>> {
        once(RecoverySource {
            key: KEY,
            document,
            history,
        })
    }

    impl Machine<'_> {
        fn delete_first(&mut self) {
            self.history
                .dispatch(&mut self.document, None, |d| d.subs.delete_indices([0]));
            self.changed();
        }

        fn changed(&mut self) {
            self.recovery
                .on_changed(Topic::DOCUMENT, source(&self.document, &self.history));
        }

        fn write_all(&mut self) {
            self.recovery
                .write_all(source(&self.document, &self.history));
        }

        fn pump(&mut self) {
            self.recovery.pump(source(&self.document, &self.history));
        }

        fn copy(&self) -> PathBuf {
            self.recovery
                .path_for(self.document.source_path.as_deref().expect("has a file"))
        }

        fn copy_lines(&self) -> usize {
            load_subtitles(&self.copy())
                .expect("loads")
                .subs
                .lines
                .len()
        }
    }

    fn set_mtime(path: &Path, time: SystemTime) {
        File::options()
            .write(true)
            .open(path)
            .and_then(|file| file.set_modified(time))
            .expect("sets mtime");
    }

    #[test]
    fn copy_names_are_a_hash_of_the_path_with_the_extension() {
        let clock = ManualClock::new();
        let recovery = Recovery::with_clock(PathBuf::from("/r"), &clock);
        let name = recovery.path_for(Path::new("/a/b/../doc.ass"));
        assert_eq!(name, recovery.path_for(Path::new("/a/doc.ass")));
        let file = name.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            Path::new(&file)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ass"))
                && file.len() == 20,
            "{file}"
        );
        assert_ne!(name, recovery.path_for(Path::new("/a/other.ass")));
        // hashlib.sha1(b"/a/doc.ass").hexdigest()[:16], as Python names it
        assert_eq!(file, "17ab048e505efbd9.ass");
    }

    #[test]
    fn a_modified_document_gets_a_copy_once_edits_settle() {
        let clock = ManualClock::new();
        let mut m = saved(&clock);
        m.delete_first();
        assert!(!m.copy().exists());
        clock.advance(
            RECOVERY_DELAY
                .checked_sub(Duration::from_millis(1))
                .unwrap(),
        );
        m.pump();
        assert!(!m.copy().exists());
        clock.advance(Duration::from_millis(1));
        m.pump();
        assert_eq!(m.copy().extension().unwrap(), "ass");
        assert_eq!(m.copy_lines(), 2);
    }

    #[test]
    fn constant_editing_writes_the_copy_after_the_max_wait() {
        let clock = ManualClock::new();
        let mut m = saved(&clock);
        clock.advance(RECOVERY_MAX_WAIT);
        m.delete_first();
        assert_eq!(m.copy_lines(), 2);
    }

    #[test]
    fn an_unmodified_document_has_no_copy() {
        let clock = ManualClock::new();
        let mut m = saved(&clock);
        m.write_all();
        assert!(!m.copy().exists());
    }

    #[test]
    fn the_copy_goes_once_saved_undone_or_closed() {
        for command in ["w", "u", "q!"] {
            let clock = ManualClock::new();
            let mut m = saved(&clock);
            m.delete_first();
            m.write_all();
            assert!(m.copy().exists());
            match command {
                "w" => m.history.mark_saved(),
                "u" => assert!(m.history.undo(&mut m.document)),
                _ => {}
            }
            if command == "q!" {
                m.recovery.write_all(std::iter::empty());
            } else {
                m.changed();
            }
            assert!(!m.copy().exists(), "{command}");
        }
    }

    #[test]
    fn a_clean_quit_deletes_the_copies() {
        let clock = ManualClock::new();
        let mut m = saved(&clock);
        m.delete_first();
        m.write_all();
        assert!(m.copy().exists());
        m.recovery.close();
        assert!(!m.copy().exists());
        assert_eq!(m.recovery.next_wake(), None);
    }

    #[test]
    fn an_unchanged_document_is_not_written_again() {
        let clock = ManualClock::new();
        let mut m = saved(&clock);
        m.delete_first();
        m.write_all();
        fs::remove_file(m.copy()).expect("removes");
        m.write_all();
        assert!(!m.copy().exists());
    }

    /// Edits, a crash, and the file opened again with the copy newer.
    fn crash_and_reopen(clock: &ManualClock) -> Machine<'_> {
        let mut crashed = saved(clock);
        crashed.delete_first();
        crashed.write_all();
        let copy = crashed.copy();
        let file = crashed.document.source_path.clone().expect("has a file");
        set_mtime(&file, SystemTime::UNIX_EPOCH);
        let document = load_subtitles(&file).expect("loads");
        let recovery = Recovery::with_clock(crashed.dir.path().join("recovery"), clock);
        assert!(copy.exists());
        Machine {
            dir: crashed.dir,
            document,
            history: UndoHistory::new(),
            recovery,
        }
    }

    #[test]
    fn opening_a_document_with_a_newer_copy_says_so_once() {
        let clock = ManualClock::new();
        let mut m = crash_and_reopen(&clock);
        m.recovery.offer(&m.document);
        m.recovery.offer(&m.document);
        let source = m.document.source_path.clone().unwrap();
        assert_eq!(
            m.recovery.outbox.as_slice(),
            [RecoveryEvent::Offered { source }]
        );
        let message = m.recovery.outbox.as_slice()[0].message().unwrap();
        assert!(message.starts_with("Unsaved changes to "), "{message}");
        assert!(
            message.ends_with(" were recovered: :recover loads them"),
            "{message}"
        );
    }

    #[test]
    fn recover_loads_the_copy_as_unsaved_changes() {
        let clock = ManualClock::new();
        let mut m = crash_and_reopen(&clock);
        assert!(m.recovery.recover(&mut m.document, &mut m.history));
        assert_eq!(m.document.subs.lines.len(), 2);
        assert!(m.history.is_modified());
        assert!(m.history.undo(&mut m.document));
        assert_eq!(m.document.subs.lines.len(), 3);
    }

    #[test]
    fn a_copy_older_than_the_file_is_not_offered() {
        let clock = ManualClock::new();
        let mut m = crash_and_reopen(&clock);
        set_mtime(&m.copy(), SystemTime::UNIX_EPOCH);
        let file = m.document.source_path.clone().unwrap();
        set_mtime(&file, SystemTime::now());
        m.recovery.offer(&m.document);
        assert!(m.recovery.outbox.is_empty());
        assert!(!m.recovery.recover(&mut m.document, &mut m.history));
        assert_eq!(m.document.subs.lines.len(), 3);
    }

    #[test]
    fn a_copy_that_cannot_be_read_is_reported() {
        let clock = ManualClock::new();
        let mut m = crash_and_reopen(&clock);
        fs::write(m.copy(), b"\xff\xfe").expect("writes");
        assert!(!m.recovery.recover(&mut m.document, &mut m.history));
        assert_eq!(m.document.subs.lines.len(), 3);
        assert!(matches!(
            m.recovery.outbox.as_slice(),
            [RecoveryEvent::RecoverFailed { .. }]
        ));
    }
}
