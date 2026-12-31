//! What text visual mode's keys do to the selection.

use std::ops::Range;

use crate::cmd::field::helpers::toggle_case_range;
use crate::cmd::field::{Plain, commit_to, cut, text_in, visible_spec, yanked_message};
use crate::cmd::field_base::spec;
use crate::cmd::{CommandError, CommandResult, Cx, Handler, Spec};
use crate::document::Selection;
use crate::editor::{Editor, Modal};
use crate::field_edit::{BlockInsert, FieldEdit};
use crate::registers::{RegisterName, Registers, WriteKind};
use crate::state::VimMode;

/// `gv`: back into visual mode over the last selection. In a field it is
/// the field's last one, unless the lines' visual mode was left since;
/// elsewhere the lines' selection: the one still held (left for the
/// command line, or built with `t`), else the one visual mode last ended
/// with.
fn reselect(cx: &mut Cx<'_>, _: usize) -> CommandResult {
    let (document, editor, _) = cx.parts();
    let subs = document.map(|document| &mut document.subs);
    let lines = subs.as_ref().and_then(|subs| {
        subs.selection
            .clone()
            .or_else(|| subs.last_visual.clone())
            .filter(|_| subs.count() > 0)
    });
    let lines_first = editor.modal.lines_visual_last && lines.is_some();
    if matches!(editor.modal.mode, VimMode::TextNormal | VimMode::TextVisual)
        && !lines_first
        && let Some(edit) = editor.modal.field_edit.as_mut()
    {
        let Some((anchor, cursor)) = edit.last_visual else {
            editor.flash("no previous visual selection".to_owned());
            return Ok(());
        };
        edit.set_cursor(cursor);
        edit.set_visual_anchor(Some(anchor));
        editor.set_mode(VimMode::TextVisual);
        return Ok(());
    }
    let subs = subs.ok_or(CommandError::NoDocument)?;
    let Some(mut selection) = lines else {
        editor.flash("no previous visual selection".to_owned());
        return Ok(());
    };
    // lines deleted since leave it pointing past the end
    let last = subs.count() - 1;
    if selection.end() > last {
        selection = Selection::range(selection.anchor.min(last), selection.active.min(last));
    }
    subs.goto(selection.active);
    subs.selection = Some(selection);
    editor.modal.input.clear();
    editor.set_mode(VimMode::Visual);
    Ok(())
}

/// Leaves the lines' visual mode for normal mode, the selection gone as
/// neovim leaves it; `gv` brings it back.
#[expect(
    clippy::unnecessary_wraps,
    reason = "it needs a document's subtitles, so it is a Plain::Cx command"
)]
fn exit_lines(cx: &mut Cx<'_>, _: usize) -> CommandResult {
    let (document, editor, _) = cx.parts();
    if let Some(subs) = document.map(|document| &mut document.subs)
        && let Some(selection) = subs.selection.take()
    {
        subs.last_visual = Some(selection);
    }
    editor.modal.input.clear();
    editor.set_mode(VimMode::Normal);
    Ok(())
}

pub(super) fn block() -> [(Spec, Handler); 4] {
    let plain = |spec, run: Plain| (spec, Handler::edit(run));
    [
        plain(
            visible_spec(
                "visual_block",
                "block visual mode (vim's <c-v>): select columns over the rows of the field; \
                 d, y, c, I and A work on every row of it",
            ),
            Plain::Editor(enter_block),
        ),
        plain(
            spec(
                "field_visual_char",
                "turn a block selection charwise, or leave visual mode (vim's v in visual mode)",
            ),
            Plain::Editor(char_or_exit),
        ),
        plain(
            spec(
                "field_visual_other_corner",
                "in a block, go to the other corner on the same row (vim's O); else as o",
            ),
            Plain::Editor(other_corner),
        ),
        plain(
            spec(
                "field_visual_insert",
                "type at the block's left on every row it spans; else at the field's start (vim's I)",
            ),
            Plain::Editor(insert),
        ),
    ]
}

pub(super) fn all() -> [(Spec, Handler); 11] {
    let plain = |spec, run: Plain| (spec, Handler::edit(run));
    [
        plain(
            visible_spec(
                "exit_visual",
                "leave visual mode for normal mode, clearing the selection; gv selects it again",
            ),
            Plain::Cx(exit_lines),
        ),
        plain(
            visible_spec(
                "reselect_visual",
                "select the last visual selection again (vim's gv): from text normal mode \
                 the field's or the lines', whichever was left last; the lines' from timing mode",
            ),
            Plain::Cx(reselect),
        ),
        plain(
            spec("field_visual_delete", "delete the visual selection"),
            Plain::Cx(delete),
        ),
        plain(
            visible_spec(
                "field_visual_yank",
                "yank the visual selection to the clipboard",
            ),
            Plain::Editor(yank),
        ),
        plain(
            spec(
                "field_visual_change",
                "delete the visual selection and enter insert mode",
            ),
            Plain::Editor(change),
        ),
        plain(
            spec(
                "field_visual_append",
                "enter insert mode after the visual selection (vim's A in visual mode)",
            ),
            Plain::Editor(append),
        ),
        plain(
            spec(
                "field_visual_paste",
                "replace the visual selection with the clipboard; the replaced text goes to the \
                 unnamed register (vim's p, the visual_paste_swaps setting)",
            ),
            Plain::Cx(paste),
        ),
        plain(
            spec(
                "field_visual_paste_keep",
                "replace the visual selection with the clipboard, keeping the register (vim's P)",
            ),
            Plain::Cx(paste_keep),
        ),
        plain(
            spec(
                "field_visual_toggle_case",
                "toggle the case of the visual selection",
            ),
            Plain::Cx(toggle_case),
        ),
        plain(
            spec(
                "swap_visual_ends",
                "swap the active end of the visual selection",
            ),
            Plain::Editor(swap_ends),
        ),
        plain(
            spec(
                "start_visual_replace",
                "await a character to replace the visual selection with",
            ),
            Plain::Editor(start_replace),
        ),
    ]
}

/// Back to text normal mode, the selection gone (`_exit_visual`).
fn exit(editor: &mut Editor) {
    if let Some(edit) = editor.modal.field_edit.as_mut() {
        edit.set_visual_anchor(None);
    }
    editor.set_mode(VimMode::TextNormal);
}

/// The selection and the edit and registers to change it with, and the
/// register the command is for; ends visual mode when there is no
/// selection.
fn selected(
    editor: &mut Editor,
) -> Option<(&mut FieldEdit, &mut Registers, RegisterName, Range<usize>)> {
    let name = editor.register();
    let range = editor
        .modal
        .field_edit
        .as_ref()
        .and_then(FieldEdit::selection);
    let Some(range) = range else {
        exit(editor);
        return None;
    };
    let Editor {
        modal: Modal {
            field_edit: Some(edit),
            ..
        },
        registers,
        ..
    } = editor
    else {
        return None;
    };
    Some((edit, registers, name, range))
}

/// The block's text, row by row, and its rows' ranges, if visual mode
/// selects a block; ends visual mode when it has no characters.
type BlockRows = Vec<(usize, Range<usize>)>;

fn block_taken(editor: &mut Editor) -> Option<(String, BlockRows)> {
    let edit = editor
        .modal
        .field_edit
        .as_ref()
        .filter(|e| e.visual_block)?;
    let ranges = edit.block_ranges();
    let text = ranges
        .iter()
        .map(|(_, range)| &edit.buffer()[range.clone()])
        .collect::<Vec<_>>()
        .join("\n");
    if ranges.is_empty() {
        exit(editor);
    }
    Some((text, ranges))
}

/// Takes the block out into the register (the rows joined by newlines,
/// so `p` puts them back as rows of one run) and leaves the cursor at its
/// top left; its remaining rows' column for a typing to repeat on.
fn block_cut(editor: &mut Editor, delete: bool) -> Option<(usize, Vec<usize>)> {
    let name = editor.register();
    let (text, ranges) = block_taken(editor)?;
    let (first_row, first) = ranges.first().map(|(row, range)| (*row, range.start))?;
    let kind = if delete {
        WriteKind::Delete
    } else {
        WriteKind::Yank
    };
    editor.registers.set_text(name, kind, &text, false);
    let edit = editor.modal.field_edit.as_mut()?;
    let column = edit.row_col(first).1;
    if delete {
        for (_, range) in ranges.iter().rev() {
            edit.replace_range(range.clone(), "");
        }
    }
    edit.set_cursor(edit.offset_for_row_col(first_row, column));
    let rows = ranges.iter().skip(1).map(|(row, _)| *row).collect();
    Some((column, rows))
}

fn delete(cx: &mut Cx<'_>, _: usize) -> CommandResult {
    if block_cut(cx.editor_mut(), true).is_some() {
        exit(cx.editor_mut());
        return commit_to(cx, VimMode::TextNormal);
    }
    let Some((edit, registers, name, range)) = selected(cx.editor_mut()) else {
        return Ok(());
    };
    cut(edit, registers, name, range);
    exit(cx.editor_mut());
    commit_to(cx, VimMode::TextNormal)
}

fn yank(editor: &mut Editor, _: usize) {
    if block_cut(editor, false).is_some() {
        exit(editor);
        return;
    }
    if let Some((edit, registers, name, range)) = selected(editor) {
        let start = range.start;
        let text = text_in(edit, range).unwrap_or_default();
        registers.set_text(name, WriteKind::Yank, text, false);
        let message = yanked_message(text);
        // as in vim, the cursor goes to the start of the yanked text
        edit.set_cursor(start);
        editor.flash(message);
    }
    exit(editor);
}

fn change(editor: &mut Editor, _: usize) {
    if let Some((column, rows)) = block_cut(editor, true) {
        type_on_rows(editor, column, rows);
        return;
    }
    let Some((edit, registers, name, range)) = selected(editor) else {
        return;
    };
    cut(edit, registers, name, range);
    edit.set_visual_anchor(None);
    // no write-back yet: leaving insert mode commits the change and the
    // typing as one undo step, as in vim
    editor.set_mode(VimMode::TextInsert);
}

/// Leaves visual mode for insert mode at the cursor, the typing to go in
/// at `column` of `rows` as well when it ends.
fn type_on_rows(editor: &mut Editor, column: usize, rows: Vec<usize>) {
    if let Some(edit) = editor.modal.field_edit.as_mut() {
        edit.set_visual_anchor(None);
        edit.block_insert = Some(BlockInsert {
            start: edit.cursor(),
            length: edit.buffer().len(),
            column,
            rows,
        });
    }
    editor.enter_text_insert_mode();
}

/// A block's `I` (`after` false) or `A`: typing starts at its first row's
/// left, or past its right, and goes in on every row it spans.
fn block_insert(editor: &mut Editor, after: bool) -> bool {
    let Some(edit) = editor.modal.field_edit.as_mut().filter(|e| e.visual_block) else {
        return false;
    };
    let Some((first, last, left, right)) = edit.block_corners() else {
        return false;
    };
    let column = if after { right + 1 } else { left };
    let width =
        |edit: &FieldEdit, row: usize| edit.lines().nth(row).map_or(0, |l| l.chars().count());
    // `I` skips the rows too short to reach the block
    let rows: Vec<usize> = (first + 1..=last)
        .filter(|&row| after || width(edit, row) >= column)
        .collect();
    let padding = " ".repeat(column.saturating_sub(width(edit, first)));
    let at = edit.offset_for_row_col(first, column);
    if padding.is_empty() {
        edit.set_cursor(at);
    } else {
        edit.set_cursor(edit.offset_for_row_col(first, usize::MAX));
        edit.insert_text(&padding);
    }
    type_on_rows(editor, column, rows);
    true
}

/// `I`: typing goes in at the block's left on every row; in a plain
/// selection, at the field's start.
fn insert(editor: &mut Editor, _: usize) {
    if block_insert(editor, false) {
        return;
    }
    if let Some(edit) = editor.modal.field_edit.as_mut() {
        edit.set_visual_anchor(None);
        edit.set_cursor(0);
    }
    editor.enter_text_insert_mode();
}

/// `<c-v>`: block visual mode, from normal mode or charwise visual mode;
/// again, it leaves visual mode.
fn enter_block(editor: &mut Editor, _: usize) {
    let Some(edit) = editor.modal.field_edit.as_mut() else {
        return;
    };
    if edit.visual_block {
        exit(editor);
        return;
    }
    if edit.visual_anchor().is_none() {
        edit.set_visual_anchor(Some(edit.cursor()));
    }
    edit.visual_block = true;
    editor.set_mode(VimMode::TextVisual);
}

/// `v` in visual mode: a block turns charwise, a selection ends.
fn char_or_exit(editor: &mut Editor, _: usize) {
    match editor.modal.field_edit.as_mut() {
        Some(edit) if edit.visual_block => edit.visual_block = false,
        _ => exit(editor),
    }
}

/// `O`: in a block, the cursor goes to the corner above or below it, on
/// the other side; elsewhere the same as `o`.
fn other_corner(editor: &mut Editor, _: usize) {
    let Some(edit) = editor.modal.field_edit.as_mut() else {
        return;
    };
    let Some(anchor) = edit.visual_anchor().filter(|_| edit.visual_block) else {
        swap_ends(editor, 0);
        return;
    };
    let (anchor_row, anchor_col) = edit.row_col(anchor);
    let (row, col) = edit.row_col(edit.cursor());
    edit.set_visual_anchor(Some(edit.offset_for_row_col(anchor_row, col)));
    edit.set_cursor(edit.offset_for_row_col(row, anchor_col));
}

/// `A`: typing goes in after the selection's last character, whichever
/// end the cursor is at, as in vim; after a block's right on every row.
fn append(editor: &mut Editor, _: usize) {
    if block_insert(editor, true) {
        return;
    }
    let Some((edit, _, _, range)) = selected(editor) else {
        return;
    };
    edit.set_visual_anchor(None);
    edit.set_cursor(range.end);
    editor.enter_text_insert_mode();
}

fn paste(cx: &mut Cx<'_>, _: usize) -> CommandResult {
    let swap = cx.editor_mut().settings.visual_paste_swaps;
    put_over(cx, swap)
}

fn paste_keep(cx: &mut Cx<'_>, _: usize) -> CommandResult {
    put_over(cx, false)
}

/// Replaces the selection with the register's text; with `swap` the
/// replaced text goes to the unnamed register, as vim's `p` does, so
/// pasting it over the next selection swaps the two.
fn put_over(cx: &mut Cx<'_>, swap: bool) -> CommandResult {
    let editor = cx.editor_mut();
    let Some((edit, registers, name, range)) = selected(editor) else {
        return Ok(());
    };
    if registers.get(name).text().is_empty() {
        exit(editor);
        return Ok(());
    }
    let start = range.start;
    if swap {
        let pasted = registers.get(name).text().to_owned();
        let replaced = text_in(edit, range.clone()).unwrap_or_default();
        registers.set_text(RegisterName::Unnamed, WriteKind::Delete, replaced, false);
        edit.replace_range(range, &pasted);
    } else {
        edit.replace_range(range, registers.get(name).text());
    }
    edit.set_cursor(edit.prev_boundary(edit.cursor()).max(start));
    exit(editor);
    commit_to(cx, VimMode::TextNormal)
}

fn toggle_case(cx: &mut Cx<'_>, _: usize) -> CommandResult {
    let editor = cx.editor_mut();
    if let Some(edit) = editor.modal.field_edit.as_mut().filter(|e| e.visual_block) {
        let ranges = edit.block_ranges();
        for (_, range) in ranges.iter().rev() {
            toggle_case_range(edit, range.clone());
        }
        if let Some((row, range)) = ranges.first() {
            let column = edit.row_col(range.start).1;
            edit.set_cursor(edit.offset_for_row_col(*row, column));
        }
        exit(editor);
        return commit_to(cx, VimMode::TextNormal);
    }
    let Some((edit, _, _, range)) = selected(editor) else {
        return Ok(());
    };
    let start = range.start;
    toggle_case_range(edit, range);
    edit.set_cursor(start);
    exit(editor);
    commit_to(cx, VimMode::TextNormal)
}

fn swap_ends(editor: &mut Editor, _: usize) {
    let Some(edit) = editor.modal.field_edit.as_mut() else {
        return;
    };
    let Some(anchor) = edit.visual_anchor() else {
        return;
    };
    edit.set_visual_anchor(Some(edit.cursor()));
    edit.place_cursor(anchor);
}

fn start_replace(editor: &mut Editor, _: usize) {
    if let Some(edit) = editor.modal.field_edit.as_mut() {
        edit.pending_replace_visual = true;
    }
}

#[cfg(test)]
mod tests {
    use crate::cmd::field::testing::{clipboard, edit, edit_mut, run, setup, state, text, undo};
    use crate::state::VimMode;

    /// A field edit of `text` in visual mode, anchored at `anchor` with
    /// the cursor at `cursor`.
    fn visual(
        text: &str,
        anchor: usize,
        cursor: usize,
    ) -> (crate::session::Core, crate::cmd::Registry) {
        let (mut core, registry) = setup(text, anchor);
        run(&mut core, &registry, "enter_field_visual", &[]);
        edit_mut(&mut core).place_cursor(cursor);
        (core, registry)
    }

    fn assert_normal(core: &crate::session::Core) {
        assert_eq!(core.editor.modal.mode, VimMode::TextNormal);
        assert_eq!(edit(core).visual_anchor(), None);
    }

    #[test]
    fn d_cuts_the_selection_both_ends_in() {
        // test_text_visual_delete_removes_selection_inclusive
        let (mut core, registry) = visual("foo bar", 6, 4);
        run(&mut core, &registry, "field_visual_delete", &[]);
        assert_eq!(state(&core), ("foo ", 4));
        assert_eq!(clipboard(&core), ("bar", false));
        assert_eq!(text(&core), "foo ");
        assert_normal(&core);
        undo(&mut core, &registry);
        assert_eq!(text(&core), "foo bar");
    }

    #[test]
    fn y_yanks_the_selection() {
        // test_text_visual_yank_copies_selection
        let (mut core, registry) = visual("foo bar", 0, 2);
        run(&mut core, &registry, "field_visual_yank", &[]);
        assert_eq!(clipboard(&core), ("foo", false));
        assert_eq!(core.editor.flash.as_deref(), Some("yanked: foo"));
        // the cursor goes to the start of the selection, as in vim
        assert_eq!(state(&core), ("foo bar", 0));
        assert_normal(&core);
    }

    #[test]
    fn c_cuts_the_selection_for_typing() {
        // test_text_visual_change_enters_insert
        let (mut core, registry) = visual("foo bar", 4, 6);
        run(&mut core, &registry, "field_visual_change", &[]);
        assert_eq!(state(&core), ("foo ", 4));
        assert_eq!(core.editor.modal.mode, VimMode::TextInsert);
        assert_eq!(edit(&core).visual_anchor(), None);
        assert_eq!(text(&core), "foo bar");
    }

    #[test]
    fn p_pastes_over_the_selection_and_takes_what_it_replaced() {
        let (mut core, registry) = visual("foo bar", 4, 6);
        core.editor.registers.set_unnamed("baz", false);
        run(&mut core, &registry, "field_visual_paste", &[]);
        assert_eq!(state(&core), ("foo baz", 6));
        assert_eq!(clipboard(&core), ("bar", false));
        assert_eq!(text(&core), "foo baz");
        assert_normal(&core);
        // the setting off, p keeps the clipboard as P does
        let (mut core, registry) = visual("foo bar", 4, 6);
        core.editor
            .settings
            .edit(|settings| settings.visual_paste_swaps = false);
        core.editor.registers.set_unnamed("baz", false);
        run(&mut core, &registry, "field_visual_paste", &[]);
        assert_eq!(clipboard(&core), ("baz", false));
    }

    #[test]
    fn capital_p_pastes_over_the_selection_keeping_the_clipboard() {
        // test_text_visual_paste_replaces_selection
        let (mut core, registry) = visual("foo bar", 4, 6);
        core.editor.registers.set_unnamed("baz", false);
        run(&mut core, &registry, "field_visual_paste_keep", &[]);
        assert_eq!(state(&core), ("foo baz", 6));
        assert_eq!(clipboard(&core), ("baz", false));
        assert_eq!(text(&core), "foo baz");
        assert_normal(&core);
        // an empty clipboard leaves the selection be
        let (mut core, registry) = visual("foo", 0, 2);
        run(&mut core, &registry, "field_visual_paste", &[]);
        assert_eq!(state(&core), ("foo", 2));
        assert_normal(&core);
    }

    #[test]
    fn tilde_toggles_the_selection() {
        let (mut core, registry) = visual("one Two", 6, 2);
        run(&mut core, &registry, "field_visual_toggle_case", &[]);
        assert_eq!(state(&core), ("onE tWO", 2));
        assert_eq!(text(&core), "onE tWO");
        assert_normal(&core);
    }

    #[test]
    fn o_swaps_the_ends() {
        // test_text_visual_o_swaps_ends
        let (mut core, registry) = visual("foo bar", 1, 5);
        run(&mut core, &registry, "swap_visual_ends", &[]);
        assert_eq!(edit(&core).visual_anchor(), Some(5));
        assert_eq!(state(&core).1, 1);
        assert_eq!(core.editor.modal.mode, VimMode::TextVisual);
    }

    #[test]
    fn r_waits_for_its_character() {
        let (mut core, registry) = visual("foo", 0, 1);
        run(&mut core, &registry, "start_visual_replace", &[]);
        assert!(edit(&core).pending_replace_visual);
    }

    #[test]
    fn without_a_selection_the_commands_just_leave_visual_mode() {
        for name in [
            "field_visual_delete",
            "field_visual_change",
            "field_visual_toggle_case",
        ] {
            let (mut core, registry) = setup("", 0);
            run(&mut core, &registry, "enter_field_visual", &[]);
            run(&mut core, &registry, name, &[]);
            assert_normal(&core);
        }
    }
}
