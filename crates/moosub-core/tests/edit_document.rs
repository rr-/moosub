//! `edit_document`: an undo step on a document by key, active or not.

use moosub_core::cmd::{CommandError, edit_document};
use moosub_core::document::{Document, SubtitleLine};
use moosub_core::session::Core;

fn document(text: &str) -> Document {
    let mut document = Document::new();
    document.subs.set_lines([SubtitleLine::with_text(text)]);
    document
}

fn keys(core: &Core) -> Vec<u64> {
    core.documents.iter().map(|open| open.key).collect()
}

fn texts(core: &Core) -> Vec<String> {
    let lines = core.documents.iter().map(|open| open.document.subs.line(0));
    lines.map(|line| line.text.clone()).collect()
}

#[test]
fn edits_a_document_that_is_not_active() {
    let mut core = Core::default();
    core.open(document("first"));
    core.open(document("second"));
    let keys = keys(&core);
    assert_ne!(keys[0], keys[1]);
    // the second is active; the first is the one edited
    let edited = edit_document(&mut core, keys[0], |cx| {
        assert_eq!(cx.document_key(), Some(keys[0]));
        cx.document()?.subs.line_mut(0).text = "changed".to_owned();
        Ok(())
    });
    assert!(edited.is_ok());
    assert_eq!(texts(&core), ["changed", "second"]);
    // a failure comes back as the error
    let failed = edit_document(&mut core, keys[0], |_| {
        Err(CommandError::Failed("no".to_owned()))
    });
    assert!(failed.is_err());
}

#[test]
fn a_closed_document_cannot_be_edited() {
    let mut core = Core::default();
    core.open(document("only"));
    let result = edit_document(&mut core, 9999, |_| Ok(()));
    assert!(matches!(result, Err(CommandError::NoDocument)));
}
