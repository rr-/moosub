//! Memory budgets for the command framework (round "cmd-framework").
//!
//! A loop turn with nothing to do, and a key press that moves the cursor,
//! must not allocate once warm; an ex command line allocates a small
//! constant amount for its parsed words. Each budget sits at or a little
//! above the number measured when it was written (noted beside it).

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

fn commands() -> (Registry, Keymap) {
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    let bindings = "normal j relative 1\nnormal k relative -1\nnormal d sub_delete\n";
    let keymap = load_keymap(bindings, "bindings.txt", &registry).unwrap();
    (registry, keymap)
}

#[test]
fn a_key_press_that_moves_the_cursor_allocates_nothing() {
    let mut session = big_session();
    let (registry, keymap) = commands();
    session.core.editor.keymap = Arc::new(keymap);
    let press = |session: &mut Session, key| {
        dispatch_key(&mut session.core, &registry, key).unwrap();
    };
    // warm: the key buffer grows its slot, the outboxes their buffers
    for key in ["j", "k", "j"] {
        press(&mut session, key);
        session.pump().unwrap();
    }
    let ((), usage) = common::measure(|| press(&mut session, "j"));
    assert_eq!(
        session
            .core
            .documents
            .active()
            .unwrap()
            .document
            .subs
            .current_sub(),
        Some(2)
    );
    assert_eq!(usage.allocations, 0); // measured 0
    // nor does the loop turn that delivers the move
    let (_, usage) = common::measure(|| session.pump().unwrap());
    assert_eq!(usage.allocations, 0); // measured 0
}

#[test]
fn set_from_the_command_line_allocates_a_small_constant() {
    let mut session = big_session();
    let (registry, _) = commands();
    ex::execute(&mut session.core, &registry, "set scrolloff 2").unwrap();
    session.pump().unwrap();
    let ((), usage) = common::measure(|| {
        ex::execute(&mut session.core, &registry, "set scrolloff 3").unwrap();
    });
    assert_eq!(session.core.editor.settings.scrolloff, 3);
    // the words (a `Vec` and three `String`s), the flashed value and the
    // setting's parse; the undo step around it, a pointer pass over 10k
    // lines, adds nothing
    assert!(usage.allocations <= 8, "{usage:?}"); // measured 7
    assert!(usage.peak <= 256, "{usage:?}"); // measured 146 B
    assert_eq!(usage.retained, 0, "{usage:?}"); // measured 0
}
