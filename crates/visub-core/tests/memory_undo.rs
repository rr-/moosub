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
        "warm".clone_into(&mut d.subs.lines[0].text);
    });
    (document, history)
}

#[test]
fn a_one_line_edit_retains_about_one_line() {
    let (mut document, mut history) = warmed();
    let ((), usage) = common::measure(|| {
        history.dispatch(&mut document, None, |d| {
            d.subs.lines[5000].text = "x".repeat(39);
        });
    });
    eprintln!("one-line edit, retained per step: {usage:?}");
    // the old line (184 B + 39 of text + actor) moved into the step, the
    // edited one cloned into the mirror (the document's old text is
    // freed, so these cancel), plus the hunk and the stack entry.
    // measured 391 B retained in 7 allocations
    assert!(usage.retained <= 450, "{usage:?}");
    assert!(usage.allocations <= 9, "{usage:?}");
}

#[test]
fn a_command_that_changes_nothing_allocates_nothing() {
    let (mut document, mut history) = warmed();
    let ((), usage) = common::measure(|| {
        history.dispatch(&mut document, None, |d| {
            let _ = d.subs.lines[5000].start_time_ms;
        });
    });
    eprintln!("no-op command: {usage:?}");
    assert_eq!(usage.allocations, 0, "{usage:?}");
}

#[test]
fn undo_and_redo_allocate_for_the_changed_lines_only() {
    let (mut document, mut history) = warmed();
    history.dispatch(&mut document, None, |d| {
        d.subs.lines[5000].text = "x".repeat(39);
    });
    let ((), cycle) = common::measure(|| {
        assert!(history.undo(&mut document));
        assert!(history.redo(&mut document));
    });
    eprintln!("undo + redo of one line: {cycle:?}");
    // measured 11 allocations for both (the redo stack's first growth
    // included) and a 1.9 KB peak
    assert!(cycle.allocations <= 14, "{cycle:?}");
    assert!(cycle.peak <= 2_300, "{cycle:?}");

    history.dispatch(&mut document, None, |d| {
        for line in &mut d.subs.lines[2000..2100] {
            line.text = "y".repeat(39);
        }
    });
    let ((), cycle100) = common::measure(|| {
        history.undo(&mut document);
        history.redo(&mut document);
    });
    eprintln!("undo + redo of 100 lines: {cycle100:?}");
    // a clone of each line into the document (its text and, one in five,
    // its actor), the rest is moved: measured 246 for both directions
    assert!(cycle100.allocations <= 300, "{cycle100:?}");
    assert!(cycle100.peak <= 22_000, "{cycle100:?}");
}

#[test]
fn a_bulk_edit_retains_the_changed_lines() {
    let (mut document, mut history) = warmed();
    let ((), usage) = common::measure(|| {
        history.dispatch(&mut document, None, |d| {
            for line in &mut d.subs.lines[1000..2000] {
                line.start_time_ms += 40;
            }
        });
    });
    let per_line = usage.retained / 1000;
    eprintln!("1000-line bulk edit: {per_line} B/changed line, {usage:?}");
    // the old lines only (184 + 39 + actor on one in five), measured 224
    // retained and at the peak, in 2.4 allocations per line
    assert!(per_line <= 240, "{usage:?}");
    assert!(usage.peak <= 240_000, "{usage:?}");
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
    // the mirror gives up the span, the step takes it; the document's
    // copies are freed. measured 145 B each in 8 allocations
    assert!(per_line <= 160, "{usage:?}");
    assert!(usage.allocations <= 12, "{usage:?}");
}
