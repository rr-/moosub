//! Memory budgets for the command framework (round "cmd-framework").
//!
//! A loop turn with nothing to do, and a key press that moves the cursor,
//! must not allocate once warm; an ex command line allocates a small
//! constant amount for its parsed words. Each budget sits at or a little
//! above the number measured when it was written (noted beside it).

mod common;

use visub_core::document::{Document, SubsNamespace, SubtitleLine};
use visub_core::session::{Core, Session};

install!();

const LINES: usize = 10_000;

fn sample_line(index: usize) -> SubtitleLine {
    let mut line = SubtitleLine::with_text(&format!("{index:05} the quick brown fox"));
    line.start_time_ms = i64::try_from(index).unwrap() * 3000;
    line.end_time_ms = line.start_time_ms + 2500;
    line
}

fn big_session() -> Session {
    let mut session = Session::new(Core::default());
    let mut document = Document::new();
    document.subs = SubsNamespace::new((0..LINES).map(sample_line).collect());
    document.subs.set_current(Some(0));
    session.core.open(document);
    session.pump().unwrap();
    session
}

#[test]
fn an_idle_pump_allocates_nothing() {
    let mut session = big_session();
    session.pump().unwrap();
    let (topics, usage) = common::measure(|| session.pump().unwrap());
    assert!(topics.is_empty());
    assert_eq!(usage.allocations, 0); // measured 0
}
