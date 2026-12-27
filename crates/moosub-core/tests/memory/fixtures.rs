//! The session every memory test builds: a big document, the built-in
//! commands, one pump so nothing is pending.

use moosub_core::cmd::{Registry, builtin};
use moosub_core::document::{Document, SubsNamespace, SubtitleLine};
use moosub_core::session::{Core, Session};

/// The built-in commands.
pub(crate) fn registry() -> Registry {
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    registry
}

/// A session with one document of `lines`, line `current` current, after
/// one pump.
pub(crate) fn session(lines: impl IntoIterator<Item = SubtitleLine>, current: usize) -> Session {
    let mut session = Session::new(Core::default());
    let mut document = Document::new();
    document.subs = SubsNamespace::new(lines.into_iter().collect());
    document.subs.set_current(Some(current));
    session.core.open(document);
    session.pump().unwrap();
    session
}

/// [`session`] and the built-in commands.
pub(crate) fn setup(
    lines: impl IntoIterator<Item = SubtitleLine>,
    current: usize,
) -> (Session, Registry) {
    (session(lines, current), registry())
}
