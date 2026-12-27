//! The grid's commands that move the cursor or the selection by number,
//! and `request_quit`.

use crate::cmd::field_base::open_on_line;
use crate::cmd::grid::args::{number, words};
use crate::cmd::{
    Argv, CommandError, CommandResult, Cx, Edit, Handler, ParseArgs, Spec, Top, TopLevel, no_args,
};
use crate::state::VimMode;

pub(super) fn commands() -> [(Spec, Handler); 6] {
    [
        (
            Spec::new("goto_subtitle_number")
                .describe("move to the subtitle line at the given 1-based number"),
            Handler::edit(GotoNumber { select: false }),
        ),
        (
            Spec::new("select_subtitle_number")
                .describe("move to and select the subtitle line at the given 1-based number"),
            Handler::edit(GotoNumber { select: true }),
        ),
        (
            Spec::new("goto_counted_subtitle")
                .describe("move to the subtitle line at the given count"),
            Handler::edit(GotoCounted),
        ),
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
        (
            Spec::new("request_quit")
                .describe("quit the app, refusing if there are unsaved changes"),
            Handler::top_level(RequestQuit),
        ),
    ]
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

/// `goto_subtitle_number N`, or with `select`, `select_subtitle_number
/// N [--toggle]`: that one drops the selection, or toggles the line in it.
struct GotoNumber {
    select: bool,
}

impl ParseArgs for GotoNumber {
    type Args<'a> = (i64, bool);

    fn parse(&self, argv: Argv<'_>) -> Result<(i64, bool), String> {
        let words = words(argv, ["--toggle"], 1)?;
        if words.has(0) && !self.select {
            return Err("unknown option: --toggle".to_owned());
        }
        Ok((number(words.required(0, "a number")?)?, words.has(0)))
    }
}

impl Edit for GotoNumber {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (number, toggle): (i64, bool)) -> CommandResult {
        let index = index_of(number);
        if !go(cx, index)? || !self.select {
            return Ok(());
        }
        // A click takes text normal mode's edit along (Python's
        // `sync_merged_edit`).
        if cx.editor().mode == VimMode::TextNormal
            && let Some(field) = cx.editor().field_edit.as_ref().map(|edit| edit.field)
        {
            open_on_line(cx, index, field)?;
        }
        let subs = &mut cx.document()?.subs;
        if toggle {
            subs.toggle_current_in_selection();
        } else {
            subs.selection = None;
        }
        Ok(())
    }
}

/// `goto_counted_subtitle`: `12<enter>` goes to line 12.
struct GotoCounted;

impl ParseArgs for GotoCounted {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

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

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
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
struct RequestQuit;

impl ParseArgs for RequestQuit {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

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
    use crate::field_edit::{CursorAt, FieldEdit, FieldName};
    use crate::session::Core;
    use crate::state::VimMode;

    fn subs(core: &mut Core) -> &mut SubsNamespace {
        &mut core.documents.active_mut().unwrap().document.subs
    }

    fn selected(core: &mut Core) -> Option<Vec<usize>> {
        let selection = subs(core).selection.as_ref()?;
        Some(selection.ordered_indices().to_vec())
    }

    // test_grid_commands.py

    #[test]
    fn select_subtitle_number_goes_there_and_drops_the_selection() {
        let (mut core, registry) = setup(4);
        ex(&mut core, &registry, "select_subtitle_number 1 --toggle");
        ex(&mut core, &registry, "select_subtitle_number 3 --toggle");
        assert_eq!(selected(&mut core), Some(vec![0, 2]));
        ex(&mut core, &registry, "select_subtitle_number 2");
        assert_eq!(subs(&mut core).current_sub(), Some(1));
        assert_eq!(selected(&mut core), None);
    }

    #[test]
    fn select_subtitle_number_takes_a_text_normal_edit_along() {
        let (mut core, registry) = setup(3);
        let mut edit = FieldEdit::start(subs(&mut core), FieldName::Text, false, CursorAt::End);
        edit.as_mut().unwrap().insert_text("typed");
        core.editor.field_edit = edit;
        core.editor.mode = VimMode::TextNormal;
        ex(&mut core, &registry, "select_subtitle_number 3");
        assert_eq!(subs(&mut core).line(0).text, "0typed");
        let edit = core.editor.field_edit.as_ref().unwrap();
        assert_eq!((edit.subtitle_index, edit.buffer()), (2, "2"));
        assert_eq!(core.editor.mode, VimMode::TextNormal);
    }

    #[test]
    fn select_subtitle_number_toggles_lines_in_and_out() {
        let (mut core, registry) = setup(4);
        let steps: [(&str, &[usize]); 3] = [("2", &[1]), ("3", &[1, 2]), ("2", &[2])];
        for (number, expected) in steps {
            ex(
                &mut core,
                &registry,
                &format!("select_subtitle_number {number} --toggle"),
            );
            assert_eq!(selected(&mut core).as_deref(), Some(expected), "{number}");
        }
    }

    #[test]
    fn goto_subtitle_number_keeps_the_selection_and_clamps() {
        let (mut core, registry) = setup(4);
        subs(&mut core).selection = Some(Selection::range(0, 1));
        core.editor.flash("old");
        ex(&mut core, &registry, "goto_subtitle_number 3");
        assert_eq!(subs(&mut core).current_sub(), Some(2));
        assert_eq!(selected(&mut core), Some(vec![0, 1]));
        assert_eq!(core.editor.flash, None);
        for (number, index) in [("0", 0), ("99", 3), ("-4", 0)] {
            ex(
                &mut core,
                &registry,
                &format!("goto_subtitle_number {number}"),
            );
            assert_eq!(subs(&mut core).current_sub(), Some(index), "{number}");
        }
        ex(&mut core, &registry, "goto_subtitle_number x");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("goto_subtitle_number: not a number: x")
        );
    }

    #[test]
    fn goto_without_lines_says_so() {
        let (mut core, registry) = setup(0);
        ex(&mut core, &registry, "goto_subtitle_number 1");
        assert_eq!(core.editor.flash.as_deref(), Some("No subtitles"));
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
        ex(&mut core, &registry, "toggle_comment");
        ex(&mut core, &registry, "request_quit");
        assert!(!core.editor.quit_requested);
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Unsaved changes (add ! to :qa to override)")
        );
    }
}
