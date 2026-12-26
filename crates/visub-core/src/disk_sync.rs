//! Port of `bubblesub2/disk_sync.py`: keeping an open document in step
//! with its file on disk.
//!
//! A [`DiskSync`] remembers its document's file as last read or written:
//! a hash of its bytes and what they hold. When the file changes (another
//! program saved it; `file_watch` notices and the frontend calls
//! [`DiskSync::file_changed`]), the change is folded into the document as
//! one undo step: a document without edits of its own just takes the
//! file, one with edits gets a three-way merge ([`crate::disk_merge`]) that keeps
//! the document's side of any conflict and lists the conflicts.
//! [`DiskSync::changed_on_disk`] is what `:w` asks before writing over a
//! change it has not seen.
//!
//! Differences from Python:
//!
//! - One `DiskSync` per document, owned next to its [`Document`] and
//!   [`UndoHistory`] (Python's keeps dicts keyed by `id(document)` and
//!   subscribes to the session). Dropping it is `forget`. It does not talk
//!   to a watcher: the frontend collects [`watched_paths`] for its
//!   [`PathWatcher`](crate::file_watch::PathWatcher) when a document's
//!   file may have changed, and offers each changed path to
//!   [`DiskSync::file_changed`].
//! - There is no editor here. What Python reads off `Editor` is passed in
//!   as a [`Viewer`] (the open [`FieldEdit`] of the active document, and
//!   whether the conflicts list may open over what it is doing), and what
//!   it does to the editor (a flash message, opening the list, reopening
//!   an edit whose document emptied) is a [`DiskSyncEvent`] in
//!   [`DiskSync::outbox`], which the owner dispatches on an `EventBus`
//!   like any other model's.
//! - A conflict's line (Python: the `SubtitleLine` object, found again by
//!   identity) is an anchor the [`UndoHistory`] keeps current through
//!   every insertion and deletion, undo and redo included. See
//!   [`Place`]. A line deleted since stays gone when undo brings it
//!   back, where Python finds it again.
//! - The digest is SHA-1 (the crate has it; this only spots a changed
//!   file, nothing depends on it matching Python's SHA-256). The file is
//!   read into a buffer the `DiskSync` keeps, so a poll that finds the
//!   file as it was allocates nothing.
//! - `ConflictListState` is the frontend's popup; its data is here:
//!   [`DiskSync::conflict_rows`], [`DiskSync::conflict_place`] and
//!   [`DiskSync::take_conflict`].

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sha1::{Digest, Sha1};

use crate::config::abspath;
use crate::disk_merge::{
    Conflict, DiskContent, EditField, FieldValue, MergeResult, Take, count_changed_lines,
    field_conflict, merge,
};
use crate::document::{Document, LineId, Selection};
use crate::event_hook::Outbox;
use crate::subtitle_files::parse_subtitles;
use crate::undo::{AnchorId, UndoHistory};

pub const CHANGED_ON_DISK_MESSAGE: &str = "File changed on disk; :w! to overwrite";
pub const NO_CONFLICTS: &str = "no conflicts";

type FileDigest = [u8; 20];

fn digest_of(data: &[u8]) -> FileDigest {
    Sha1::digest(data).into()
}

fn read_into(path: &Path, buffer: &mut Vec<u8>) -> io::Result<()> {
    buffer.clear();
    let mut file = File::open(path)?;
    if let Ok(meta) = file.metadata() {
        buffer.reserve(usize::try_from(meta.len()).unwrap_or(0).saturating_add(1));
    }
    file.read_to_end(buffer)?;
    Ok(())
}

/// A text being typed into a line: Python's `FieldEditState`, the part
/// the merge reads and moves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldEdit {
    pub field: EditField,
    pub subtitle_index: usize,
    /// The other lines the edit goes to (a multi-line edit).
    pub target_indices: Vec<usize>,
    pub buffer: String,
    /// What the field held when the edit began.
    pub original_buffer: String,
    /// In characters.
    pub cursor: usize,
}

impl FieldEdit {
    /// Whether anything was typed.
    pub fn is_dirty(&self) -> bool {
        self.buffer != self.original_buffer
    }

    fn show(&mut self, text: String) {
        self.cursor = self.cursor.min(text.chars().count());
        self.original_buffer.clone_from(&text);
        self.buffer = text;
    }
}

/// What the editor shows of the document being synced, as far as a merge
/// cares.
#[derive(Debug, Default)]
pub struct Viewer<'a> {
    /// The open field edit, if the document is the active one.
    pub edit: Option<&'a mut FieldEdit>,
    /// Whether the conflicts list may open now: the document is active
    /// and the editor is in a mode that is not typing.
    pub list_may_open: bool,
}

impl Viewer<'_> {
    /// A document nobody is looking at.
    pub const fn background() -> Self {
        Viewer {
            edit: None,
            list_may_open: false,
        }
    }
}

/// What the owner of the editor is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskSyncEvent {
    /// A document without edits of its own took the file.
    Reloaded { lines: usize },
    /// The file was merged into a document with edits of its own.
    /// `list` says the conflicts list should open (the message then
    /// leaves out the hint to `:conflicts`).
    Merged {
        lines: usize,
        conflicts: usize,
        list: bool,
    },
    /// The file changed to something that is not a subtitle file; the
    /// document was left alone.
    Unreadable { name: String, error: String },
    /// The merge left the document with no lines while a field edit was
    /// open; reopen the edit if it is in a mode that has one.
    EditEmptied,
}

impl DiskSyncEvent {
    /// The flash message, as Python words it.
    pub fn message(&self) -> Option<String> {
        let noun = |lines: usize| if lines == 1 { "line" } else { "lines" };
        match self {
            Self::Reloaded { lines } => Some(format!(
                "Reloaded from disk: {lines} {} changed",
                noun(*lines)
            )),
            Self::Merged {
                lines,
                conflicts: 0,
                ..
            } => Some(format!(
                "Merged from disk: {lines} {} changed",
                noun(*lines)
            )),
            Self::Merged {
                lines,
                conflicts,
                list,
            } => {
                let plural = if *conflicts == 1 { "" } else { "s" };
                let mut message = format!(
                    "Merged from disk: {lines} {}, {conflicts} conflict{plural} (kept yours)",
                    noun(*lines)
                );
                if !list {
                    message.push_str("; :conflicts lists them");
                }
                Some(message)
            }
            Self::Unreadable { name, error } => Some(format!(
                "Cannot read {name} as changed on disk ({error}); kept yours"
            )),
            Self::EditEmptied => None,
        }
    }
}

/// Where a conflict is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// Not on a line: a style, a Script Info key.
    NotOnLine,
    /// On this line of the document now (for a line the file has and the
    /// document deleted: where it would go back).
    At(usize),
    /// On a line since deleted (or after one, for a line to put back).
    Gone,
}

/// What [`DiskSync::take_conflict`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Taken {
    Took { label: String },
    LineGone,
    NoSuchConflict,
}

#[derive(Debug)]
struct KnownFile {
    /// Absolute, as the watcher reports it.
    path: PathBuf,
    digest: FileDigest,
    content: DiskContent,
}

/// A conflict and the line it is on, which the history follows.
#[derive(Debug)]
struct Tracked {
    conflict: Conflict,
    /// `None` for conflicts off the lines, and for one that puts a line
    /// back at the very start; one that puts a line back elsewhere follows
    /// the line it goes after.
    anchor: Option<AnchorId>,
    /// The id of the anchored line, so a take refuses a line that is not
    /// the one the conflict was found on, wherever the anchor landed.
    line: Option<LineId>,
}

#[derive(Debug, Default)]
pub struct DiskSync {
    known: Option<KnownFile>,
    conflicts: Vec<Tracked>,
    scratch: Vec<u8>,
    pub outbox: Outbox<DiskSyncEvent>,
}

/// The files to watch for these documents' syncs, without repeats.
pub fn watched_paths<'a>(syncs: impl IntoIterator<Item = &'a DiskSync>) -> Vec<&'a Path> {
    let mut paths: Vec<&Path> = Vec::new();
    for path in syncs.into_iter().filter_map(DiskSync::watched_path) {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

impl DiskSync {
    /// A sync for `document`, which knows its file as it is now.
    pub fn open(document: &Document, history: &mut UndoHistory) -> Self {
        let mut sync = Self::default();
        sync.remember(document, history, None);
        sync
    }

    /// The file this document's changes are watched at.
    pub fn watched_path(&self) -> Option<&Path> {
        self.known.as_ref().map(|known| known.path.as_path())
    }

    /// Whether `path` is the watched file.
    pub fn watches(&self, path: &Path) -> bool {
        self.watched_path().is_some_and(|own| own == abspath(path))
    }

    /// Takes `data` (read from its file if not given) as what `document`'s
    /// file holds now, as bsub sees it: just read or written. A document
    /// with no file, or one that cannot be read, is not watched.
    pub fn remember(
        &mut self,
        document: &Document,
        history: &mut UndoHistory,
        data: Option<&[u8]>,
    ) {
        let Some(path) = document
            .source_path
            .as_deref()
            .filter(|path| !path.as_os_str().is_empty())
        else {
            self.forget(history);
            return;
        };
        let read;
        let data = match data {
            Some(data) => data,
            None => {
                if let Ok(bytes) = fs::read(path) {
                    read = bytes;
                    &read
                } else {
                    self.forget(history);
                    return;
                }
            }
        };
        let Ok(parsed) = parse_subtitles(data, path) else {
            self.forget(history);
            return;
        };
        self.known = Some(KnownFile {
            path: abspath(path),
            digest: digest_of(data),
            content: DiskContent::from_document(parsed),
        });
    }

    /// Stops watching, and drops the conflicts.
    pub fn forget(&mut self, history: &mut UndoHistory) {
        self.drop_conflicts(history);
        self.known = None;
    }

    /// Whether `path`, the document's file, holds something bsub has not
    /// seen yet: writing it would lose that.
    pub fn changed_on_disk(&mut self, path: &Path) -> bool {
        let Some(known) = &self.known else {
            return false;
        };
        if known.path != abspath(path) || read_into(path, &mut self.scratch).is_err() {
            return false;
        }
        digest_of(&self.scratch) != known.digest
    }

    /// `path` changed on disk: folds the change in if it is this
    /// document's file. Whether it was.
    pub fn file_changed(
        &mut self,
        path: &Path,
        document: &mut Document,
        history: &mut UndoHistory,
        viewer: Viewer<'_>,
    ) -> bool {
        let ours = self.watches(path);
        if ours {
            self.check(document, history, viewer);
        }
        ours
    }

    /// Folds what the document's file holds now into it, if that is not
    /// what bsub last saw there.
    pub fn check(
        &mut self,
        document: &mut Document,
        history: &mut UndoHistory,
        viewer: Viewer<'_>,
    ) {
        let Some(mut known) = self.known.take() else {
            return;
        };
        self.check_known(&mut known, document, history, viewer);
        self.known = Some(known);
    }

    fn check_known(
        &mut self,
        known: &mut KnownFile,
        document: &mut Document,
        history: &mut UndoHistory,
        viewer: Viewer<'_>,
    ) {
        if read_into(&known.path, &mut self.scratch).is_err() {
            return; // gone, or being replaced: its new self will come
        }
        let digest = digest_of(&self.scratch);
        if digest == known.digest || self.scratch.is_empty() {
            return; // bsub's own save, or a file emptied to be written again
        }
        let theirs = match parse_subtitles(&self.scratch, &known.path) {
            Ok(parsed) => DiskContent::from_document(parsed),
            Err(error) => {
                let name = known.path.file_name().unwrap_or_default();
                self.outbox.push(DiskSyncEvent::Unreadable {
                    name: name.to_string_lossy().into_owned(),
                    error: error.to_string(),
                });
                return;
            }
        };
        self.fold_in(document, history, viewer, &known.content, &theirs);
        known.digest = digest;
        known.content = theirs;
    }

    fn fold_in(
        &mut self,
        document: &mut Document,
        history: &mut UndoHistory,
        mut viewer: Viewer<'_>,
        base: &DiskContent,
        theirs: &DiskContent,
    ) {
        let mid_edit = viewer.edit.as_deref().is_some_and(FieldEdit::is_dirty);
        let local = mid_edit || history.is_modified();
        let ours = DiskContent::of(document);
        let touched: HashSet<usize> = match &viewer.edit {
            Some(edit) if mid_edit => std::iter::once(edit.subtitle_index)
                .chain(edit.target_indices.iter().copied())
                .collect(),
            _ => HashSet::new(),
        };
        let mut result = merge(
            if local { base } else { &ours },
            &ours,
            theirs,
            document.view.as_ref(),
            &touched,
        );
        if let (Some(edit), true) = (viewer.edit.as_deref(), mid_edit) {
            keep_typed_field(&mut result, &ours, edit, &touched, document);
        }
        let MergeResult {
            content,
            mapping,
            kept,
            conflicts,
        } = result;
        let changed = !content.same_as(&ours);
        if !changed && conflicts.is_empty() {
            Self::mark_saved_if_same(document, history, mid_edit, theirs, false);
            return;
        }
        let lines = count_changed_lines(&ours.lines, &content.lines);
        // with conflicts too: they point at the merge's lines
        history.dispatch(document, None, |d| apply(d, content, &mapping, &kept));
        if let Some(edit) = viewer.edit.as_deref_mut() {
            self.follow_field_edit(document, edit, &mapping, &kept, mid_edit);
        }
        Self::mark_saved_if_same(document, history, mid_edit, theirs, !conflicts.is_empty());
        let count = conflicts.len();
        if count > 0 {
            self.set_conflicts(document, history, conflicts);
        }
        self.outbox.push(if local {
            DiskSyncEvent::Merged {
                lines,
                conflicts: count,
                list: count > 0 && viewer.list_may_open && !mid_edit,
            }
        } else {
            DiskSyncEvent::Reloaded { lines }
        });
    }

    /// The document holds exactly what the file does: it is saved.
    fn mark_saved_if_same(
        document: &Document,
        history: &mut UndoHistory,
        mid_edit: bool,
        theirs: &DiskContent,
        conflicts: bool,
    ) {
        if !mid_edit && !conflicts && holds(document, theirs) {
            history.mark_saved();
        }
    }

    /// Keeps the open field edit on its line; one nothing was typed in yet
    /// shows the line as it is now.
    fn follow_field_edit(
        &mut self,
        document: &Document,
        edit: &mut FieldEdit,
        mapping: &std::collections::HashMap<usize, usize>,
        kept: &HashSet<usize>,
        mid_edit: bool,
    ) {
        let subs = &document.subs;
        if subs.is_empty() {
            self.outbox.push(DiskSyncEvent::EditEmptied);
            return;
        }
        let index = edit.subtitle_index;
        edit.subtitle_index = subs.clamp_index(mapping.get(&index).copied().unwrap_or(index));
        let mut targets: Vec<usize> = edit
            .target_indices
            .iter()
            .filter(|index| kept.contains(index))
            .map(|&index| subs.clamp_index(mapping[&index]))
            .collect();
        targets.sort_unstable();
        targets.dedup();
        edit.target_indices = targets;
        if mid_edit {
            return;
        }
        let text = match edit.field.get(subs.line(edit.subtitle_index)) {
            FieldValue::Text(text) => text,
            FieldValue::Number(number) => number.to_string(),
        };
        edit.show(text);
    }

    fn drop_conflicts(&mut self, history: &mut UndoHistory) {
        for tracked in self.conflicts.drain(..) {
            if let Some(anchor) = tracked.anchor {
                history.release_anchor(anchor);
            }
        }
    }

    fn set_conflicts(
        &mut self,
        document: &mut Document,
        history: &mut UndoHistory,
        conflicts: Vec<Conflict>,
    ) {
        self.drop_conflicts(history);
        self.conflicts = conflicts
            .into_iter()
            .map(|conflict| {
                let anchored = match (conflict.index, &conflict.take) {
                    (Some(index), Take::InsertLine(_)) => index.checked_sub(1),
                    (index, _) => index,
                };
                let anchor = anchored.map(|index| history.anchor_line(document, index));
                let line = anchored
                    .and_then(|index| document.subs.lines().get(index))
                    .map(|line| line.id);
                Tracked {
                    conflict,
                    anchor,
                    line,
                }
            })
            .collect();
    }

    /// The conflicts the last merge kept the document's side of, less
    /// those resolved since.
    pub fn conflicts(&self) -> impl ExactSizeIterator<Item = &Conflict> {
        self.conflicts.iter().map(|tracked| &tracked.conflict)
    }

    pub fn conflict_count(&self) -> usize {
        self.conflicts.len()
    }

    /// Where conflict `which` is now.
    pub fn conflict_place(&self, history: &UndoHistory, which: usize) -> Option<Place> {
        let tracked = self.conflicts.get(which)?;
        let after = usize::from(matches!(tracked.conflict.take, Take::InsertLine(_)));
        Some(match (tracked.conflict.index, tracked.anchor) {
            (None, _) => Place::NotOnLine,
            // a line put back at the very start
            (Some(_), None) => Place::At(0),
            (Some(_), Some(anchor)) => history
                .anchor_position(anchor)
                .map_or(Place::Gone, |index| Place::At(index + after)),
        })
    }

    /// The rows of the conflicts list: the line (1-based, `-` for none),
    /// what is in conflict, and the two versions.
    pub fn conflict_rows(&self, history: &UndoHistory) -> Vec<String> {
        let rows: Vec<String> = self
            .conflicts
            .iter()
            .enumerate()
            .map(|(which, tracked)| {
                let at = match self.conflict_place(history, which) {
                    Some(Place::At(index)) => (index + 1).to_string(),
                    _ => "-".to_owned(),
                };
                let conflict = &tracked.conflict;
                format!(
                    "{at:>4}  {}: yours {}  disk {}",
                    conflict.label, conflict.ours, conflict.theirs
                )
            })
            .collect();
        if rows.is_empty() {
            vec![NO_CONFLICTS.to_owned()]
        } else {
            rows
        }
    }

    /// Puts the file's version of conflict `which` into the document, as
    /// one undo step, and drops the conflict.
    pub fn take_conflict(
        &mut self,
        document: &mut Document,
        history: &mut UndoHistory,
        which: usize,
    ) -> Taken {
        let line = match self.conflict_place(history, which) {
            None => return Taken::NoSuchConflict,
            Some(Place::Gone) => return Taken::LineGone,
            Some(Place::At(index)) => Some(index),
            Some(Place::NotOnLine) => None,
        };
        let tracked = &self.conflicts[which];
        let anchored = tracked
            .anchor
            .and_then(|anchor| history.anchor_position(anchor));
        let line_id = anchored
            .and_then(|index| document.subs.lines().get(index))
            .map(|line| line.id);
        if line_id != tracked.line {
            // the anchor landed on another line (or its place is stale):
            // refuse rather than edit a line the conflict is not about
            return Taken::LineGone;
        }
        let tracked = self.conflicts.remove(which);
        history.dispatch(document, None, |d| {
            tracked.conflict.take(d, line);
        });
        if let Some(anchor) = tracked.anchor {
            history.release_anchor(anchor);
        }
        Taken::Took {
            label: tracked.conflict.label,
        }
    }
}

/// Whether `document` holds what `content` does (as
/// [`DiskContent::same_as`] compares), without copying it.
fn holds(document: &Document, content: &DiskContent) -> bool {
    let (live, known) = (document.subs.lines(), &content.lines);
    live.len() == known.len()
        && live
            .iter()
            .zip(known)
            .all(|(a, b)| Arc::ptr_eq(a, b) || **a == **b)
        && document.styles == content.styles
        && document.script_info == content.script_info
        && document.script_info_comments == content.script_info_comments
        && document.extra_sections == content.extra_sections
}

/// What is being typed wins: the field being edited keeps its value on
/// the lines being edited, whatever the file says.
fn keep_typed_field(
    result: &mut MergeResult,
    ours: &DiskContent,
    edit: &FieldEdit,
    touched: &HashSet<usize>,
    document: &Document,
) {
    let mut indices: Vec<usize> = touched.intersection(&result.kept).copied().collect();
    indices.sort_unstable();
    for index in indices {
        let Some(&merged_index) = result.mapping.get(&index) else {
            continue;
        };
        let line = &mut result.content.lines[merged_index];
        let mine = edit.field.get(&ours.lines[index]);
        let disk = edit.field.get(line);
        if disk == mine {
            continue;
        }
        edit.field.set(Arc::make_mut(line), &mine);
        let conflict = field_conflict(
            merged_index,
            &edit.field,
            &FieldValue::Text(edit.buffer.clone()),
            disk,
            document.view.as_ref(),
        );
        result
            .conflicts
            .retain(|other| other.index != conflict.index || other.label != conflict.label);
        result.conflicts.push(conflict);
    }
}

/// Puts the merge into `document`, its cursor and selection on the same
/// lines as before.
fn apply(
    document: &mut Document,
    content: DiskContent,
    mapping: &std::collections::HashMap<usize, usize>,
    kept: &HashSet<usize>,
) {
    let current = document.subs.current_sub();
    let selection = document.subs.selection.take();
    content.apply_to(document);
    let subs = &mut document.subs;
    subs.selection = selection.and_then(|selection| {
        let indices: Vec<usize> = selection
            .ordered_indices()
            .iter()
            .filter(|index| kept.contains(index))
            .map(|index| mapping[index])
            .collect();
        let anchor = mapping.get(&selection.anchor)?;
        let active = mapping.get(&selection.active)?;
        if indices.is_empty() {
            return None;
        }
        Some(Selection::with_indices(
            subs.clamp_index(*anchor),
            subs.clamp_index(*active),
            indices,
        ))
    });
    match current {
        Some(current) if !subs.is_empty() => {
            subs.set_current(Some(mapping.get(&current).copied().unwrap_or(current)));
        }
        _ => subs.set_current((!subs.is_empty()).then_some(0)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ass::DumpOptions;
    use crate::document::SubtitleLine;
    use crate::includes::IncludeCache;
    use crate::subtitle_files::{load_subtitles, save_subtitles};
    use crate::test_support::TempDir;

    struct Machine {
        _dir: TempDir,
        path: PathBuf,
        document: Document,
        history: UndoHistory,
        sync: DiskSync,
    }

    /// A six-line document saved to `subs.ass`, so the sync knows the file.
    fn opened() -> Machine {
        let dir = TempDir::new();
        let path = dir.path().join("subs.ass");
        let mut document = Document::new();
        document.subs.set_lines((0..6).map(|i| SubtitleLine {
            text: format!("line {i}"),
            start_time_ms: i * 3000,
            end_time_ms: i * 3000 + 2000,
            ..SubtitleLine::default()
        }));
        document.source_path = Some(path.clone());
        save(&document, &path);
        let document = load_subtitles(&path).expect("loads");
        let mut history = UndoHistory::new();
        let sync = DiskSync::open(&document, &mut history);
        Machine {
            _dir: dir,
            path,
            document,
            history,
            sync,
        }
    }

    fn save(document: &Document, path: &Path) -> String {
        save_subtitles(
            document,
            path,
            &mut IncludeCache::new(),
            DumpOptions::default(),
        )
        .expect("saves")
    }

    fn set_text(index: usize, text: &str) -> impl FnOnce(&mut Document) + '_ {
        move |d| d.subs.line_mut(index).text = text.to_owned()
    }

    impl Machine {
        /// Another program changes the file.
        fn write_elsewhere(&self, change: impl FnOnce(&mut Document)) {
            let mut document = load_subtitles(&self.path).expect("loads");
            change(&mut document);
            save(&document, &self.path);
        }

        /// An edit made here, one undo step, not saved.
        fn edit(&mut self, change: impl FnOnce(&mut Document)) {
            self.history.dispatch(&mut self.document, None, change);
        }

        fn check(&mut self) {
            self.check_with(Viewer::background());
        }

        fn check_with(&mut self, viewer: Viewer<'_>) {
            self.sync
                .check(&mut self.document, &mut self.history, viewer);
        }

        /// `:w`.
        fn write(&mut self) -> bool {
            if self.sync.changed_on_disk(&self.path) {
                return false;
            }
            self.force_write();
            true
        }

        fn force_write(&mut self) {
            let text = save(&self.document, &self.path);
            self.history.mark_saved();
            self.sync
                .remember(&self.document, &mut self.history, Some(text.as_bytes()));
        }

        fn texts(&self) -> Vec<&str> {
            self.document.subs.iter().map(|l| l.text.as_str()).collect()
        }

        fn messages(&mut self) -> Vec<String> {
            let out = self
                .sync
                .outbox
                .as_slice()
                .iter()
                .filter_map(DiskSyncEvent::message)
                .collect();
            self.sync.outbox.clear();
            out
        }
    }

    #[test]
    fn unmodified_document_reloads_as_one_undo_step() {
        let mut m = opened();
        m.document.subs.set_current(Some(3));
        m.write_elsewhere(set_text(2, "from disk"));
        m.check();
        assert_eq!(m.texts()[2], "from disk");
        assert!(!m.history.is_modified());
        assert_eq!(m.document.subs.current_sub(), Some(3));
        assert_eq!(m.messages(), ["Reloaded from disk: 1 line changed"]);
        assert!(m.history.undo(&mut m.document));
        assert_eq!(m.texts()[2], "line 2");
        assert!(m.history.is_modified());
        assert!(!m.history.undo(&mut m.document));
    }

    #[test]
    fn reload_refreshes_an_open_edit_nothing_was_typed_in() {
        let mut m = opened();
        let mut edit = FieldEdit {
            field: EditField::Text(String::new()),
            subtitle_index: 1,
            target_indices: vec![],
            buffer: "line 1".into(),
            original_buffer: "line 1".into(),
            cursor: 99,
        };
        m.write_elsewhere(set_text(1, "new"));
        m.check_with(Viewer {
            edit: Some(&mut edit),
            list_may_open: true,
        });
        assert_eq!(
            (edit.buffer.as_str(), edit.original_buffer.as_str()),
            ("new", "new")
        );
        assert_eq!((edit.subtitle_index, edit.cursor), (1, 3));
    }

    #[test]
    fn own_save_is_not_a_change() {
        let mut m = opened();
        m.edit(set_text(0, "mine"));
        assert!(m.write());
        let version = m.history.content_version();
        m.sync.file_changed(
            &m.path.clone(),
            &mut m.document,
            &mut m.history,
            Viewer::background(),
        );
        assert_eq!(m.history.content_version(), version);
        assert!(!m.history.is_modified());
        assert!(m.messages().is_empty());
    }

    #[test]
    fn merge_takes_disk_lines_and_keeps_local_ones() {
        let mut m = opened();
        m.edit(set_text(1, "mine"));
        m.write_elsewhere(set_text(4, "theirs"));
        m.check();
        assert_eq!(
            m.texts(),
            ["line 0", "mine", "line 2", "line 3", "theirs", "line 5"]
        );
        assert!(m.history.is_modified());
        assert_eq!(m.messages(), ["Merged from disk: 1 line changed"]);
        assert!(m.history.undo(&mut m.document));
        assert_eq!((m.texts()[4], m.texts()[1]), ("line 4", "mine"));
    }

    #[test]
    fn merge_takes_different_fields_of_one_line() {
        let mut m = opened();
        m.edit(|d| d.subs.line_mut(2).actor = "Mako".into());
        m.write_elsewhere(|d| {
            d.subs.line_mut(2).text = "theirs".into();
            d.subs.line_mut(2).end_time_ms = 27000;
        });
        m.check();
        let line = m.document.subs.line(2);
        assert_eq!(
            (line.actor.as_str(), line.text.as_str(), line.end_time_ms),
            ("Mako", "theirs", 27000)
        );
        assert_eq!(m.sync.conflict_count(), 0);
    }

    #[test]
    fn conflict_keeps_yours_and_lists_it() {
        let mut m = opened();
        m.edit(set_text(3, "mine"));
        m.write_elsewhere(set_text(3, "theirs"));
        m.check_with(Viewer {
            edit: None,
            list_may_open: true,
        });
        assert_eq!(m.texts()[3], "mine");
        assert_eq!(
            m.messages(),
            ["Merged from disk: 0 lines, 1 conflict (kept yours)"]
        );
        assert_eq!(
            m.sync.conflict_rows(&m.history),
            ["   4  text: yours mine  disk theirs"]
        );
        assert_eq!(m.sync.conflict_place(&m.history, 0), Some(Place::At(3)));
        assert_eq!(
            m.sync.take_conflict(&mut m.document, &mut m.history, 0),
            Taken::Took {
                label: "text".into()
            }
        );
        assert_eq!(m.texts()[3], "theirs");
        assert_eq!(m.sync.conflict_count(), 0);
        assert!(m.history.undo(&mut m.document));
        assert_eq!(m.texts()[3], "mine");
    }

    #[test]
    fn no_conflicts_lists_a_placeholder() {
        let m = opened();
        assert_eq!(m.sync.conflict_rows(&m.history), ["no conflicts"]);
    }

    #[test]
    fn merge_follows_lines_inserted_and_deleted_on_disk() {
        let mut m = opened();
        m.edit(set_text(0, "mine"));
        m.document.subs.set_current(Some(5));
        m.write_elsewhere(|d| {
            d.subs.remove(3);
            d.subs.insert(
                1,
                SubtitleLine {
                    text: "new".into(),
                    start_time_ms: 5000,
                    end_time_ms: 6000,
                    ..SubtitleLine::default()
                },
            );
        });
        m.check();
        assert_eq!(
            m.texts(),
            ["mine", "new", "line 1", "line 2", "line 4", "line 5"]
        );
        assert_eq!(m.document.subs.current_sub(), Some(5));
        assert_eq!(m.sync.conflict_count(), 0);
    }

    #[test]
    fn deleting_a_line_changed_here_is_a_conflict_that_follows_the_line() {
        let mut m = opened();
        m.edit(set_text(2, "mine"));
        m.write_elsewhere(|d| {
            d.subs.remove(2);
        });
        m.check();
        assert_eq!(m.texts()[2], "mine");
        let conflict = m.sync.conflicts().next().expect("one conflict");
        assert_eq!(
            (conflict.ours.as_str(), conflict.theirs.as_str()),
            ("mine", "(deleted)")
        );
        assert_eq!(m.sync.conflict_place(&m.history, 0), Some(Place::At(2)));
        // a line inserted above moves the conflict's line down
        m.edit(|d| d.subs.insert(0, SubtitleLine::with_text("above")));
        assert_eq!(m.sync.conflict_place(&m.history, 0), Some(Place::At(3)));
        // deleting its line leaves the conflict nowhere to be taken
        m.edit(|d| d.subs.delete_indices([3]));
        assert_eq!(m.sync.conflict_place(&m.history, 0), Some(Place::Gone));
        assert_eq!(
            m.sync.take_conflict(&mut m.document, &mut m.history, 0),
            Taken::LineGone
        );
        assert_eq!(m.sync.conflict_count(), 1);
    }

    #[test]
    fn a_conflict_line_is_followed_through_a_step_with_distant_edits() {
        let mut m = opened();
        m.edit(set_text(3, "mine"));
        m.write_elsewhere(set_text(3, "theirs"));
        m.check();
        // one step deleting a line on each side of the conflict's line
        m.edit(|d| d.subs.delete_indices([1, 5]));
        assert_eq!(m.sync.conflict_place(&m.history, 0), Some(Place::At(2)));
        assert!(m.history.undo(&mut m.document));
        assert_eq!(m.sync.conflict_place(&m.history, 0), Some(Place::At(3)));
        assert!(m.history.redo(&mut m.document));
        assert_eq!(m.sync.conflict_place(&m.history, 0), Some(Place::At(2)));
        m.sync.take_conflict(&mut m.document, &mut m.history, 0);
        assert_eq!(m.texts(), ["line 0", "line 2", "theirs", "line 4"]);
    }

    #[test]
    fn a_take_refuses_a_line_that_is_not_the_conflicts() {
        let mut m = opened();
        m.edit(set_text(3, "mine"));
        m.write_elsewhere(set_text(3, "theirs"));
        m.check();
        // a structural edit outside any dispatch: the anchor's place is
        // stale until the history catches up, and points at line 4 now
        m.document.subs.remove(0);
        assert_eq!(m.sync.conflict_place(&m.history, 0), Some(Place::At(3)));
        assert_eq!(
            m.sync.take_conflict(&mut m.document, &mut m.history, 0),
            Taken::LineGone
        );
        assert_eq!(m.texts(), ["line 1", "line 2", "mine", "line 4", "line 5"]);
    }

    #[test]
    fn a_line_put_back_goes_after_the_line_it_followed() {
        let mut m = opened();
        m.edit(|d| d.subs.delete_indices([3]));
        m.write_elsewhere(set_text(3, "theirs"));
        m.check();
        assert_eq!(m.sync.conflict_place(&m.history, 0), Some(Place::At(3)));
        m.edit(|d| d.subs.insert(0, SubtitleLine::with_text("above")));
        assert_eq!(m.sync.conflict_place(&m.history, 0), Some(Place::At(4)));
        m.sync.take_conflict(&mut m.document, &mut m.history, 0);
        assert_eq!(
            m.texts(),
            [
                "above", "line 0", "line 1", "line 2", "theirs", "line 4", "line 5"
            ]
        );
    }

    #[test]
    fn a_line_put_back_after_a_deleted_line_cannot_be() {
        let mut m = opened();
        m.edit(|d| d.subs.delete_indices([3]));
        m.write_elsewhere(set_text(3, "theirs"));
        m.check();
        m.edit(|d| d.subs.delete_indices([2]));
        assert_eq!(m.sync.conflict_place(&m.history, 0), Some(Place::Gone));
        assert_eq!(
            m.sync.take_conflict(&mut m.document, &mut m.history, 0),
            Taken::LineGone
        );
    }

    #[test]
    fn line_being_typed_in_keeps_what_is_typed() {
        let mut m = opened();
        let mut edit = FieldEdit {
            field: EditField::Text(String::new()),
            subtitle_index: 2,
            target_indices: vec![],
            buffer: "line 2 typed".into(),
            original_buffer: "line 2".into(),
            cursor: 12,
        };
        m.write_elsewhere(|d| {
            d.subs.line_mut(2).text = "theirs".into();
            d.subs.line_mut(4).text = "also theirs".into();
        });
        m.check_with(Viewer {
            edit: Some(&mut edit),
            list_may_open: false,
        });
        assert_eq!(edit.buffer, "line 2 typed");
        assert_eq!((m.texts()[2], m.texts()[4]), ("line 2", "also theirs"));
        let conflict = m.sync.conflicts().next().expect("a conflict");
        assert_eq!(
            (
                conflict.label.as_str(),
                conflict.ours.as_str(),
                conflict.theirs.as_str()
            ),
            ("text", "line 2 typed", "theirs")
        );
        let messages = m.messages();
        assert!(
            messages[0].ends_with("; :conflicts lists them"),
            "{messages:?}"
        );
    }

    #[test]
    fn write_refuses_over_an_unseen_change() {
        let mut m = opened();
        m.edit(set_text(0, "mine"));
        m.write_elsewhere(set_text(5, "theirs"));
        assert!(!m.write());
        assert!(m.history.is_modified());
        assert_eq!(
            load_subtitles(&m.path).expect("loads").subs.line(5).text,
            "theirs"
        );
        m.force_write();
        assert!(!m.history.is_modified());
        let saved = load_subtitles(&m.path).expect("loads");
        assert_eq!(
            (
                saved.subs.line(0).text.as_str(),
                saved.subs.line(5).text.as_str()
            ),
            ("mine", "line 5")
        );
        assert!(m.write());
    }

    #[test]
    fn write_after_the_change_is_folded_in() {
        let mut m = opened();
        m.edit(set_text(0, "mine"));
        m.write_elsewhere(set_text(5, "theirs"));
        m.check();
        assert!(m.write());
        let saved = load_subtitles(&m.path).expect("loads");
        let texts: Vec<&str> = saved.subs.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(
            texts,
            ["mine", "line 1", "line 2", "line 3", "line 4", "theirs"]
        );
    }

    #[test]
    fn merge_that_leaves_the_file_is_saved() {
        let mut m = opened();
        m.edit(set_text(0, "same"));
        m.write_elsewhere(set_text(0, "same"));
        m.check();
        assert!(!m.history.is_modified());
    }

    #[test]
    fn unreadable_disk_content_is_not_merged() {
        for data in [&b"\xff\xfe\x00 not utf-8"[..], b""] {
            let mut m = opened();
            let whole = fs::read(&m.path).expect("reads");
            fs::write(&m.path, data).expect("writes");
            m.check();
            assert_eq!(m.texts()[0], "line 0");
            let messages = m.messages();
            if data.is_empty() {
                assert!(messages.is_empty());
            } else {
                assert!(
                    messages[0].starts_with("Cannot read subs.ass"),
                    "{messages:?}"
                );
            }
            fs::write(&m.path, whole).expect("writes");
            m.write_elsewhere(set_text(0, "complete"));
            m.check();
            assert_eq!(m.texts()[0], "complete");
        }
    }

    #[test]
    fn watches_follow_the_path_and_forgetting() {
        let mut m = opened();
        let first = m.path.clone();
        assert_eq!(m.sync.watched_path(), Some(abspath(&first).as_path()));
        assert_eq!(watched_paths([&m.sync, &m.sync]), [abspath(&first)]);
        assert!(
            m.sync
                .watches(&first.parent().unwrap().join(".").join("subs.ass"))
        );
        // saved as another file: the sync follows
        let second = first.with_file_name("second.ass");
        m.document.source_path = Some(second.clone());
        let text = save(&m.document, &second);
        m.sync
            .remember(&m.document, &mut m.history, Some(text.as_bytes()));
        assert!(!m.sync.watches(&first));
        m.write_elsewhere(set_text(0, "not mine"));
        assert!(!m.sync.file_changed(
            &first,
            &mut m.document,
            &mut m.history,
            Viewer::background()
        ));
        assert_eq!(m.texts()[0], "line 0");
        let mut other = load_subtitles(&second).expect("loads");
        other.subs.line_mut(0).text = "second's".into();
        save(&other, &second);
        assert!(m.sync.file_changed(
            &second,
            &mut m.document,
            &mut m.history,
            Viewer::background()
        ));
        assert_eq!(m.texts()[0], "second's");
        m.sync.forget(&mut m.history);
        assert_eq!(m.sync.watched_path(), None);
    }

    #[test]
    fn a_document_without_a_file_is_not_watched() {
        let mut history = UndoHistory::new();
        let sync = DiskSync::open(&Document::new(), &mut history);
        assert_eq!(sync.watched_path(), None);
    }

    #[test]
    fn events_read_as_python_words_them() {
        let merged = |lines, conflicts, list| DiskSyncEvent::Merged {
            lines,
            conflicts,
            list,
        };
        assert_eq!(
            merged(2, 0, false).message().unwrap(),
            "Merged from disk: 2 lines changed"
        );
        assert_eq!(
            merged(1, 2, true).message().unwrap(),
            "Merged from disk: 1 line, 2 conflicts (kept yours)"
        );
        assert_eq!(DiskSyncEvent::EditEmptied.message(), None);
    }
}
