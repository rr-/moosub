//! Memory budgets for the media commands (round "cmd-media").
//!
//! The follow-the-cursor reactions to a moving current line (the
//! viewport scroll and the playback seek) allocate nothing of their own
//! once warm, whatever the document's size (the playback commands are
//! Lua: moosub-lua's `memory_lua.rs`). No backend is installed here (the fakes are
//! private to the crate), so the seek itself is the no-video no-op; no
//! test measures the seek with a backend.

use crate::common;
use crate::fixtures;

use moosub_core::document::SubtitleLine;
use moosub_core::session::Session;

const LINES: usize = 10_000;

fn big_session() -> Session {
    fixtures::session(
        (0..LINES).map(|index| {
            let mut line = SubtitleLine::with_text(&format!("line {index}"));
            line.start_time_ms = i64::try_from(index).unwrap() * 3000;
            line.end_time_ms = line.start_time_ms + 2500;
            line
        }),
        0,
    )
}

#[test]
fn moving_the_current_line_follows_it_without_allocating() {
    let mut session = big_session();
    let mut index = 0;
    let mut step = |session: &mut Session| {
        index += 1;
        session
            .core
            .documents
            .active_mut()
            .unwrap()
            .document
            .subs
            .set_current(Some(index % LINES));
        session.pump().unwrap();
    };
    step(&mut session);
    step(&mut session);
    let ((), usage) = common::measure(|| step(&mut session));
    assert_eq!(usage.allocations, 0, "{usage:?}");
    assert_eq!(usage.retained, 0, "{usage:?}");
}
