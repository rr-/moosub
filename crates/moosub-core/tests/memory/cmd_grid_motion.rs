//! Memory budgets for the grid motions and operators (chunk
//! `grid_motion`).
//!
//! A motion key allocates nothing once warm, however big the document;
//! a search allocates for its query and its matches, not for the lines
//! it reads; a merge's undo step costs about the lines it touched. Each
//! budget sits at or a little above the number measured when it was
//! written (noted beside it).

use crate::common;
use crate::fixtures;

use std::sync::Arc;

use moosub_core::cmd::{
    ArgError, Argv, Handler, Motion, MotionCx, ParseArgs, Registry, Spec, builtin,
};
use moosub_core::document::{Document, SubtitleLine};
use moosub_core::input::dispatch_key;
use moosub_core::keymap::{BUNDLED_BINDINGS, Keymap, load_keymap_overlay};
use moosub_core::session::Session;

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
    fixtures::session((0..lines).map(sample_line), lines / 2)
}

/// What `relative` (Lua, so not in the built-in registry) does, as the
/// motion in the budgets below: `relative N` goes N lines down.
struct Relative;

impl ParseArgs for Relative {
    type Args<'a> = isize;

    fn parse(&self, argv: Argv<'_>) -> Result<isize, ArgError> {
        let word = argv.get(0).ok_or(ArgError::Invalid("one number".into()))?;
        word.parse()
            .map_err(|_| ArgError::NotANumber(word.to_owned()))
    }
}

impl Motion for Relative {
    fn target(
        &self,
        document: &Document,
        _: &mut MotionCx<'_>,
        count: Option<u32>,
        delta: isize,
    ) -> Option<usize> {
        let subs = &document.subs;
        let count = isize::try_from(count.unwrap_or(1)).unwrap_or(isize::MAX);
        let current = subs.current_sub().unwrap_or(0);
        Some(subs.clamp_index(current.saturating_add_signed(delta.saturating_mul(count))))
    }
}

fn commands() -> (Registry, Keymap) {
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    registry
        .register(Spec::new("relative").hidden(), Handler::motion(Relative))
        .unwrap();
    let mut keymap = Keymap::new();
    load_keymap_overlay(&mut keymap, BUNDLED_BINDINGS, "bindings.txt", &registry);
    (registry, keymap)
}

fn press(session: &mut Session, registry: &Registry, keys: &[&str]) {
    for key in keys {
        dispatch_key(&mut session.core, registry, key).unwrap();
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
    session.core.editor.keymap = Arc::new(keymap);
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
        press(&mut session, &registry, keys);
        session.pump().unwrap();
    }
    for keys in motions {
        let before = current(&session);
        let ((), usage) = common::measure(|| press(&mut session, &registry, keys));
        session.pump().unwrap();
        assert_ne!(current(&session), before, "{keys:?} went nowhere");
        assert_eq!(usage.allocations, 0, "{keys:?}: {usage:?}"); // measured 0
    }
}

/// One `n` from the middle of a document of `lines` lines, to the line
/// after it.
fn measure_search(lines: usize) -> common::Usage {
    let mut session = session_of(lines);
    let (registry, keymap) = commands();
    session.core.editor.keymap = Arc::new(keymap);
    let target = lines / 2 + 1;
    format!("{target:05} the").clone_into(&mut session.core.editor.search.query);
    press(&mut session, &registry, &["n"]);
    session.pump().unwrap();
    session.core.editor.clear_flash();
    let open = session.core.documents.active_mut().unwrap();
    open.document.subs.set_current(Some(lines / 2));
    let ((), usage) = common::measure(|| press(&mut session, &registry, &["n"]));
    assert_eq!(current(&session), Some(target));
    usage
}

#[test]
fn a_search_allocates_for_its_matches_not_the_document() {
    let small = measure_search(LINES / 10);
    let usage = measure_search(LINES);
    // compiling the query, one match and its position: nothing per line
    // read, so ten times the lines cost the same
    assert_eq!(usage.allocations, small.allocations, "{usage:?} {small:?}");
    // with the workspace's regex features, as the app builds it
    assert!(usage.allocations <= 340, "{usage:?}"); // measured 317
    assert!(usage.peak <= 16_000, "{usage:?}"); // measured 13_730 B
    assert!(usage.retained <= 64, "{usage:?}"); // measured 26 B, the flash
}

#[test]
fn a_merge_retains_about_the_lines_it_touched() {
    let mut session = big_session();
    let (registry, keymap) = commands();
    session.core.editor.keymap = Arc::new(keymap);
    // merged normal mode merges from timing mode, as bubblesub2 does
    press(&mut session, &registry, &["T", "_", "_"]);
    session.pump().unwrap();
    let ((), usage) = common::measure(|| press(&mut session, &registry, &["_", "2", "j"]));
    let open = session.core.documents.active().unwrap();
    assert_eq!(open.document.subs.count(), LINES - 3);
    // the merged line and the undo step keeping the three it replaced;
    // the undo mirror is a list of pointers, not a copy of the lines
    assert!(usage.retained <= 600, "{usage:?}"); // measured 479 B
    assert!(usage.allocations <= 16, "{usage:?}"); // measured 14
    // at its peak, one pointer per line while the undo step diffs
    assert!(usage.peak <= LINES * 8 + 2_000, "{usage:?}"); // measured 80_559 B
}
