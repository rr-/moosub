//! Memory budgets for the style, actor, metadata and language commands
//! (chunk "style").
//!
//! Listing allocates the rows shown, not per line (renaming an actor is
//! Lua: moosub-lua's `memory_lua.rs`). Each budget sits at or a little above the number measured
//! when it was written (noted beside it).

use crate::common;
use crate::fixtures;

use moosub_core::cmd::{Registry, ex};
use moosub_core::document::SubtitleLine;
use moosub_core::session::Session;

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
    fixtures::setup((0..LINES).map(sample_line), 0)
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
