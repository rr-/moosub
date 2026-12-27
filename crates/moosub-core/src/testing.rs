//! Fakes for tests, this crate's and those of the crates above it: a
//! media backend made of arithmetic, a media host over it, and a core with
//! a video open. Not for the app.

pub mod fake_media;
pub mod hub;
pub mod machine;

use crate::cmd::{Registry, builtin, ex};
use crate::document::{Document, SubsNamespace, SubtitleLine};
use crate::session::Core;

/// A core with a document of `lines` lines, texts `0`, `1`..., and every
/// built-in command.
pub fn setup(lines: usize) -> (Core, Registry) {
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
pub fn ex(core: &mut Core, registry: &Registry, line: &str) {
    if let Err(error) = ex::execute(core, registry, line) {
        core.editor.flash(error.to_string());
    }
}
