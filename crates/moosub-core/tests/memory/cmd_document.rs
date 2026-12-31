//! Memory budgets for the document-wide commands (round "document").
//!
//! Switching tabs from a key allocates nothing; the lists (`:bindings`,
//! `:help`) allocate their rows and hold no more than one list; `:s`
//! over 10k lines and its undo step allocate for the lines it changed,
//! not for the lines it read. Each budget sits a little above the number
//! measured when it was written (noted beside it).

use crate::common;
use crate::fixtures;

use std::sync::Arc;

use moosub_core::cmd::{Registry, ex};
use moosub_core::document::{Document, SubsNamespace, SubtitleLine};
use moosub_core::input::dispatch_key;
use moosub_core::keymap::load_keymap;
use moosub_core::session::Session;

const LINES: usize = 10_000;

fn sample_line(index: usize) -> SubtitleLine {
    let mut line = SubtitleLine::with_text(&format!("{index:05} the quick brown fox"));
    line.start_time_ms = i64::try_from(index).unwrap() * 3000;
    line.end_time_ms = line.start_time_ms + 2500;
    line
}

fn big_document() -> Document {
    let mut document = Document::new();
    document.subs = SubsNamespace::new((0..LINES).map(sample_line).collect());
    document.subs.set_current(Some(0));
    document
}

/// Two 10k-line tabs, the commands and a few bindings.
fn session() -> (Session, Registry) {
    let registry = fixtures::registry();
    let bindings = "text_normal gt next_tab\ntext_normal gT prev_tab\ntext_normal u undo\n";
    let mut session = fixtures::session((0..LINES).map(sample_line), 0);
    session.core.editor.keymap =
        Arc::new(load_keymap(bindings, "bindings.txt", &registry).unwrap());
    session.core.open(big_document());
    session.pump().unwrap();
    (session, registry)
}

fn run(session: &mut Session, registry: &Registry, line: &str) {
    ex::execute(&mut session.core, registry, line).unwrap();
}

fn texts(session: &Session) -> impl Iterator<Item = &str> {
    let subs = &session.core.documents.active().unwrap().document.subs;
    subs.iter().map(|line| line.text.as_str())
}

#[test]
fn switching_tabs_from_a_key_allocates_nothing() {
    let (mut session, registry) = session();
    let press = |session: &mut Session, key| {
        dispatch_key(&mut session.core, &registry, key).unwrap();
    };
    for key in ["g", "t", "g", "T", "g", "t"] {
        press(&mut session, key);
        session.pump().unwrap();
    }
    let before = session.core.documents.active_index();
    let ((), usage) = common::measure(|| {
        press(&mut session, "g");
        press(&mut session, "t");
    });
    assert_ne!(session.core.documents.active_index(), before);
    assert_eq!(usage.allocations, 0, "{usage:?}"); // measured 0
}

#[test]
fn a_list_holds_its_rows_and_replaces_the_last() {
    let (mut session, registry) = session();
    run(&mut session, &registry, "help");
    let ((), usage) = common::measure(|| run(&mut session, &registry, "help"));
    // a row per command, so the budget grows as commands are ported;
    // the list it replaces is freed
    let rows = session
        .core
        .editor
        .modal
        .overlay
        .as_ref()
        .unwrap()
        .rows
        .len();
    assert_eq!(usage.retained, 0, "{usage:?}"); // measured 0
    // measured 128 for 32 rows: the row, the name list and the lookups
    assert!(usage.allocations <= 4 * rows + 16, "{rows} {usage:?}");
    assert!(usage.peak <= 160 * rows, "{rows} {usage:?}"); // measured 4952 B
    let ((), usage) = common::measure(|| run(&mut session, &registry, "bindings"));
    assert!(usage.allocations <= 24, "{usage:?}"); // measured 20, 3 rows
    let ((), usage) = common::measure(|| run(&mut session, &registry, "help undo"));
    assert!(usage.allocations <= 24, "{usage:?}"); // measured 19
}

#[test]
fn substitute_and_its_undo_allocate_for_the_lines_it_changes() {
    let (mut session, registry) = session();
    // warm: the regex's caches, the history's mirror
    run(&mut session, &registry, "%s/^09999/x/");
    session.pump().unwrap();
    // 100 changed lines (00100 .. 00199) of the 200 read
    let ((), usage) = common::measure(|| run(&mut session, &registry, "101,201s/^001/x/"));
    assert_eq!(
        texts(&session).filter(|text| text.starts_with('x')).count(),
        101
    );
    // about 250 B and 7.5 allocations a changed line (memory/undo.rs's
    // bulk edit, plus the new text and the regex's matching); the lines
    // read and left alone allocate nothing
    assert!(usage.retained <= 26_000, "{usage:?}"); // measured 25068 B
    // the pattern is a search query's: smartcase makes it ignore case
    assert!(usage.allocations <= 850, "{usage:?}"); // measured 802
    session.pump().unwrap();
    let ((), undo) = common::measure(|| run(&mut session, &registry, "undo"));
    assert_eq!(
        texts(&session).filter(|text| text.starts_with('x')).count(),
        1
    );
    // the step swaps the lines back by pointer
    // (the mirror now also holds the language list)
    assert!(undo.allocations <= 8, "{undo:?}"); // measured 7
    assert!(undo.retained <= 800, "{undo:?}"); // measured 712 B
}

#[test]
fn substitute_over_every_line_reads_them_without_allocating() {
    let (mut session, registry) = session();
    run(&mut session, &registry, "%s/^09999/x/");
    session.pump().unwrap();
    // matches nothing in 10k lines: the words, the regex and the refusal
    let (result, usage) =
        common::measure(|| ex::execute(&mut session.core, &registry, "%s/^nothing/x/"));
    assert!(result.is_err());
    // only the refusal's message, which the result holds
    assert!(usage.retained <= 64, "{usage:?}"); // measured 38 B
    // with the workspace's regex features, as the app builds it; the
    // pattern ignores case (smartcase), which costs its compile some
    assert!(usage.allocations <= 300, "{usage:?}"); // measured 283
    // the peak is ex's: the range's 10k-line selection (80 KB) and the
    // undo step's copy of it
    assert!(usage.peak <= 175_000, "{usage:?}"); // measured 167895 B
}
