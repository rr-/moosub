//! Memory budgets for the command framework (round "cmd-framework").
//!
//! A loop turn with nothing to do, and a key press that moves the cursor,
//! must not allocate once warm; an ex command line allocates a small
//! constant amount for its parsed words. Each budget sits at or a little
//! above the number measured when it was written (noted beside it).

use crate::common;
use crate::fixtures;

use std::sync::Arc;

use moosub_core::cmd::{Registry, builtin, ex};
use moosub_core::document::SubtitleLine;
use moosub_core::input::dispatch_key;
use moosub_core::keymap::{Keymap, load_keymap};
use moosub_core::session::Session;

const LINES: usize = 10_000;

fn sample_line(index: usize) -> SubtitleLine {
    let mut line = SubtitleLine::with_text(&format!("{index:05} the quick brown fox"));
    line.start_time_ms = i64::try_from(index).unwrap() * 3000;
    line.end_time_ms = line.start_time_ms + 2500;
    line
}

fn big_session() -> Session {
    fixtures::session((0..LINES).map(sample_line), 0)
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
    let bindings = "text_normal j flow 1\ntext_normal k flow -1\ntext_normal d sub_delete\n";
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
