//! Memory budgets for the grid motions and operators (chunk
//! `grid_motion`).
//!
//! A motion key allocates nothing once warm, however big the document.
//! Each budget sits at or a little above the number measured when it was
//! written (noted beside it).

mod common;

use visub_core::cmd::{Registry, builtin};
use visub_core::document::{Document, SubsNamespace, SubtitleLine};
use visub_core::input::dispatch_key;
use visub_core::keymap::{BUNDLED_BINDINGS, Keymap, load_keymap_overlay};
use visub_core::session::{Core, Session};

install!();

const LINES: usize = 10_000;

/// Groups of ten lines with a gap between groups.
fn sample_line(index: usize) -> SubtitleLine {
    let mut line = SubtitleLine::with_text(&format!("{index:05} the quick brown fox"));
    let gap = i64::try_from(index / 10).unwrap() * 500;
    line.start_time_ms = i64::try_from(index).unwrap() * 3000 + gap;
    line.end_time_ms = line.start_time_ms + 3000;
    line
}

fn big_session() -> Session {
    session_of(LINES)
}

fn session_of(lines: usize) -> Session {
    let mut session = Session::new(Core::default());
    let mut document = Document::new();
    document.subs = SubsNamespace::new((0..lines).map(sample_line).collect());
    document.subs.set_current(Some(lines / 2));
    session.core.open(document);
    session.pump().unwrap();
    session
}

fn commands() -> (Registry, Keymap) {
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    let mut keymap = Keymap::new();
    load_keymap_overlay(&mut keymap, BUNDLED_BINDINGS, "bindings.txt", &registry);
    (registry, keymap)
}

fn press(session: &mut Session, registry: &Registry, keymap: &Keymap, keys: &[&str]) {
    for key in keys {
        dispatch_key(&mut session.core, registry, keymap, key).unwrap();
    }
}

fn current(session: &Session) -> Option<usize> {
    let open = session.core.documents.active().unwrap();
    open.document.subs.current_sub()
}

#[test]
fn motion_keys_allocate_nothing() {
    let mut session = big_session();
    let (registry, keymap) = commands();
    let motions: [&[&str]; 8] = [
        &["G"],
        &["g", "g"],
        &["<c-d>"],
        &["<c-u>"],
        &["<pagedown>"],
        &["<pageup>"],
        &["}"],
        &["{"],
    ];
    // warm: the key buffer grows its slot, the outboxes their buffers
    for keys in motions {
        press(&mut session, &registry, &keymap, keys);
        session.pump().unwrap();
    }
    for keys in motions {
        let before = current(&session);
        let ((), usage) = common::measure(|| press(&mut session, &registry, &keymap, keys));
        session.pump().unwrap();
        assert_ne!(current(&session), before, "{keys:?} went nowhere");
        assert_eq!(usage.allocations, 0, "{keys:?}: {usage:?}"); // measured 0
    }
}
