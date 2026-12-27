//! Memory and work budgets for the problem checks (round "problems").
//!
//! Checking a document once runs the checkers on every line and keeps
//! their answers; checking it again after a one-line edit runs them on
//! the lines around the edit only (the checkers' window: 3 lines before,
//! 4 after) and allocates for those, not for the 10k. Each budget sits a
//! little above the number measured when it was written (noted beside it).

mod common;

use std::rc::Rc;

use visub_core::document::{Document, SubsNamespace, SubtitleLine};
use visub_core::problems::{Environment, Problem, Problems, TextChecker};

install!();

const LINES: usize = 10_000;

/// Flags every `...`.
struct Ellipsis;

impl TextChecker for Ellipsis {
    fn check(&self, text: &str, _: &str, found: &mut Vec<Problem>) {
        for (start, _) in text.match_indices("...") {
            found.push(Problem::new(start, start + 3, "bad ellipsis"));
        }
    }
}

fn document() -> Document {
    let mut document = Document::new();
    document.subs = SubsNamespace::new(
        (0..LINES)
            .map(|index| SubtitleLine::with_text(&format!("{index:05} the quick brown fox...")))
            .collect(),
    );
    document
}

fn check_all(problems: &mut Problems, document: &Document) -> usize {
    let environment = Environment::of(document, "en");
    problems
        .line_problems(document.subs.lines(), 0..LINES, &environment)
        .len()
}

fn checker() -> Problems {
    let mut problems = Problems::new();
    problems.register_text_checker("ellipsis", Rc::new(Ellipsis));
    problems
}

#[test]
fn a_rechecked_document_runs_the_checkers_on_the_changed_lines_only() {
    let mut document = document();
    let mut problems = checker();
    let (flagged, first) = common::measure(|| check_all(&mut problems, &document));
    assert_eq!(flagged, LINES);
    assert_eq!(problems.stats().line_misses, LINES as u64);

    // nothing changed: every line is answered from the cache
    let ((), again) = common::measure(|| {
        check_all(&mut problems, &document);
    });
    assert_eq!(problems.stats().line_misses, LINES as u64);
    // one list of answers, handles to the cached problems (the peak,
    // 473 kB, is that list)
    assert_eq!(again.retained, 0, "{again:?}"); // measured 0
    assert!(again.allocations <= 20, "{again:?}"); // measured 14
    assert!(again.peak <= 520_000, "{again:?}"); // measured 473216 B

    document.subs.line_mut(5000).text = "edited...".to_owned();
    let before = problems.stats();
    let (flagged, edit) = common::measure(|| check_all(&mut problems, &document));
    let after = problems.stats();
    assert_eq!(flagged, LINES);
    // the edited line and the neighbours whose window holds it
    assert_eq!(after.line_misses - before.line_misses, 7);
    assert_eq!(after.line_hits - before.line_hits, LINES as u64 - 7);
    // 7 lines re-checked: 9 allocations each, and the list again
    assert!(edit.allocations <= 80, "{edit:?}"); // measured 63
    assert!(edit.retained <= 1_000, "{edit:?}"); // measured 821 B
    // the first check keeps about 200 B a line
    assert!(first.retained <= 2_200_000, "{first:?}"); // measured 1997656 B
}
