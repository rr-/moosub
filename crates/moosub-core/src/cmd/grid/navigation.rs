//! `request_quit`. The commands that go to a line by its number or move the
//! selection's ends are Lua: the repo's `commands/navigation.lua`.

use crate::cmd::{CommandError, CommandResult, Registry, Top, TopLevel};

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<RequestQuit>()?;
    Ok(())
}

/// Port of `session.py`'s `UNSAVED_CHANGES_MESSAGE_QA_HINT`.
const UNSAVED_CHANGES: &str = "Unsaved changes (add ! to :qa to override)";

/// `request_quit`: top level, as it asks every open document's history.
#[derive(Default)]
struct RequestQuit;

command!(
    RequestQuit,
    AsTopLevel,
    "request_quit",
    "quit the app, refusing if there are unsaved changes"
);

no_args!(RequestQuit);

impl TopLevel for RequestQuit {
    fn run(&self, top: Top<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let core = top.core;
        if core.documents.iter().any(|open| open.history.is_modified()) {
            core.editor.flash(UNSAVED_CHANGES);
            return Ok(());
        }
        core.editor.quit_requested = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::cmd::grid::testing::ex;
    use crate::cmd::testing::setup;

    #[test]
    fn request_quit_refuses_unsaved_changes() {
        let (mut core, registry) = setup(2);
        ex(&mut core, &registry, "request_quit");
        assert!(core.editor.quit_requested);

        let (mut core, registry) = setup(2);
        ex(&mut core, &registry, "s/^/x/");
        ex(&mut core, &registry, "request_quit");
        assert!(!core.editor.quit_requested);
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Unsaved changes (add ! to :qa to override)")
        );
    }
}
