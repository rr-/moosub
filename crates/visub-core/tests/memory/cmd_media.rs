//! Memory budgets for the media commands (round "cmd-media").
//!
//! The playback commands and the follow-the-cursor reactions to a moving
//! current line (the viewport scroll and the playback seek) allocate
//! nothing of their own once warm, whatever the document's size; only the
//! ex line's own words cost. No backend is installed here (the fakes are
//! private to the crate), so the seek itself is the no-video no-op; no
//! test measures the seek with a backend.

mod common;

use visub_core::cmd::{Registry, builtin, ex};
use visub_core::document::{Document, SubsNamespace, SubtitleLine};
use visub_core::session::{Core, Session};

install!();

const LINES: usize = 10_000;

fn big_session() -> Session {
    let mut session = Session::new(Core::default());
    let mut document = Document::new();
    document.subs = SubsNamespace::new(
        (0..LINES)
            .map(|index| {
                let mut line = SubtitleLine::with_text(&format!("line {index}"));
                line.start_time_ms = i64::try_from(index).unwrap() * 3000;
                line.end_time_ms = line.start_time_ms + 2500;
                line
            })
            .collect(),
    );
    document.subs.set_current(Some(0));
    session.core.open(document);
    session.pump().unwrap();
    session
}

fn registry() -> Registry {
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    registry
}

#[test]
fn the_playback_commands_allocate_only_their_line() {
    let mut session = big_session();
    let registry = registry();
    // each line, run twice (warm-up and measured), and the playback state
    // after both: the mute toggled back
    let cases: [(&str, (f64, u8, bool)); 4] = [
        ("adjust_playback_speed 0.1", (1.2, 100, false)),
        ("adjust_volume -5", (1.2, 90, false)),
        ("toggle_mute", (1.2, 90, false)),
        ("reset_playback_speed", (1.0, 90, false)),
    ];
    for (line, expected) in cases {
        ex::execute(&mut session.core, &registry, line).unwrap();
        let ((), usage) =
            common::measure(|| ex::execute(&mut session.core, &registry, line).unwrap());
        assert!(usage.allocations <= 8, "{line}: {usage:?}"); // measured 5
        assert!(usage.peak < 512, "{line}: {usage:?}"); // measured 136
        assert_eq!(usage.retained, 0, "{line}: {usage:?}");
        let playback = &session.core.editor.services.media.playback;
        assert!((playback.speed() - expected.0).abs() < 1e-9, "{line}");
        assert_eq!(
            (playback.volume(), playback.muted()),
            (expected.1, expected.2)
        );
    }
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
