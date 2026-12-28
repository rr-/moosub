//! The grid's commands that move the cursor or the selection by count, and
//! `request_quit`. Going to a line by its number is Lua: the repo's
//! `commands/navigation.lua`.

use crate::cmd::ArgError;
use crate::cmd::{
    Argv, CommandError, CommandResult, Cx, Edit, Handler, ParseArgs, Registry, Spec, Top, TopLevel,
    no_args,
};

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<GotoCounted>()?;
    registry.register_all([
        (
            Spec::new("swap_selection_ends")
                .describe("swap the active end of the current selection"),
            Handler::edit(Selecting::SwapEnds),
        ),
        (
            Spec::new("toggle_current_selection")
                .describe("toggle whether the current subtitle line is selected"),
            Handler::edit(Selecting::ToggleCurrent),
        ),
    ])?;
    registry.add::<RequestQuit>()?;
    Ok(())
}

/// Line `number` (1-based) as an index, clamped at the first line.
fn index_of(number: i64) -> usize {
    usize::try_from(number.saturating_sub(1)).unwrap_or(0)
}

/// Goes to line `index`, or says there are no lines.
fn go(cx: &mut Cx<'_>, index: usize) -> Result<bool, CommandError> {
    let (document, editor, _) = cx.parts();
    let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
    if subs.is_empty() {
        editor.flash("No subtitles");
        return Ok(false);
    }
    subs.set_current(Some(index));
    editor.clear_flash();
    Ok(true)
}

/// `goto_counted_subtitle`: `12<enter>` goes to line 12.
#[derive(Default)]
struct GotoCounted;

command!(
    GotoCounted,
    AsEdit,
    "goto_counted_subtitle",
    "move to the subtitle line at the given count"
);

no_args!(GotoCounted);

impl Edit for GotoCounted {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, (): ()) -> CommandResult {
        match count {
            Some(count) => go(cx, index_of(i64::from(count))).map(drop),
            None => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Selecting {
    SwapEnds,
    ToggleCurrent,
}

impl ParseArgs for Selecting {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        no_args(argv)
    }
}

impl Edit for Selecting {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let subs = &mut cx.document()?.subs;
        match self {
            Self::SwapEnds => {
                let Some(selection) = &mut subs.selection else {
                    return Ok(());
                };
                selection.swap_ends();
                let active = selection.active;
                subs.set_current(Some(active));
            }
            Self::ToggleCurrent => subs.toggle_current_in_selection(),
        }
        Ok(())
    }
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
    use crate::cmd::{self, Argv};
    use crate::document::{Selection, SubsNamespace};
    use crate::session::Core;

    fn subs(core: &mut Core) -> &mut SubsNamespace {
        &mut core.documents.active_mut().unwrap().document.subs
    }

    fn selected(core: &mut Core) -> Option<Vec<usize>> {
        let selection = subs(core).selection.as_ref()?;
        Some(selection.ordered_indices().to_vec())
    }

    #[test]
    fn goto_counted_subtitle_goes_to_the_count() {
        let (mut core, registry) = setup(5);
        let id = registry.resolve("goto_counted_subtitle").unwrap();
        cmd::run(&mut core, &registry, id, None, Argv::NONE).unwrap();
        assert_eq!(subs(&mut core).current_sub(), Some(0));
        cmd::run(&mut core, &registry, id, Some(4), Argv::NONE).unwrap();
        assert_eq!(subs(&mut core).current_sub(), Some(3));
    }

    #[test]
    fn swap_selection_ends_moves_to_the_other_end() {
        let (mut core, registry) = setup(5);
        ex(&mut core, &registry, "swap_selection_ends");
        assert_eq!(subs(&mut core).current_sub(), Some(0));
        subs(&mut core).selection = Some(Selection::range(1, 3));
        subs(&mut core).set_current(Some(3));
        ex(&mut core, &registry, "swap_selection_ends");
        assert_eq!(subs(&mut core).current_sub(), Some(1));
        assert_eq!(subs(&mut core).selection.as_ref().unwrap().active, 1);
    }

    #[test]
    fn toggle_current_selection_toggles_the_current_line() {
        let (mut core, registry) = setup(3);
        subs(&mut core).set_current(Some(1));
        ex(&mut core, &registry, "toggle_current_selection");
        assert_eq!(selected(&mut core), Some(vec![1]));
        ex(&mut core, &registry, "toggle_current_selection");
        assert_eq!(selected(&mut core), None);
    }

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
