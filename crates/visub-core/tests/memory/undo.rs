//! Memory budgets for the undo history (round "undo-sync").
//!
//! A step holds only the lines an edit changed; the history's mirror of
//! the document is built once. Each budget sits a little above the number
//! measured when it was written (noted beside it).

mod common;

use visub_core::document::{Document, SubsNamespace, SubtitleLine};
use visub_core::undo::UndoHistory;

install!();

const LINES: usize = 10_000;

fn sample_line(index: usize) -> SubtitleLine {
    let mut line =
        SubtitleLine::with_text(&format!("{index:05} the quick brown fox jumps over it"));
    if index.is_multiple_of(5) {
        "Narrator".clone_into(&mut line.actor);
    }
    line.start_time_ms = i64::try_from(index).unwrap() * 3000;
    line.end_time_ms = line.start_time_ms + 2500;
    line
}

/// A 10k-line document whose history has seen one command already (the
/// first builds the mirror) and holds one step.
fn warmed() -> (Document, UndoHistory) {
    let mut document = Document::new();
    document.subs = SubsNamespace::new((0..LINES).map(sample_line).collect());
    let mut history = UndoHistory::new();
    history.dispatch(&mut document, None, |d| {
        "warm".clone_into(&mut d.subs.line_mut(0).text);
    });
    (document, history)
}

#[test]
fn a_one_line_edit_retains_about_one_line() {
    let (mut document, mut history) = warmed();
    let ((), usage) = common::measure(|| {
        history.dispatch(&mut document, None, |d| {
            d.subs.line_mut(5000).text = "x".repeat(39);
        });
    });
    eprintln!("one-line edit, retained per step: {usage:?}");
    // lines are shared: editing the line copies it (`Arc::make_mut`, the
    // mirror holds the old one), and the old one moves from the mirror
    // into the step as a pointer; plus the hunk and the stack entry.
    // measured 415 B retained in 6 allocations (391 in 7 as values)
    assert!(usage.retained <= 450, "{usage:?}");
    assert!(usage.allocations <= 9, "{usage:?}");
}

#[test]
fn a_command_that_changes_nothing_allocates_nothing() {
    let (mut document, mut history) = warmed();
    let ((), usage) = common::measure(|| {
        history.dispatch(&mut document, None, |d| {
            let _ = d.subs.line(5000).start_time_ms;
        });
    });
    eprintln!("no-op command: {usage:?}");
    assert_eq!(usage.allocations, 0, "{usage:?}");
}

#[test]
fn undo_and_redo_allocate_for_the_changed_lines_only() {
    let (mut document, mut history) = warmed();
    history.dispatch(&mut document, None, |d| {
        d.subs.line_mut(5000).text = "x".repeat(39);
    });
    let ((), cycle) = common::measure(|| {
        assert!(history.undo(&mut document));
        assert!(history.redo(&mut document));
    });
    eprintln!("undo + redo of one line: {cycle:?}");
    // pointers move between the step, the mirror and the document:
    // measured 7 allocations for both (the redo stack's first growth
    // included) and a 728 B peak (11 and 1.9 KB as values)
    assert!(cycle.allocations <= 9, "{cycle:?}");
    assert!(cycle.peak <= 1_000, "{cycle:?}");

    history.dispatch(&mut document, None, |d| {
        for index in 2000..2100 {
            d.subs.line_mut(index).text = "y".repeat(39);
        }
    });
    let ((), cycle100) = common::measure(|| {
        history.undo(&mut document);
        history.redo(&mut document);
    });
    eprintln!("undo + redo of 100 lines: {cycle100:?}");
    // pointers only, no line is cloned: measured 6 allocations and an
    // 856 B peak for both directions (246 and 21 KB as values)
    assert!(cycle100.allocations <= 9, "{cycle100:?}");
    assert!(cycle100.peak <= 1_200, "{cycle100:?}");
}

#[test]
fn a_bulk_edit_retains_the_changed_lines() {
    let (mut document, mut history) = warmed();
    let ((), usage) = common::measure(|| {
        history.dispatch(&mut document, None, |d| {
            for index in 1000..2000 {
                d.subs.line_mut(index).start_time_ms += 40;
            }
        });
    });
    let per_line = usage.retained / 1000;
    eprintln!("1000-line bulk edit: {per_line} B/changed line, {usage:?}");
    // the edited copies (`make_mut`: a 208 B Arc + 39 + actor on one in
    // five) while the step keeps the old lines by pointer (8 B): measured
    // 256 retained and at the peak (248 before the line id), in 2.2
    // allocations per line (224 as values, where the old line moved into
    // the step)
    assert!(per_line <= 260, "{usage:?}");
    assert!(usage.peak <= 260_000, "{usage:?}");
    assert!(usage.allocations <= 2_600, "{usage:?}");
}

#[test]
fn deleting_lines_retains_the_deleted_span() {
    let (mut document, mut history) = warmed();
    let ((), usage) = common::measure(|| {
        history.dispatch(&mut document, None, |d| d.subs.delete_range(100, 199));
    });
    let per_line = usage.retained / 100;
    eprintln!("100-line delete: {per_line} B/deleted line, {usage:?}");
    // the mirror gives up the span's pointers, the step takes them:
    // measured 9 B each in 8 allocations (145 as values)
    assert!(per_line <= 12, "{usage:?}");
    assert!(usage.allocations <= 12, "{usage:?}");
}

#[test]
fn deletes_far_apart_retain_two_lines_not_the_span() {
    let (mut document, mut history) = warmed();
    let ((), deleted) = common::measure(|| {
        history.dispatch(&mut document, None, |d| d.subs.delete_indices([10, 9000]));
    });
    eprintln!("delete lines 10 and 9000: {deleted:?}");
    // two hunks of one pointer each and the stack entry; the lines stay
    // where they were, held by the step. Measured 160 B; the span between
    // them cost 2.02 MB when lines were values
    assert!(deleted.retained <= 250, "{deleted:?}");
    // the alignment's scratch while it runs (a pointer map of the 8990
    // lines between the edits, the pairs it finds, the patience arrays,
    // the rebuilt mirror), about 75 B a line of the run, all freed:
    // measured 680_864 in 34 allocations
    assert!(deleted.peak <= 750_000, "{deleted:?}");
    assert!(deleted.allocations <= 40, "{deleted:?}");

    let ((), inserted) = common::measure(|| {
        history.dispatch(&mut document, None, |d| {
            d.subs.insert(9000, sample_line(9000));
            d.subs.insert(10, sample_line(10));
        });
    });
    eprintln!("insert at 10 and 9000: {inserted:?}");
    // the two new lines (208 B of Arc and 39 of text each) and the hunks
    // of no line; measured 686 B
    assert!(inserted.retained <= 900, "{inserted:?}");
}

#[test]
fn the_mirror_is_a_list_of_pointers() {
    let mut document = Document::new();
    document.subs = SubsNamespace::new((0..LINES).map(sample_line).collect());
    let mut history = UndoHistory::new();
    let ((), usage) = common::measure(|| {
        history.dispatch(&mut document, None, |_| {});
    });
    eprintln!("first dispatch, mirror built: {usage:?}");
    // 8 B a line (the empty document's other parts allocate nothing):
    // measured 80_000 B in 1 allocation (2.25 MB and 12,009 when lines
    // were values)
    assert!(usage.retained <= LINES * 8 + 1_000, "{usage:?}");
    assert!(usage.allocations <= 2, "{usage:?}");
}

#[test]
fn following_anchors_allocates_nothing() {
    let edit = |d: &mut Document| {
        d.subs.move_indices([5000], 1);
        d.subs.delete_indices([10, 9000]);
    };
    let (mut document, mut history) = warmed();
    let ((), plain) = common::measure(|| history.dispatch(&mut document, None, edit));
    let (mut document, mut history) = warmed();
    // one on every 100th line: on the deleted 9000, on the moved 5000,
    // and between and around the hunks
    let anchors: Vec<_> = (0..LINES)
        .step_by(100)
        .map(|index| history.anchor_line(&mut document, index))
        .collect();
    let ((), idle) = common::measure(|| {
        history.dispatch(&mut document, None, |d| {
            let _ = d.subs.line(5000).start_time_ms;
        });
    });
    let ((), anchored) = common::measure(|| history.dispatch(&mut document, None, edit));
    eprintln!("no-op command, 100 anchors: {idle:?}");
    eprintln!("two deletes and a move, without anchors: {plain:?}");
    eprintln!("the same, 100 anchors: {anchored:?}");
    assert_eq!(idle.allocations, 0, "{idle:?}");
    // an anchor holds its line by pointer and looks it up in the hunks
    // without allocating: the step costs what it costs without anchors
    assert_eq!(
        (anchored.allocations, anchored.retained, anchored.peak),
        (plain.allocations, plain.retained, plain.peak),
    );
    let moved = history.anchor_position(anchors[50]).expect("kept");
    assert!(document.subs.line(moved).text.starts_with("05000"));
    assert_eq!(history.anchor_position(anchors[90]), None);
}
