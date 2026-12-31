//! Merged normal mode: normal mode is a text edit of the current
//! line's [`Modal::normal_field`], so the caret is there from the start and
//! follows the current line. Only a document with no lines is in
//! [`VimMode::Normal`] with no edit, and its keys are text normal mode's.
//!
//! The sync runs in [`dispatch_key`](crate::input::dispatch_key) before
//! and after each key, and in [`Session::pump`](crate::session::Session::pump)
//! for everything that happens outside one (a click, a plugin, a file
//! opening, a disk merge). Typing needs no sync: text is only typed in
//! insert mode, which the sync leaves alone.

use crate::document::SubsNamespace;
use crate::editor::{Editor, Modal};
use crate::field_edit::{FieldEdit, FieldName};
use crate::session::{Core, OpenDocument};
use crate::state::VimMode;

/// [`Core::reopen_merged_edit`] for a caller holding the pieces (a command
/// has the active document's lines and the editor, not the core).
pub(crate) fn reopen(subs: Option<&mut SubsNamespace>, editor: &mut Editor, keep_cursor: bool) {
    let Some(subs) = subs.filter(|subs| !subs.is_empty()) else {
        editor.modal.field_edit = None;
        editor.set_mode(VimMode::Normal);
        return;
    };
    move_edit(subs, editor, keep_cursor);
    editor.set_mode(VimMode::TextNormal);
}

/// Moves (or opens) the edit onto the current line of `subs`, which has
/// lines, leaving the mode alone.
fn move_edit(subs: &mut SubsNamespace, editor: &mut Editor, keep_cursor: bool) {
    if subs.current_sub().is_none() {
        subs.set_current(Some(0));
    }
    let index = subs.current_sub().unwrap_or(0);
    let field = editor.modal.normal_field;
    match &mut editor.modal.field_edit {
        Some(edit) => {
            edit.reopen(subs, field, index);
            if !keep_cursor {
                edit.set_cursor(0);
            }
        }
        slot @ None => {
            *slot = Some(FieldEdit::new(
                field,
                index,
                field.get(subs.line(index)).to_owned(),
                0,
            ));
        }
    }
}

/// Lands normal mode's text cursor on byte `offset` of the current line's
/// `field`, which becomes the one normal mode edits, moving the edit onto
/// that line first: a motion's
/// [`MotionCx::place_text_cursor`](crate::cmd::MotionCx::place_text_cursor).
/// Other modes are left alone, and so is an edit with typed text, which
/// the sync writes back first.
pub(crate) fn place_text_cursor(
    subs: &SubsNamespace,
    editor: &mut Editor,
    field: FieldName,
    offset: usize,
) {
    if editor.modal.mode != VimMode::TextNormal {
        return;
    }
    let (Some(current), Some(edit)) = (subs.current_sub(), editor.modal.field_edit.as_mut()) else {
        return;
    };
    if edit.is_dirty() {
        return;
    }
    editor.modal.normal_field = field;
    if edit.subtitle_index != current || edit.field != field {
        edit.reopen(subs, field, current);
    }
    edit.set_cursor(offset);
    edit.clamp_cursor_for_normal_mode();
}

impl Core {
    /// Makes normal mode a text edit of the current line's normal field,
    /// or one with no edit when there are no lines to edit.
    /// `keep_cursor` keeps the old edit's cursor (clamped), else it goes
    /// to the start.
    pub fn reopen_merged_edit(&mut self, keep_cursor: bool) {
        let Self {
            documents, editor, ..
        } = self;
        let subs = documents.active_mut().map(|open| &mut open.document.subs);
        reopen(subs, editor, keep_cursor);
    }

    /// Keeps normal mode's text edit on the current line: writes back what
    /// was changed (one undo step per change) and follows the cursor to
    /// whichever line is current now. In timing mode the edit only follows
    /// (the grid shows it on its line, and normal mode comes back to it);
    /// other modes are left alone.
    pub fn sync_merged_edit(&mut self) {
        let Self {
            documents, editor, ..
        } = self;
        let Modal {
            mode, field_edit, ..
        } = &mut editor.modal;
        if *mode == VimMode::Timing {
            if let (Some(edit), Some(open)) = (field_edit.as_ref(), documents.active_mut()) {
                let subs = &mut open.document.subs;
                if subs
                    .current_sub()
                    .is_some_and(|current| current != edit.subtitle_index)
                {
                    move_edit(subs, editor, true);
                }
            }
            return;
        }
        if !matches!(*mode, VimMode::Normal | VimMode::TextNormal) {
            return;
        }
        if *mode == VimMode::TextNormal
            && let (
                Some(edit),
                Some(OpenDocument {
                    document, history, ..
                }),
            ) = (field_edit.as_mut(), documents.active_mut())
            && edit.is_dirty()
        {
            let committed = history.dispatch_with(document, None, |document, _| {
                edit.commit(&mut document.subs)
            });
            if committed {
                editor.clear_flash();
            }
        }
        let editor_mode = editor.modal.mode;
        let Some(subs) = documents
            .active()
            .map(|open| &open.document.subs)
            .filter(|subs| !subs.is_empty())
        else {
            if editor_mode == VimMode::TextNormal {
                editor.modal.field_edit = None;
                editor.set_mode(VimMode::Normal);
            }
            return;
        };
        let stale = match (&editor.modal.field_edit, subs.current_sub()) {
            (Some(edit), Some(current)) => {
                editor_mode == VimMode::Normal
                    || edit.subtitle_index != current
                    || edit.field != editor.modal.normal_field
                    || edit.original_buffer() != edit.field.get(subs.line(current))
            }
            _ => true,
        };
        if stale {
            self.reopen_merged_edit(true);
        }
    }
}
