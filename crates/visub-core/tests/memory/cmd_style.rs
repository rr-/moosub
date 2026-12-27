//! Memory budgets for the style, actor, metadata and language commands
//! (chunk "style").
//!
//! Listing allocates the rows shown, not per line; renaming an actor
//! allocates for the lines it changes, and its undo step keeps them by
//! pointer. Each budget sits at or a little above the number measured
//! when it was written (noted beside it).

mod common;

use visub_core::cmd::{Registry, builtin, ex};
use visub_core::document::{Document, SubsNamespace, SubtitleLine};
use visub_core::session::{Core, Session};

install!();

const LINES: usize = 10_000;

/// Every hundredth line is by `Bob`, the rest by `Alice`.
fn sample_line(index: usize) -> SubtitleLine {
    let mut line = SubtitleLine::with_text(&format!("{index:05} the quick brown fox"));
    line.start_time_ms = i64::try_from(index).unwrap() * 3000;
    line.end_time_ms = line.start_time_ms + 2500;
    if index.is_multiple_of(100) {
        "Bob"
    } else {
        "Alice"
    }
    .clone_into(&mut line.actor);
    line
}

fn big_session() -> (Session, Registry) {
    let mut session = Session::new(Core::default());
    let mut document = Document::new();
    document.subs = SubsNamespace::new((0..LINES).map(sample_line).collect());
    document.subs.set_current(Some(0));
    session.core.open(document);
    session.pump().unwrap();
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    (session, registry)
}

fn run(session: &mut Session, registry: &Registry, line: &str) {
    ex::execute(&mut session.core, registry, line).unwrap();
}

#[test]
fn listing_actors_allocates_per_actor_not_per_line() {
    let (mut session, registry) = big_session();
    run(&mut session, &registry, "actors");
    session.core.editor.modal.overlay = None;
    let ((), usage) = common::measure(|| run(&mut session, &registry, "actors"));
    eprintln!("actors: {usage:?}");
    let rows = &session.core.editor.modal.overlay.as_ref().unwrap().rows;
    assert_eq!(rows, &["Bob (100)", "Alice (9900)"]);
    // the words, the counts' map and list, two rows and the title; the
    // undo step around it, a pointer pass over 10k lines, adds nothing
    assert!(usage.allocations <= 12, "{usage:?}"); // measured 9
    assert!(usage.peak <= 512, "{usage:?}"); // measured 316 B
}

#[test]
fn listing_styles_and_metadata_allocates_a_small_constant() {
    let (mut session, registry) = big_session();
    for command in ["styles", "metadata"] {
        run(&mut session, &registry, command);
        session.core.editor.modal.overlay = None;
        let ((), usage) = common::measure(|| run(&mut session, &registry, command));
        eprintln!("{command}: {usage:?}");
        // styles: 3 allocations, 110 B; metadata: 20, 584 B (its rows)
        assert!(usage.allocations <= 24, "{command}: {usage:?}");
        assert!(usage.peak <= 1024, "{command}: {usage:?}");
    }
}

#[test]
fn renaming_an_actor_allocates_for_the_changed_lines_only() {
    let (mut session, registry) = big_session();
    // warm: the first command builds the undo mirror, a pointer a line
    run(&mut session, &registry, "actors");
    let ((), usage) = common::measure(|| run(&mut session, &registry, "actor_rename Bob Carol"));
    eprintln!("rename 100 of 10k lines: {usage:?}");
    // each changed line is copied once (its old version stays in the undo
    // step: the line, its text and its actor), its name grows, and each
    // run of changed lines (one line each here) gets a hunk: about 308 B
    // kept a line
    assert!(usage.allocations <= 100 * 5 + 32, "{usage:?}"); // measured 515
    assert!(usage.retained <= 100 * 352, "{usage:?}"); // measured 30788 B
    let ((), undo) = common::measure(|| run(&mut session, &registry, "undo"));
    eprintln!("undo of it: {undo:?}");
    // the step swaps the lines back by pointer, none is copied again: an
    // allocation for each of the 100 runs it changed (one line each)
    assert!(undo.allocations <= 100 + 16, "{undo:?}"); // measured 105
    assert!(undo.retained <= 4096, "{undo:?}"); // measured 2016 B
    let subs = &session.core.documents.active().unwrap().document.subs;
    assert_eq!(subs.line(0).actor, "Bob");
}
