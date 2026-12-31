//! The key loop's half of `timing_once` (`<c-t>`) and `unglue_next`
//! (`\`): what Python's `Editor.feed` settles after each key.

use crate::editor::{Editor, Unglued};
use crate::field_edit::{CursorAt, FieldEdit};
use crate::session::Core;
use crate::state::VimMode;

/// Whether the key typed leaves something to finish: a count, a prefix,
/// an operator or a `\` (Python's `Editor._input_pending`).
pub(super) fn pending(editor: &Editor) -> bool {
    let input = &editor.modal.input;
    editor.modal.mode == VimMode::OpPending
        || editor.modal.unglued != Unglued::Off
        || input.is_pending()
        || input.register.is_some()
}

/// After each key: `\` itself arms the unglue, and the first command to
/// complete after it uses it up (`Editor._settle_unglued`).
pub(super) fn settle_unglued(editor: &mut Editor) {
    let modal = &mut editor.modal;
    match modal.unglued {
        Unglued::Off => {}
        Unglued::Armed => modal.unglued = Unglued::Active,
        Unglued::Active => {
            let input = &modal.input;
            let idle = input.keys.is_empty()
                && input.count.is_none()
                && input.mid_count.is_none()
                && input.operator.command.is_none();
            if idle {
                modal.unglued = Unglued::Off;
            }
        }
    }
}

/// After a key run under `normal_once`: once it leaves nothing to
/// finish (a find's or `r`'s character included), back to insert mode,
/// unless the command went to another mode itself (`<c-o>v`, `:`);
/// `<esc>` goes back at once, dropping what was typed.
pub(super) fn settle_normal_once(editor: &mut Editor, key: &str) {
    if key == "<esc>" && editor.modal.mode == VimMode::TextNormal {
        editor.modal.input.clear();
        editor.modal.input.operator.command = None;
    } else {
        let waiting = editor.modal.field_edit.as_ref().is_some_and(|edit| {
            edit.pending_find.is_some() || edit.pending_replace_count.is_some()
        });
        if pending(editor) || waiting {
            return;
        }
    }
    editor.modal.normal_once = false;
    if editor.modal.mode == VimMode::TextNormal && editor.modal.field_edit.is_some() {
        editor.set_mode(VimMode::TextInsert);
    }
}

/// `<esc>` while `<c-t>` waits: drops what was typed and goes back.
pub(super) fn cancel(core: &mut Core) {
    let modal = &mut core.editor.modal;
    modal.input.clear();
    modal.input.operator.command = None;
    modal.unglued = Unglued::Off;
    if modal.mode == VimMode::OpPending {
        modal.mode = VimMode::Timing;
    }
    leave(core);
}

/// Back to the mode `<c-t>` left, with its field edit, unless the key went
/// to another mode itself (`:`, an edit). When the key moved to another
/// line or rewrote this one, the edit starts over on the current line
/// (`Editor._leave_timing_once`).
pub(super) fn leave(core: &mut Core) {
    let editor = &mut core.editor;
    let Some(once) = editor.modal.timing_once.take() else {
        return;
    };
    if editor.modal.mode != VimMode::Timing {
        return;
    }
    editor.set_mode(once.mode);
    let Some(mut edit) = once.field_edit else {
        return;
    };
    let Some(subs) = core
        .documents
        .active_mut()
        .map(|open| &mut open.document.subs)
    else {
        return;
    };
    if subs.is_empty() {
        editor.set_mode(VimMode::Normal);
        return;
    }
    let current = subs.current_sub();
    let kept = current == Some(edit.subtitle_index)
        && edit.field.get(subs.line(edit.subtitle_index)) == edit.buffer();
    if kept {
        editor.modal.field_edit = Some(edit);
        return;
    }
    if once.mode == VimMode::TextInsert {
        let cursor = edit.cursor();
        editor.modal.field_edit = FieldEdit::start(subs, edit.field, false, CursorAt::End);
        match editor.modal.field_edit.as_mut() {
            Some(edit) => edit.set_cursor(cursor),
            None => editor.set_mode(VimMode::Normal),
        }
        return;
    }
    let field = edit.field;
    edit.reopen(subs, field, current.unwrap_or(0));
    editor.modal.field_edit = Some(edit);
    editor.set_mode(VimMode::TextNormal);
}
