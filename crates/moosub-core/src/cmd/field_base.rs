//! What the field editor's commands and motions share, with the parts of
//! `FieldEditController` that write the edit back. The `field` and
//! `field_motion` modules build on it.
//!
//! Python's `FieldCommand` is a base class; here it is [`spec`] (hidden
//! from the ex line, a count of at least 1). Its `nargs="*"` is a parse
//! that returns its [`Argv`](crate::cmd::Argv) as is.

use std::ops::Range;

use crate::cmd::ArgError;
use crate::cmd::{CommandError, CommandResult, Cx, Spec};
use crate::document::SubsNamespace;
use crate::field_edit::{FieldEdit, FieldName};
use crate::merged_edit::reopen;
use crate::session::{Core, OpenDocument};
use crate::state::VimMode;

/// A field command's spec: only a binding runs it, since it means
/// nothing outside a field edit, and it always gets a count.
pub(super) fn spec(name: &str, description: &str) -> Spec {
    Spec::new(name)
        .describe(description)
        .hidden()
        .requires_count()
}

/// Whether a direction word (`1`, `-1`) goes backward. No word goes
/// forward.
pub(super) fn backward(word: Option<&str>) -> Result<bool, ArgError> {
    match word {
        None | Some("1") => Ok(false),
        Some("-1") => Ok(true),
        Some(word) => Err(ArgError::Invalid(format!(
            "direction must be 1 or -1, not {word}"
        ))),
    }
}

/// A text object's [`FieldMotion::navigate`](crate::cmd::FieldMotion::navigate)
/// (Python's `_navigate_text_object`): in text visual mode it selects
/// `range`, else it goes to its start; `false` for no range.
pub(super) fn navigate_text_object(
    edit: &mut FieldEdit,
    mode: VimMode,
    range: Option<Range<usize>>,
) -> bool {
    let Some(range) = range.map(|range| edit.char_range(range)) else {
        return false;
    };
    if mode == VimMode::TextVisual {
        edit.set_visual_anchor(Some(range.start));
        let last = edit.prev_boundary(range.end).max(range.start);
        edit.place_cursor(last);
    } else {
        edit.set_cursor(range.start);
    }
    true
}

/// [`navigate_text_object`] for a word object, which grows a visual
/// selection of more than one character instead, as in vim (`v iw iw`
/// takes the blanks after the word too): `range_at` spans the object
/// from the character after the selection, and the selection reaches to
/// its end.
pub(super) fn grow_text_object(
    edit: &mut FieldEdit,
    mode: VimMode,
    range_at: impl Fn(&FieldEdit) -> Option<Range<usize>>,
) -> bool {
    let selection = edit.selection().filter(|selection| {
        mode == VimMode::TextVisual && edit.next_boundary(selection.start) < selection.end
    });
    let Some(selection) = selection else {
        return navigate_text_object(edit, mode, range_at(edit));
    };
    let cursor = edit.cursor();
    edit.place_cursor(selection.end);
    let grown = (selection.end < edit.buffer().len())
        .then(|| range_at(edit))
        .flatten();
    edit.place_cursor(cursor);
    let Some(grown) = grown.filter(|grown| grown.end > selection.end) else {
        return false;
    };
    navigate_text_object(edit, mode, Some(selection.start..grown.end))
}

/// The field being edited and the active document's lines, for a command
/// that changes both; `None` when no field is being edited (Python's
/// `require_field_edit` asserts instead).
#[expect(dead_code, reason = "the field and field_motion modules are its users")]
pub(super) fn parts<'c>(
    cx: &'c mut Cx<'_>,
) -> Result<Option<(&'c mut FieldEdit, &'c mut SubsNamespace)>, CommandError> {
    let (document, editor, _) = cx.parts();
    let document = document.ok_or(CommandError::NoDocument)?;
    Ok(editor
        .modal
        .field_edit
        .as_mut()
        .map(|edit| (edit, &mut document.subs)))
}

/// Writes what was typed into the field's lines, inside the running
/// command's undo step, and clears the flash when it changed anything
/// (`FieldEditController.commit`).
pub(super) fn commit(cx: &mut Cx<'_>) -> CommandResult {
    let (document, editor, _) = cx.parts();
    let document = document.ok_or(CommandError::NoDocument)?;
    if editor
        .modal
        .field_edit
        .as_mut()
        .is_some_and(|edit| edit.commit(&mut document.subs))
    {
        editor.clear_flash();
    }
    Ok(())
}

/// What a click on another line does to text normal mode's edit: it
/// follows to line `index`, in the same field (`open_on_line`). Nothing
/// happens in any other mode, or with no edit open.
pub fn reopen_field_edit(cx: &mut Cx<'_>, index: usize) -> CommandResult {
    let editor = cx.editor();
    if editor.modal.mode != VimMode::TextNormal {
        return Ok(());
    }
    match editor.modal.field_edit.as_ref().map(|edit| edit.field) {
        Some(field) => open_on_line(cx, index, field),
        None => Ok(()),
    }
}

/// Makes `index` the current line and opens the edit on its `field`, for a
/// command that jumps to a text on another line (Python's
/// `Editor.sync_merged_edit` after `subs.set_current`). What was typed
/// into the old line is written back first, in the running command's undo
/// step. Only normal mode follows the current line, as in Python: in any
/// other mode the line changes and the edit stays where it was.
pub(super) fn open_on_line(cx: &mut Cx<'_>, index: usize, field: FieldName) -> CommandResult {
    let following = matches!(
        cx.editor().modal.mode,
        VimMode::Normal | VimMode::TextNormal
    );
    if following {
        commit(cx)?;
    }
    let (document, editor, _) = cx.parts();
    let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
    subs.set_current(Some(index));
    if following {
        editor.modal.normal_field = field;
    }
    if following && !subs.is_empty() {
        let at = subs.current_sub().unwrap_or(0);
        match &mut editor.modal.field_edit {
            Some(edit) => edit.reopen(subs, field, at),
            None => {
                editor.modal.field_edit = Some(FieldEdit::new(
                    field,
                    at,
                    field.get(subs.line(at)).to_owned(),
                    0,
                ));
            }
        }
        editor.set_mode(VimMode::TextNormal);
    }
    Ok(())
}

/// Leaves for normal mode, which is a text edit of the current line
/// (Python's `enter_normal_mode`): `fresh` drops the old edit first, so
/// the cursor starts at the line's start, else it is kept. What was typed
/// is the caller's to write first.
pub(super) fn enter_normal(cx: &mut Cx<'_>, fresh: bool) {
    let (document, editor, _) = cx.parts();
    if fresh {
        editor.modal.field_edit = None;
    }
    editor.enter_normal_mode();
    reopen(document.map(|open| &mut open.subs), editor, true);
}

/// Fills a pending `r` (or visual `r`) with `character` and writes it
/// back in one undo step, then leaves for text normal mode: Python's
/// `FieldEditController.handle_replace`. `false` when nothing was
/// replaced; a visual replace leaves the mode all the same.
pub(crate) fn replace_pending(core: &mut Core, character: char) -> bool {
    let editor = &mut core.editor;
    let Some(edit) = editor.modal.field_edit.as_mut() else {
        return false;
    };
    let visual = edit.pending_replace_visual;
    let (replaced, committed) = match core.documents.active_mut() {
        Some(OpenDocument {
            document, history, ..
        }) => history.dispatch_with(document, None, |document, _| {
            let replaced = edit.replace_pending(character);
            (replaced, replaced && edit.commit(&mut document.subs))
        }),
        None => (false, false),
    };
    if committed {
        editor.clear_flash();
    }
    if replaced || visual {
        editor.set_mode(VimMode::TextNormal);
    }
    replaced
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::testing;
    use crate::cmd::{Argv, Edit, Handler, ParseArgs, Spec, run};
    use crate::field_edit::CursorAt;

    /// `open <line> <field>`, to run `open_on_line` inside a command.
    struct Open;

    impl ParseArgs for Open {
        type Args<'a> = (usize, FieldName);

        fn parse<'a>(&self, argv: Argv<'a>) -> Result<Self::Args<'a>, ArgError> {
            let line = argv.get(0).and_then(|word| word.parse().ok());
            let field = argv.get(1).and_then(|word| word.parse().ok());
            line.zip(field)
                .ok_or_else(|| ArgError::Invalid("open LINE FIELD".to_owned()))
        }
    }

    impl Edit for Open {
        fn run(
            &self,
            cx: &mut Cx<'_>,
            _: Option<u32>,
            (line, field): Self::Args<'_>,
        ) -> CommandResult {
            open_on_line(cx, line, field)
        }
    }

    fn open(core: &mut Core, registry: &crate::cmd::Registry, words: &[&str]) {
        let id = registry.resolve("open").unwrap();
        run(core, registry, id, None, Argv::Strs(words)).unwrap();
    }

    fn edit_line(core: &mut Core, text: &str, cursor: usize) {
        let subs = &mut core.documents.active_mut().unwrap().document.subs;
        let mut edit = FieldEdit::start(subs, FieldName::Text, true, CursorAt::End).unwrap();
        edit.insert_text(text);
        edit.set_cursor(cursor);
        core.editor.modal.field_edit = Some(edit);
    }

    #[test]
    fn a_field_spec_is_hidden_and_counted() {
        let spec = spec("word", "next word");
        assert!(!spec.ex_visible && spec.requires_count);
    }

    #[test]
    fn a_text_object_selects_in_visual_mode_and_goes_to_its_start_else() {
        let mut edit = FieldEdit::new(FieldName::Text, 0, "a ñb c".into(), 0);
        assert!(navigate_text_object(
            &mut edit,
            VimMode::TextVisual,
            Some(2..5)
        ));
        assert_eq!((edit.visual_anchor(), edit.cursor()), (Some(2), 4));
        assert!(navigate_text_object(
            &mut edit,
            VimMode::TextNormal,
            Some(3..5)
        ));
        assert_eq!(edit.cursor(), 2);
        assert!(!navigate_text_object(&mut edit, VimMode::TextNormal, None));
    }

    #[test]
    fn opening_on_another_line_writes_back_and_follows_it() {
        let (mut core, mut registry) = testing::setup(3);
        registry
            .register(Spec::new("open").hidden(), Handler::edit(Open))
            .unwrap();
        edit_line(&mut core, "typed", 2);
        core.editor.modal.mode = VimMode::TextNormal;
        open(&mut core, &registry, &["2", "note"]);
        let subs = &core.documents.active().unwrap().document.subs;
        assert_eq!(
            (subs.current_sub(), subs.line(0).text.as_str()),
            (Some(2), "typed")
        );
        let edit = core.editor.modal.field_edit.as_ref().unwrap();
        assert_eq!(
            (edit.field, edit.subtitle_index, edit.buffer()),
            (FieldName::Note, 2, "")
        );
        assert_eq!(core.editor.modal.mode, VimMode::TextNormal);
        testing::ex(&mut core, &registry, "undo");
        assert_eq!(testing::texts(&core), ["0", "1", "2"]);
    }

    #[test]
    fn opening_outside_the_normal_modes_only_moves_the_line() {
        let (mut core, mut registry) = testing::setup(3);
        registry
            .register(Spec::new("open").hidden(), Handler::edit(Open))
            .unwrap();
        edit_line(&mut core, "typed", 2);
        core.editor.modal.mode = VimMode::TextInsert;
        open(&mut core, &registry, &["1", "text"]);
        let subs = &core.documents.active().unwrap().document.subs;
        assert_eq!(subs.current_sub(), Some(1));
        let edit = core.editor.modal.field_edit.as_ref().unwrap();
        assert_eq!((edit.subtitle_index, edit.buffer()), (0, "typed"));
    }

    #[test]
    fn direction_words_parse() {
        assert_eq!(backward(None), Ok(false));
        assert_eq!(backward(Some("1")), Ok(false));
        assert_eq!(backward(Some("-1")), Ok(true));
        assert!(backward(Some("2")).is_err());
    }

    #[test]
    fn a_replace_writes_back_in_one_undo_step() {
        let (mut core, registry) = testing::setup(1);
        edit_line(&mut core, "abcd", 1);
        core.editor.modal.mode = VimMode::TextNormal;
        core.editor
            .modal
            .field_edit
            .as_mut()
            .unwrap()
            .pending_replace_count = Some(2);
        assert!(replace_pending(&mut core, 'x'));
        assert_eq!(testing::texts(&core), ["axxd"]);
        testing::ex(&mut core, &registry, "undo");
        assert_eq!(testing::texts(&core), ["0"]);
    }

    #[test]
    fn a_visual_replace_leaves_visual_mode_even_when_it_replaces_nothing() {
        let (mut core, _) = testing::setup(1);
        edit_line(&mut core, "", 0);
        core.editor.modal.mode = VimMode::TextVisual;
        core.editor
            .modal
            .field_edit
            .as_mut()
            .unwrap()
            .pending_replace_visual = true;
        assert!(!replace_pending(&mut core, 'x'));
        assert_eq!(core.editor.modal.mode, VimMode::TextNormal);
        assert!(!replace_pending(&mut core, 'x'));
    }
}
