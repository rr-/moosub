//! Memory budgets for the timing commands (round "cmd", chunk `timing`).
//!
//! Picking a karaoke boundary changes no line: once warm it allocates a
//! small constant for the line's syllables and the undo step it turns out
//! not to need, whatever the document's size, and keeps nothing (`:shift`
//! is Lua: moosub-lua's `memory_lua.rs`). Each budget sits at or a little above the
//! number measured when it was written (noted beside it).

use crate::common;
use crate::fixtures;

use std::sync::Arc;

use moosub_core::cmd::{Registry, builtin};
use moosub_core::document::SubtitleLine;
use moosub_core::input::dispatch_key;
use moosub_core::keymap::{Keymap, load_keymap};
use moosub_core::session::Session;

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
    fixtures::session((0..LINES).map(sample_line), 0)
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
