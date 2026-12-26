//! Helpers the command modules' tests share.

use crate::cmd::{Registry, builtin, ex};
use crate::document::{Document, SubsNamespace, SubtitleLine};
use crate::session::Core;

/// A core with a document of `lines` lines, texts `0`, `1`..., and every
/// built-in command.
pub(crate) fn setup(lines: usize) -> (Core, Registry) {
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    let mut document = Document::new();
    document.subs = SubsNamespace::new(
        (0..lines)
            .map(|i| SubtitleLine::with_text(&i.to_string()))
            .collect(),
    );
    let mut core = Core::default();
    core.open(document);
    (core, registry)
}

/// Runs ex `line`, flashing its error as the frontend would.
pub(crate) fn ex(core: &mut Core, registry: &Registry, line: &str) {
    if let Err(error) = ex::execute(core, registry, line) {
        core.editor.flash(error.to_string());
    }
}

/// The active document's texts.
pub(crate) fn texts(core: &Core) -> Vec<String> {
    let subs = &core.documents.active().unwrap().document.subs;
    subs.iter().map(|line| line.text.clone()).collect()
}

// test_undo_commands.py
