//! `start_field_edit`: Python's `StartFieldEditCommand` and
//! `FieldEditController.start_edit`, which open the field editor on the
//! current line (and on every selected one).

use crate::cmd::ArgError;
use crate::cmd::grid::args::words;
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry};
use crate::field_edit::{CursorAt, FieldEdit, FieldName};
use crate::state::VimMode;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<StartFieldEdit>()?;
    Ok(())
}

/// What `start_field_edit FIELD [--clear] [--cursor start|end] [--normal]`
/// asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Start {
    field: FieldName,
    clear: bool,
    at: CursorAt,
    /// Stay in text normal mode instead of inserting.
    normal: bool,
}

#[derive(Default)]
struct StartFieldEdit;

command!(
    StartFieldEdit,
    AsEdit,
    "start_field_edit",
    "begin editing a subtitle field"
);

impl ParseArgs for StartFieldEdit {
    type Args<'a> = Start;

    fn parse(&self, argv: Argv<'_>) -> Result<Start, ArgError> {
        const CLEAR: usize = 0;
        const NORMAL: usize = 1;
        const CURSOR: usize = 2;
        let words = words(argv, ["--clear", "--normal", "--cursor="], 1)?;
        let at = match words.value(CURSOR) {
            None | Some("end") => CursorAt::End,
            Some("start") => CursorAt::Start,
            Some(other) => {
                return Err(ArgError::Invalid(format!(
                    "--cursor takes start or end, not {other}"
                )));
            }
        };
        Ok(Start {
            field: words
                .required(0, "a field: text, note, actor or style")?
                .parse()
                .map_err(ArgError::Invalid)?,
            clear: words.has(CLEAR),
            at,
            normal: words.has(NORMAL),
        })
    }
}

impl Edit for StartFieldEdit {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, start: Start) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let Some(document) = document else {
            return Ok(());
        };
        let Some(edit) = FieldEdit::start(&mut document.subs, start.field, start.clear, start.at)
        else {
            return Ok(());
        };
        editor.modal.field_edit = Some(edit);
        editor.enter_text_insert_mode();
        if start.normal {
            editor.set_mode(VimMode::TextNormal);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::cmd::ex;
    use crate::cmd::testing::setup;
    use crate::state::VimMode;

    #[test]
    fn it_edits_the_current_line_from_its_end() {
        let (mut core, registry) = setup(2);
        ex::execute(&mut core, &registry, "start_field_edit text").unwrap();
        assert_eq!(core.editor.modal.mode, VimMode::TextInsert);
        let edit = core.editor.modal.field_edit.as_ref().unwrap();
        assert_eq!((edit.buffer(), edit.cursor()), ("0", 1));
    }

    #[test]
    fn it_can_clear_start_at_the_start_and_stay_in_normal_mode() {
        let (mut core, registry) = setup(1);
        let line = "start_field_edit text --cursor=start --normal";
        ex::execute(&mut core, &registry, line).unwrap();
        assert_eq!(core.editor.modal.mode, VimMode::TextNormal);
        assert_eq!(core.editor.modal.field_edit.as_ref().unwrap().cursor(), 0);
        ex::execute(&mut core, &registry, "start_field_edit text --clear").unwrap();
        assert_eq!(core.editor.modal.field_edit.as_ref().unwrap().buffer(), "");
    }

    #[test]
    fn an_unknown_field_is_refused() {
        let (mut core, registry) = setup(1);
        assert!(ex::execute(&mut core, &registry, "start_field_edit colour").is_err());
        assert!(ex::execute(&mut core, &registry, "start_field_edit --foo text").is_err());
        assert!(core.editor.modal.field_edit.is_none());
    }
}
