//! What the field editor's commands and motions share: a port of
//! `bubblesub2/commands/field_base.py` and the parts of
//! `FieldEditController` (`bubblesub2/field_edit.py`) that write the edit
//! back. The `field` and `field_motion` modules build on it.
//!
//! Python's `FieldCommand` is a base class; here it is [`spec`] (hidden
//! from the ex line, a count of at least 1). Its `nargs="*"` is a parse
//! that returns its [`Argv`](crate::cmd::Argv) as is.

use std::ops::Range;

use crate::cmd::{CommandError, CommandResult, Cx, Spec};
use crate::document::SubsNamespace;
use crate::field_edit::FieldEdit;
use crate::session::{Core, OpenDocument};
use crate::state::VimMode;

/// A field command's spec: only a binding runs it, since it means
/// nothing outside a field edit, and it always gets a count.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the field and field_motion modules are its users")
)]
pub(super) fn spec(name: &str, description: &str) -> Spec {
    Spec::new(name)
        .describe(description)
        .hidden()
        .requires_count()
}

/// Whether a direction word (`1`, `-1`) goes backward. No word goes
/// forward.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the field and field_motion modules are its users")
)]
pub(super) fn backward(word: Option<&str>) -> Result<bool, String> {
    match word {
        None | Some("1") => Ok(false),
        Some("-1") => Ok(true),
        Some(word) => Err(format!("direction must be 1 or -1, not {word}")),
    }
}

/// A text object's [`FieldMotion::navigate`](crate::cmd::FieldMotion::navigate)
/// (Python's `_navigate_text_object`): in text visual mode it selects
/// `range`, else it goes to its start; `false` for no range.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the field and field_motion modules are its users")
)]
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
        .field_edit
        .as_mut()
        .map(|edit| (edit, &mut document.subs)))
}

/// Writes what was typed into the field's lines, inside the running
/// command's undo step, and clears the flash when it changed anything
/// (`FieldEditController.commit`).
#[expect(dead_code, reason = "the field and field_motion modules are its users")]
pub(super) fn commit(cx: &mut Cx<'_>) -> CommandResult {
    let (document, editor, _) = cx.parts();
    let document = document.ok_or(CommandError::NoDocument)?;
    if editor
        .field_edit
        .as_mut()
        .is_some_and(|edit| edit.commit(&mut document.subs))
    {
        editor.clear_flash();
    }
    Ok(())
}

/// Fills a pending `r` (or visual `r`) with `character` and writes it
/// back in one undo step, then leaves for text normal mode: Python's
/// `FieldEditController.handle_replace`. `false` when nothing was
/// replaced; a visual replace leaves the mode all the same.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "input.rs calls it once text modes dispatch")
)]
pub(crate) fn replace_pending(core: &mut Core, character: char) -> bool {
    let editor = &mut core.editor;
    let Some(edit) = editor.field_edit.as_mut() else {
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
    use crate::field_edit::{CursorAt, FieldName};

    fn edit_line(core: &mut Core, text: &str, cursor: usize) {
        let subs = &mut core.documents.active_mut().unwrap().document.subs;
        let mut edit = FieldEdit::start(subs, FieldName::Text, true, CursorAt::End).unwrap();
        edit.insert_text(text);
        edit.set_cursor(cursor);
        core.editor.field_edit = Some(edit);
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
        core.editor.mode = VimMode::TextNormal;
        core.editor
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
        core.editor.mode = VimMode::TextVisual;
        core.editor
            .field_edit
            .as_mut()
            .unwrap()
            .pending_replace_visual = true;
        assert!(!replace_pending(&mut core, 'x'));
        assert_eq!(core.editor.mode, VimMode::TextNormal);
        assert!(!replace_pending(&mut core, 'x'));
    }
}
