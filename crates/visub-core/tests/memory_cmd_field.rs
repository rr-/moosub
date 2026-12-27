//! Memory budgets for the field editor's commands and text-mode keys
//! (round "field").
//!
//! Typing into a field allocates nothing once its buffer has room, a key
//! that edits the field and writes it back costs about one line, not the
//! document, and a yank reuses the clipboard's storage. Each budget sits
//! at or a little above the number measured when it was written (noted
//! beside it).

mod common;

use std::sync::Arc;

use visub_core::cmd::{Registry, builtin};
use visub_core::document::{Document, SubsNamespace, SubtitleLine};
use visub_core::field_edit::{CursorAt, FieldEdit, FieldName};
use visub_core::input::dispatch_key;
use visub_core::keymap::load_keymap;
use visub_core::session::{Core, Session};
use visub_core::state::VimMode;

install!();

const LINES: usize = 10_000;

const BINDINGS: &str = "\
text_normal x delete_character
text_normal i enter_insert --before
text_normal yy field_yank_line
text_insert <esc> exit_to_text_normal
";

fn big_session() -> (Session, Registry) {
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    let keymap = load_keymap(BINDINGS, "bindings.txt", &registry).unwrap();
    let mut session = Session::new(Core::default());
    session.core.editor.keymap = Arc::new(keymap);
    let mut document = Document::new();
    document.subs = SubsNamespace::new(
        (0..LINES)
            .map(|i| SubtitleLine::with_text(&format!("{i:05} the quick brown fox")))
            .collect(),
    );
    document.subs.set_current(Some(LINES / 2));
    session.core.open(document);
    let subs = &mut session.core.documents.active_mut().unwrap().document.subs;
    let mut edit = FieldEdit::start(subs, FieldName::Text, false, CursorAt::End).unwrap();
    edit.set_cursor(0);
    session.core.editor.modal.field_edit = Some(edit);
    session.core.editor.modal.mode = VimMode::TextNormal;
    session.pump().unwrap();
    (session, registry)
}

fn press(session: &mut Session, registry: &Registry, key: &str) {
    dispatch_key(&mut session.core, registry, key).unwrap();
}

#[test]
fn typing_into_a_field_allocates_nothing() {
    let (mut session, registry) = big_session();
    press(&mut session, &registry, "i");
    // warm: the buffer grows room for what is typed below
    for _ in 0..8 {
        press(&mut session, &registry, "a");
    }
    session.pump().unwrap();
    let ((), usage) = common::measure(|| press(&mut session, &registry, "b"));
    // measured 0 allocations
    assert_eq!(usage.allocations, 0, "{usage:?}");
}

#[test]
fn a_key_that_edits_the_field_costs_a_line_not_the_document() {
    let (mut session, registry) = big_session();
    press(&mut session, &registry, "x");
    session.pump().unwrap();
    let ((), usage) = common::measure(|| press(&mut session, &registry, "x"));
    // measured peak 400, retained 400 (the undo step), 4 allocations
    assert!(usage.peak <= 512, "{usage:?}");
    assert!(usage.retained <= 512, "{usage:?}");
    assert!(usage.allocations <= 6, "{usage:?}");
}

#[test]
fn a_yank_reuses_the_clipboard() {
    let (mut session, registry) = big_session();
    press(&mut session, &registry, "y");
    press(&mut session, &registry, "y");
    session.pump().unwrap();
    press(&mut session, &registry, "y");
    let ((), usage) = common::measure(|| press(&mut session, &registry, "y"));
    assert_eq!(
        session.core.editor.clipboard.text(),
        "05000 the quick brown fox\n"
    );
    // measured peak 82, retained 0, 4 allocations
    assert!(usage.peak <= 128, "{usage:?}");
    assert!(usage.allocations <= 6, "{usage:?}");
    assert_eq!(usage.retained, 0, "{usage:?}");
}
