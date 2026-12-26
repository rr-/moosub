//! Memory budgets for the grid's commands (chunk "grid").
//!
//! The cursor and view commands allocate nothing per call; a line edit
//! costs about the lines it changed, whatever the document's size, and so
//! does the undo step it leaves. Each budget sits at or a little above
//! the number measured when it was written (noted beside it).

mod common;

use visub_core::cmd::{self, Argv, Registry, builtin};
use visub_core::document::{Document, Selection, SubsNamespace, SubtitleLine};
use visub_core::session::{Core, Session};

install!();

const LINES: usize = 10_000;

fn sample_line(index: usize) -> SubtitleLine {
    let mut line = SubtitleLine::with_text(&format!("{index:05} the quick brown fox"));
    line.start_time_ms = i64::try_from(index).unwrap() * 3000;
    line.end_time_ms = line.start_time_ms + 2500;
    ["Alice", "Bob", "Carol"][index % 3].clone_into(&mut line.actor);
    line
}

fn big_session() -> (Session, Registry) {
    let mut session = Session::new(Core::default());
    let mut document = Document::new();
    document.subs = SubsNamespace::new((0..LINES).map(sample_line).collect());
    document.subs.set_current(Some(5000));
    session.core.open(document);
    session.pump().unwrap();
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    (session, registry)
}

fn run(session: &mut Session, registry: &Registry, name: &str, words: &[&str]) {
    let id = registry.resolve(name).unwrap();
    cmd::run(&mut session.core, registry, id, None, Argv::Strs(words)).unwrap();
}

fn subs(session: &mut Session) -> &mut SubsNamespace {
    &mut session.core.documents.active_mut().unwrap().document.subs
}

#[test]
fn the_cursor_and_view_commands_allocate_nothing() {
    let (mut session, registry) = big_session();
    let calls: [(&str, &[&str]); 5] = [
        ("goto_subtitle_number", &["4000"]),
        ("select_subtitle_number", &["4001"]),
        ("scroll_grid", &["3"]),
        ("scroll_cursor", &["--middle"]),
        ("scroll_cursor", &["--bottom"]),
    ];
    for (name, words) in calls {
        run(&mut session, &registry, name, words);
        session.pump().unwrap();
        let ((), usage) = common::measure(|| run(&mut session, &registry, name, words));
        assert_eq!(usage.allocations, 0, "{name}: {usage:?}"); // measured 0
    }
}

#[test]
fn the_waveform_commands_allocate_only_the_settings_change() {
    let (mut session, registry) = big_session();
    let calls: [(&str, &[&str]); 3] = [
        ("zoom_waveform", &["1", "--seconds"]),
        ("scroll_waveform", &["0.5"]),
        ("reset_waveform_zoom", &[]),
    ];
    for (name, words) in calls {
        run(&mut session, &registry, name, words);
        session.pump().unwrap();
        let ((), usage) = common::measure(|| run(&mut session, &registry, name, words));
        // the settings store's note of each changed field
        assert!(usage.allocations <= 2, "{name}: {usage:?}"); // measured 1, 1, 2
        assert_eq!(usage.retained, 0, "{name}: {usage:?}"); // measured 0
    }
}

#[test]
fn toggling_one_comment_costs_one_line() {
    let (mut session, registry) = big_session();
    run(&mut session, &registry, "toggle_comment", &[]);
    session.pump().unwrap();
    let ((), usage) = common::measure(|| run(&mut session, &registry, "toggle_comment", &[]));
    // the line's copy and the undo step holding the old one
    assert!(usage.allocations <= 8, "{usage:?}"); // measured 6
    assert!(usage.retained <= 512, "{usage:?}"); // measured 406 B
}

#[test]
fn shifting_a_selection_costs_the_lines_it_moved() {
    let (mut session, registry) = big_session();
    subs(&mut session).selection = Some(Selection::range(100, 109));
    let words = ["100", "--ms", "--start"];
    run(&mut session, &registry, "sub_shift_time", &words);
    session.pump().unwrap();
    let ((), usage) = common::measure(|| run(&mut session, &registry, "sub_shift_time", &words));
    // ten lines' copies and the undo step's hunks of the old ones
    assert!(usage.allocations <= 40, "{usage:?}"); // measured 34
    assert!(usage.retained <= 3072, "{usage:?}"); // measured 2692 B
}

#[test]
fn sorting_a_selection_costs_the_lines_it_sorted() {
    let (mut session, registry) = big_session();
    subs(&mut session).selection = Some(Selection::range(100, 109));
    run(&mut session, &registry, "sort_subs", &["start"]);
    session.pump().unwrap();
    let ((), usage) = common::measure(|| {
        run(
            &mut session,
            &registry,
            "sort_subs",
            &["start", "--reverse"],
        );
    });
    // the lines move, not copied: the undo step keeps ten pointers
    assert!(usage.allocations <= 8, "{usage:?}"); // measured 5
    assert!(usage.retained <= 1536, "{usage:?}"); // measured 1056 B
}

#[test]
fn cycling_an_actor_costs_a_constant() {
    let (mut session, registry) = big_session();
    run(&mut session, &registry, "cycle_actor", &[]);
    session.pump().unwrap();
    let ((), usage) = common::measure(|| run(&mut session, &registry, "cycle_actor", &[]));
    // the line's copy, its undo step, the flash and the memo's targets
    assert!(usage.allocations <= 12, "{usage:?}"); // measured 9
    assert!(usage.retained <= 512, "{usage:?}"); // measured 409 B
}
