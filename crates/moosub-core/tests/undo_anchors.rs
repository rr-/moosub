//! Anchors (the lines the history follows for `disk_sync`'s conflicts)
//! through commands, undo, redo and disk merges, checked by the text of
//! the line each anchor lands on.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use moosub_core::ass::DumpOptions;
use moosub_core::disk_sync::{DiskSync, Place, Taken, Viewer};
use moosub_core::document::{Document, SubtitleLine};
use moosub_core::includes::IncludeCache;
use moosub_core::subtitle_files::{load_subtitles, save_subtitles};
use moosub_core::undo::{AnchorId, UndoHistory};

fn document(count: usize) -> Document {
    let mut document = Document::new();
    document
        .subs
        .set_lines((0..count).map(|i| SubtitleLine::with_text(&format!("line {i}"))));
    document
}

fn anchor(history: &mut UndoHistory, document: &mut Document, index: usize) -> AnchorId {
    history.anchor_line(document, index)
}

/// An anchor on every line of `document`.
fn anchor_all(history: &mut UndoHistory, document: &mut Document) -> Vec<AnchorId> {
    (0..document.subs.lines().len())
        .map(|index| anchor(history, document, index))
        .collect()
}

/// The text each anchor lands on, `None` for one whose line is gone.
fn landed<'d>(
    history: &UndoHistory,
    document: &'d Document,
    anchors: &[AnchorId],
) -> Vec<Option<&'d str>> {
    anchors
        .iter()
        .map(|&id| {
            history
                .anchor_position(id)
                .map(|index| document.subs.line(index).text.as_str())
        })
        .collect()
}

/// `line {i}` for each `i`, `None` where `gone` holds.
fn expected(count: usize, gone: &[usize]) -> Vec<Option<String>> {
    (0..count)
        .map(|i| (!gone.contains(&i)).then(|| format!("line {i}")))
        .collect()
}

fn owned(texts: Vec<Option<&str>>) -> Vec<Option<String>> {
    texts.into_iter().map(|t| t.map(str::to_owned)).collect()
}

#[test]
fn every_anchor_follows_its_line_through_a_two_hunk_delete() {
    let (mut history, mut document) = (UndoHistory::new(), document(20));
    let anchors = anchor_all(&mut history, &mut document);
    history.dispatch(&mut document, None, |d| d.subs.delete_indices([2, 16]));
    let after_delete = expected(20, &[2, 16]);
    assert_eq!(owned(landed(&history, &document, &anchors)), after_delete);
    // a deleted line stays gone when the undo brings it back
    history.undo(&mut document);
    assert_eq!(owned(landed(&history, &document, &anchors)), after_delete);
    history.redo(&mut document);
    assert_eq!(owned(landed(&history, &document, &anchors)), after_delete);
}

#[test]
fn every_anchor_follows_its_line_through_a_two_hunk_insert() {
    let (mut history, mut document) = (UndoHistory::new(), document(20));
    let anchors = anchor_all(&mut history, &mut document);
    history.dispatch(&mut document, None, |d| {
        d.subs.insert(15, SubtitleLine::with_text("b"));
        d.subs.insert(3, SubtitleLine::with_text("a"));
    });
    let all = expected(20, &[]);
    assert_eq!(owned(landed(&history, &document, &anchors)), all);
    history.undo(&mut document);
    assert_eq!(owned(landed(&history, &document, &anchors)), all);
    history.redo(&mut document);
    assert_eq!(owned(landed(&history, &document, &anchors)), all);
}

#[test]
fn anchors_follow_a_line_moved_down() {
    let (mut history, mut document) = (UndoHistory::new(), document(10));
    let anchors = anchor_all(&mut history, &mut document);
    history.dispatch(&mut document, None, |d| {
        d.subs.move_indices([5], 1);
    });
    assert_eq!(document.subs.line(6).text, "line 5");
    let all = expected(10, &[]);
    assert_eq!(owned(landed(&history, &document, &anchors)), all);
    assert_eq!(history.anchor_position(anchors[5]), Some(6));
    history.undo(&mut document);
    assert_eq!(owned(landed(&history, &document, &anchors)), all);
    assert_eq!(history.anchor_position(anchors[5]), Some(5));
    history.redo(&mut document);
    assert_eq!(owned(landed(&history, &document, &anchors)), all);
}

#[test]
fn anchors_follow_two_distant_lines_swapped() {
    let (mut history, mut document) = (UndoHistory::new(), document(20));
    let anchors = anchor_all(&mut history, &mut document);
    history.dispatch(&mut document, None, |d| {
        let mut lines = d.subs.lines().to_vec();
        lines.swap(5, 15);
        d.subs.set_shared(lines);
    });
    let all = expected(20, &[]);
    assert_eq!(owned(landed(&history, &document, &anchors)), all);
    assert_eq!(history.anchor_position(anchors[5]), Some(15));
    history.undo(&mut document);
    assert_eq!(owned(landed(&history, &document, &anchors)), all);
    history.redo(&mut document);
    assert_eq!(owned(landed(&history, &document, &anchors)), all);
}

#[test]
fn anchors_follow_their_lines_past_a_long_move() {
    // moving line 10 to 9000 shifts every line between them up by one
    let (mut history, mut document) = (UndoHistory::new(), document(10_000));
    let (between, after) = (
        anchor(&mut history, &mut document, 5000),
        anchor(&mut history, &mut document, 9500),
    );
    history.dispatch(&mut document, None, |d| {
        let moved = d.subs.remove(10);
        d.subs.insert(9000, SubtitleLine::clone(&moved));
    });
    assert_eq!(history.anchor_position(between), Some(4999));
    assert_eq!(history.anchor_position(after), Some(9500));
    history.undo(&mut document);
    assert_eq!(history.anchor_position(between), Some(5000));
}

#[test]
fn an_edited_line_keeps_its_anchor_and_is_followed_after() {
    let (mut history, mut document) = (UndoHistory::new(), document(10));
    let edited = anchor(&mut history, &mut document, 5);
    history.dispatch(&mut document, None, |d| {
        "edited".clone_into(&mut d.subs.line_mut(5).text);
    });
    assert_eq!(history.anchor_position(edited), Some(5));
    history.dispatch(&mut document, None, |d| {
        d.subs.move_indices([5], 1);
    });
    assert_eq!(history.anchor_position(edited), Some(6));
    assert_eq!(document.subs.line(6).text, "edited");
}

#[test]
fn a_line_replaced_by_a_moved_one_is_gone() {
    // line 3 deleted, line 4 moved up into its place: same count
    let (mut history, mut document) = (UndoHistory::new(), document(6));
    let anchors = anchor_all(&mut history, &mut document);
    history.dispatch(&mut document, None, |d| {
        let mut lines = d.subs.lines().to_vec();
        lines.remove(3);
        lines.push(Arc::new(SubtitleLine::with_text("new")));
        d.subs.set_shared(lines);
    });
    assert_eq!(
        owned(landed(&history, &document, &anchors)),
        expected(6, &[3])
    );
}

/// `count` lines a second apart, timed as a real file's would be.
fn timed_document(count: usize) -> Document {
    let mut document = Document::new();
    document.subs.set_lines((0..count).map(|i| {
        let start = i64::try_from(i).expect("small") * 1000;
        SubtitleLine {
            text: format!("line {i}"),
            start_time_ms: start,
            end_time_ms: start + 1000,
            ..SubtitleLine::default()
        }
    }));
    document
}

#[test]
fn a_line_removed_and_another_inserted_in_its_place_is_gone() {
    let (mut history, mut document) = (UndoHistory::new(), timed_document(6));
    let anchors = anchor_all(&mut history, &mut document);
    history.dispatch(&mut document, None, |d| {
        d.subs.remove(2);
        d.subs.insert(2, SubtitleLine::with_text("new"));
    });
    assert_eq!(
        owned(landed(&history, &document, &anchors)),
        expected(6, &[2])
    );
}

#[test]
fn a_line_split_with_its_neighbour_is_gone() {
    // a karaoke split of lines 1..=2 into syllables: neither line survives,
    // and the anchor on 2 must not land on a syllable of line 1
    let (mut history, mut document) = (UndoHistory::new(), timed_document(5));
    let anchors = anchor_all(&mut history, &mut document);
    history.dispatch(&mut document, None, |d| {
        let syllable = |text: &str, start: i64, end: i64| SubtitleLine {
            text: text.to_owned(),
            start_time_ms: start,
            end_time_ms: end,
            ..SubtitleLine::default()
        };
        let syllables = [
            syllable("syl1 of line 1", 1000, 1500),
            syllable("syl2 of line 1", 1500, 2000),
            syllable("syl1 of line 2", 2000, 2500),
            syllable("syl2 of line 2", 2500, 3000),
        ];
        d.subs.splice(1..3, syllables.map(Arc::new));
    });
    assert_eq!(
        owned(landed(&history, &document, &anchors)),
        vec![
            Some("line 0".to_owned()),
            None,
            None,
            Some("line 3".to_owned()),
            Some("line 4".to_owned()),
        ]
    );
}

#[test]
fn a_retimed_line_keeps_its_anchor() {
    let (mut history, mut document) = (UndoHistory::new(), timed_document(5));
    let retimed = anchor(&mut history, &mut document, 2);
    history.dispatch(&mut document, None, |d| {
        let line = d.subs.line_mut(2);
        line.start_time_ms += 100;
        line.end_time_ms += 100;
    });
    assert_eq!(history.anchor_position(retimed), Some(2));
}

fn timed(text: &str, start_ms: i64, end_ms: i64) -> SubtitleLine {
    SubtitleLine {
        text: text.to_owned(),
        start_time_ms: start_ms,
        end_time_ms: end_ms,
        ..SubtitleLine::default()
    }
}

/// `remove(1); insert(1, new)` in one command, on documents full of
/// coincident lines: the new line shares the text or the timing of the
/// one it replaces (or all of it), and is still another line, as Python's
/// `is` sees it.
#[test]
fn a_coincident_line_put_in_the_place_of_another_is_gone() {
    let cases: [(&str, Vec<SubtitleLine>, SubtitleLine); 5] = [
        (
            "untimed lines",
            ["a", "b", "c"].map(SubtitleLine::with_text).into(),
            SubtitleLine::with_text("new"),
        ),
        (
            "empty placeholders",
            vec![
                timed("", 0, 1000),
                timed("", 2000, 3000),
                timed("", 4000, 5000),
            ],
            timed("", 6000, 7000),
        ),
        (
            "a stacked sign",
            vec![
                timed("top", 0, 1000),
                timed("bottom", 0, 1000),
                timed("x", 2000, 3000),
            ],
            timed("other sign", 0, 1000),
        ),
        (
            "repeated interjections",
            vec![
                timed("Huh?", 0, 1000),
                timed("Huh?", 3000, 4000),
                timed("x", 5000, 6000),
            ],
            timed("Huh?", 7000, 8000),
        ),
        (
            "an identical line",
            vec![
                timed("a", 0, 1000),
                timed("b", 2000, 3000),
                timed("c", 4000, 5000),
            ],
            timed("b", 2000, 3000),
        ),
    ];
    for (name, lines, new) in cases {
        let mut document = Document::new();
        document.subs.set_lines(lines);
        let mut history = UndoHistory::new();
        let anchors = anchor_all(&mut history, &mut document);
        history.dispatch(&mut document, None, |d| {
            d.subs.remove(1);
            d.subs.insert(1, new);
        });
        let places: Vec<_> = anchors
            .iter()
            .map(|&id| history.anchor_position(id))
            .collect();
        assert_eq!(places, [Some(0), None, Some(2)], "{name}");
    }
}

#[test]
fn a_line_edited_in_text_and_timing_keeps_its_anchor() {
    let (mut history, mut document) = (UndoHistory::new(), timed_document(5));
    let anchors = anchor_all(&mut history, &mut document);
    history.dispatch(&mut document, None, |d| {
        d.subs.remove(1);
        let line = d.subs.line_mut(1);
        "retexted".clone_into(&mut line.text);
        line.start_time_ms += 100;
        line.end_time_ms += 100;
    });
    assert_eq!(
        owned(landed(&history, &document, &anchors)),
        [
            Some("line 0"),
            None,
            Some("retexted"),
            Some("line 3"),
            Some("line 4")
        ]
        .map(|t| t.map(str::to_owned))
    );
}

#[test]
fn a_line_moved_and_edited_in_one_command_keeps_its_anchor() {
    let (mut history, mut document) = (UndoHistory::new(), timed_document(6));
    let moved = anchor(&mut history, &mut document, 4);
    history.dispatch(&mut document, None, |d| {
        // the mirror shares the line, so this copies it: an edit
        let mut line = Arc::unwrap_or_clone(d.subs.remove(4));
        "moved".clone_into(&mut line.text);
        d.subs.insert(0, line);
    });
    assert_eq!(history.anchor_position(moved), Some(0));
    assert_eq!(document.subs.line(0).text, "moved");
}

#[test]
fn a_duplicate_does_not_take_the_anchor_of_its_original() {
    let (mut history, mut document) = (UndoHistory::new(), timed_document(5));
    let original = anchor(&mut history, &mut document, 2);
    history.dispatch(&mut document, None, |d| {
        let copy = d.subs.line(2).duplicate();
        d.subs.remove(2);
        d.subs.insert(2, copy);
    });
    assert_eq!(history.anchor_position(original), None);

    let (mut history, mut document) = (UndoHistory::new(), timed_document(5));
    let original = anchor(&mut history, &mut document, 2);
    history.dispatch(&mut document, None, |d| {
        let copy = d.subs.line(2).duplicate();
        d.subs.insert(2, copy);
        "edited".clone_into(&mut d.subs.line_mut(3).text);
    });
    assert_eq!(history.anchor_position(original), Some(3));
    assert_eq!(document.subs.line(3).text, "edited");
}

/// A temp dir under cargo's per-target scratch dir, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("anchors-{name}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("makes a temp dir");
        Self(path)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn save(document: &Document, path: &Path) {
    save_subtitles(
        document,
        path,
        &mut IncludeCache::new(),
        DumpOptions::default(),
    )
    .expect("saves");
}

/// A six-line document saved to a file the sync knows, with a conflict
/// on line `at` (edited here and on disk).
struct Synced {
    _dir: Dir,
    path: PathBuf,
    document: Document,
    history: UndoHistory,
    sync: DiskSync,
}

impl Synced {
    fn with_conflict(name: &str, at: usize) -> Self {
        let dir = Dir::new(name);
        let path = dir.0.join("subs.ass");
        let mut document = Document::new();
        document.subs.set_lines((0..6).map(|i| SubtitleLine {
            text: format!("line {i}"),
            start_time_ms: i * 3000,
            end_time_ms: i * 3000 + 2000,
            ..SubtitleLine::default()
        }));
        save(&document, &path);
        let document = load_subtitles(&path).expect("loads");
        let mut history = UndoHistory::new();
        let sync = DiskSync::open(&document, &mut history);
        let mut synced = Self {
            _dir: dir,
            path,
            document,
            history,
            sync,
        };
        synced.edit(|d| "mine".clone_into(&mut d.subs.line_mut(at).text));
        synced.write_elsewhere(|d| "theirs".clone_into(&mut d.subs.line_mut(at).text));
        synced.check();
        assert_eq!(synced.sync.conflict_count(), 1);
        assert_eq!(synced.place(), Some(Place::At(at)));
        synced
    }

    fn edit(&mut self, change: impl FnOnce(&mut Document)) {
        self.history.dispatch(&mut self.document, None, change);
    }

    fn write_elsewhere(&self, change: impl FnOnce(&mut Document)) {
        let mut document = load_subtitles(&self.path).expect("loads");
        change(&mut document);
        save(&document, &self.path);
    }

    fn check(&mut self) {
        self.sync
            .check(&mut self.document, &mut self.history, Viewer::background());
    }

    fn place(&self) -> Option<Place> {
        self.sync.conflict_place(&self.history, 0)
    }

    fn texts(&self) -> Vec<&str> {
        self.document.subs.iter().map(|l| l.text.as_str()).collect()
    }
}

#[test]
fn a_conflict_just_before_a_later_hunk_follows_its_line() {
    let mut synced = Synced::with_conflict("before-hunk", 4);
    synced.edit(|d| d.subs.delete_indices([1, 5]));
    assert_eq!(synced.place(), Some(Place::At(3)));
    synced.history.undo(&mut synced.document);
    assert_eq!(synced.place(), Some(Place::At(4)));
    synced.history.redo(&mut synced.document);
    assert_eq!(synced.place(), Some(Place::At(3)));
    let taken = synced
        .sync
        .take_conflict(&mut synced.document, &mut synced.history, 0);
    assert!(matches!(taken, Taken::Took { .. }));
    assert_eq!(synced.texts(), ["line 0", "line 2", "line 3", "theirs"]);
}

#[test]
fn a_conflict_follows_its_line_moved_down() {
    let mut synced = Synced::with_conflict("moved", 2);
    synced.edit(|d| {
        d.subs.move_indices([2], 1);
    });
    assert_eq!(synced.place(), Some(Place::At(3)));
    synced
        .sync
        .take_conflict(&mut synced.document, &mut synced.history, 0);
    assert_eq!(
        synced.texts(),
        ["line 0", "line 1", "line 3", "theirs", "line 4", "line 5"]
    );
}

#[test]
fn a_conflict_follows_its_line_through_a_later_disk_merge() {
    let mut synced = Synced::with_conflict("merged", 4);
    // the file loses a line on each side of the conflict's: a clean merge
    synced.write_elsewhere(|d| d.subs.delete_indices([1, 5]));
    synced.check();
    assert_eq!(synced.texts(), ["line 0", "line 2", "line 3", "mine"]);
    assert_eq!(synced.sync.conflict_count(), 1);
    assert_eq!(synced.place(), Some(Place::At(3)));
}
