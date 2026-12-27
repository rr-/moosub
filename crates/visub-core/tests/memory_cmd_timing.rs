//! Memory budgets for the timing commands (round "cmd", chunk `timing`).
//!
//! Picking a karaoke boundary changes no line: once warm it allocates a
//! small constant for the line's syllables and the undo step it turns out
//! not to need, whatever the document's size, and keeps nothing. A shift
//! over a range copies the lines it changes and nothing else, and its undo
//! step keeps about those lines. Each budget sits at or a little above the
//! number measured when it was written (noted beside it).

mod common;

use std::sync::Arc;

use visub_core::cmd::{Registry, builtin, ex};
use visub_core::document::{Document, SubsNamespace, SubtitleLine};
use visub_core::input::dispatch_key;
use visub_core::keymap::{Keymap, load_keymap};
use visub_core::session::{Core, Session};

install!();

const LINES: usize = 10_000;

fn sample_line(index: usize) -> SubtitleLine {
    let mut line = SubtitleLine::with_text(&format!(
        r"{{\k20}}{index:05} {{\k15}}the {{\k18}}quick {{\k22}}fox"
    ));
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

fn commands() -> (Registry, Keymap) {
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    let bindings = "normal T enter_mode timing\n\
                    timing sl karaoke_next_boundary\n\
                    timing sh karaoke_previous_boundary\n";
    let keymap = load_keymap(bindings, "bindings.txt", &registry).unwrap();
    (registry, keymap)
}

#[test]
fn picking_a_karaoke_boundary_allocates_a_small_constant() {
    let mut session = big_session();
    let (registry, keymap) = commands();
    session.core.editor.keymap = Arc::new(keymap);
    let press = |session: &mut Session, keys: &str| {
        for key in keys.split(' ') {
            dispatch_key(&mut session.core, &registry, key).unwrap();
        }
    };
    press(&mut session, "T s l s h");
    session.pump().unwrap();
    let ((), usage) = common::measure(|| press(&mut session, "s l"));
    // the line's syllables, each with its text and tag, parsed for the
    // pick and for checking the old one: four syllables here
    assert!(usage.allocations <= 32, "{usage:?}"); // measured 30
    assert!(usage.peak <= 1024, "{usage:?}"); // measured 992 B
    assert_eq!(usage.retained, 0, "{usage:?}"); // measured 0
}

/// What shifting the first `count` lines allocates and keeps.
fn shift(count: usize) -> common::Usage {
    let mut session = big_session();
    let (registry, _) = commands();
    ex::execute(&mut session.core, &registry, "1,2shift +1ms").unwrap();
    session.pump().unwrap();
    let line = format!("1,{count}shift +300ms");
    let ((), usage) = common::measure(|| ex::execute(&mut session.core, &registry, &line).unwrap());
    let subs = &session.core.documents.active().unwrap().document.subs;
    assert_eq!(subs.line(0).start_time_ms, 301);
    assert_eq!(
        subs.line(count).start_time_ms,
        i64::try_from(count).unwrap() * 3000
    );
    usage
}

#[test]
fn a_shift_costs_the_lines_it_moves() {
    let ten = shift(10);
    let hundred = shift(100);
    // each moved line is copied once, with its text; the undo step keeps
    // the old copies
    let per_line = (hundred.allocations - ten.allocations) / 90;
    assert!(per_line <= 2, "{ten:?} {hundred:?}"); // measured 2
    assert!(ten.allocations <= 36, "{ten:?}"); // measured 33
    let retained_per_line = (hundred.retained - ten.retained) / 90;
    assert!(retained_per_line <= 288, "{ten:?} {hundred:?}"); // measured 267 B
    assert!(ten.retained <= 3072, "{ten:?}"); // measured 2830 B
}
