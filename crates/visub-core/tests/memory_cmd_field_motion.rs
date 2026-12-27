//! Memory budgets for the field motions (round "`field_motion`").
//!
//! A motion scans the field it moves in, never the document, and scans
//! in place: moving by one, or taking the range it spans, allocates
//! nothing even on a long field in a big document. Each budget sits at
//! the number measured when it was written (noted beside it).

mod common;

use visub_core::cmd::{self, Argv, Registry, builtin};
use visub_core::document::{Document, SubsNamespace, SubtitleLine};
use visub_core::field_edit::{CursorAt, FieldEdit, FieldName};
use visub_core::session::{Core, Session};
use visub_core::state::VimMode;

install!();

const LINES: usize = 10_000;

/// Every motion, with the words a binding gives it.
const MOTIONS: &[(&str, &[&str])] = &[
    ("char", &["1"]),
    ("home", &[]),
    ("end", &[]),
    ("word", &["1"]),
    ("big_word", &["-1"]),
    ("word_end", &["1"]),
    ("big_word_end", &["-1"]),
    ("down", &[]),
    ("up", &[]),
    ("line", &[]),
    ("inner_word", &[]),
    ("around_word", &[]),
    ("inner_big_word", &[]),
    ("around_big_word", &[]),
    ("inner_delimited", &["(", ")"]),
    ("around_delimited", &["„“", "”"]),
    ("inner_quote", &["\""]),
    ("around_quote", &["\""]),
    ("find", &["1", "x"]),
    ("till", &["-1", "x"]),
    ("repeat_find", &[]),
    ("repeat_find_opposite", &[]),
    ("matching_delimiter", &[]),
];

/// A big document whose middle line's text, a few kilobytes over many
/// rows, is being edited, the cursor in the middle of it.
fn big_session() -> (Session, Registry) {
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    let mut session = Session::new(Core::default());
    let mut document = Document::new();
    let long = "(the „quick” \"brown\" fox), jumps\n".repeat(100);
    document.subs = SubsNamespace::new(
        (0..LINES)
            .map(|i| SubtitleLine::with_text(&format!("{i:05} {long}")))
            .collect(),
    );
    document.subs.set_current(Some(LINES / 2));
    session.core.open(document);
    session.pump().unwrap();
    let subs = &mut session.core.documents.active_mut().unwrap().document.subs;
    let mut edit = FieldEdit::start(subs, FieldName::Text, false, CursorAt::End).unwrap();
    assert!(edit.line_count() > 100, "the field spans many rows");
    edit.set_cursor(edit.buffer().len() / 2 + 3);
    session.core.editor.modal.field_edit = Some(edit);
    session.core.editor.modal.mode = VimMode::TextNormal;
    (session, registry)
}

#[test]
fn moving_by_a_field_motion_allocates_nothing() {
    let (mut session, registry) = big_session();
    for &(name, words) in MOTIONS {
        let motion = registry.resolve(name).unwrap();
        let go = |core: &mut Core| {
            let at = core.editor.modal.field_edit.as_ref().unwrap().cursor();
            cmd::navigate(core, &registry, motion, None, Argv::Strs(words)).unwrap();
            core.editor
                .modal
                .field_edit
                .as_mut()
                .unwrap()
                .set_cursor(at);
        };
        go(&mut session.core);
        let ((), usage) = common::measure(|| go(&mut session.core));
        assert_eq!(usage.allocations, 0, "{name} {usage:?}"); // measured 0
    }
}

#[test]
fn a_field_motions_range_allocates_nothing() {
    let (session, registry) = big_session();
    let operator = registry.resolve("field_change");
    for &(name, words) in MOTIONS {
        let motion = registry.resolve(name).unwrap();
        let span = || {
            cmd::motion_range(
                &session.core,
                &registry,
                motion,
                operator,
                Some(3),
                Argv::Strs(words),
            )
            .unwrap()
        };
        span();
        let (_, usage) = common::measure(span);
        assert_eq!(usage.allocations, 0, "{name} {usage:?}"); // measured 0
    }
}
