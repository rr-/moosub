//! Entering and leaving the text modes, deleting, changing, yanking and
//! pasting inside the field being edited.

use std::borrow::Cow;

use crate::cmd::ArgError;
use crate::cmd::field::helpers::{
    blank_word_start_before, line_contents, lines_down, linewise_text, open_above, open_below,
    paste_linewise, to_field_end, toggle_case, word_start_before,
};
use crate::cmd::field::{Plain, commit_to, cut, one_flag, visible_spec, yank_text};
use crate::cmd::field_base::{commit, enter_normal, spec};
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, Handler, ParseArgs, Registry, Spec};
use crate::editor::{Editor, Modal};
use crate::field_edit::{FieldEdit, InsertRepeat};
use crate::registers::{RegisterName, WriteKind};
use crate::state::VimMode;

/// The commands that take no words of their own.
const PLAIN: [(&str, &str, Plain); 19] = [
    (
        "enter_field_visual",
        "enter visual mode, anchoring the selection at the cursor",
        Plain::Editor(enter_field_visual),
    ),
    (
        "exit_field_visual",
        "leave visual mode without changing the buffer",
        Plain::Editor(exit_field_visual),
    ),
    (
        "exit_to_text_normal",
        "exit insert mode back to text-normal mode",
        Plain::Cx(exit_to_text_normal),
    ),
    (
        "exit_to_grid",
        "commit the field edit and return to the subtitle grid",
        Plain::Cx(exit_to_grid),
    ),
    (
        "abort_edit",
        "discard the field edit and return to the subtitle grid",
        Plain::Cx(abort_edit),
    ),
    (
        "delete_backward",
        "delete the character before the cursor",
        Plain::Editor(delete_backward),
    ),
    (
        "delete_forward",
        "delete the character after the cursor",
        Plain::Editor(delete_forward),
    ),
    (
        "delete_character",
        "delete the character under the cursor",
        Plain::Cx(delete_character),
    ),
    (
        "delete_previous_character",
        "delete the character before the cursor and commit",
        Plain::Cx(delete_previous_character),
    ),
    (
        "normal_once",
        "run one normal-mode command, then go back to insert mode (vim's insert-mode <c-o>)",
        Plain::Editor(normal_once),
    ),
    (
        "start_replace_character",
        "await a character to replace the one under the cursor",
        Plain::Editor(start_replace_character),
    ),
    (
        "toggle_case",
        "toggle the case of the character under the cursor",
        Plain::Cx(toggle_case_command),
    ),
    (
        "delete_previous_word",
        "delete the word before the cursor",
        Plain::Editor(delete_previous_word),
    ),
    (
        "delete_to_start",
        "delete from the cursor to the start of the line",
        Plain::Editor(delete_to_start),
    ),
    (
        "delete_line",
        "delete the current line",
        Plain::Cx(delete_line),
    ),
    (
        "delete_to_end",
        "delete from the cursor to the end of the field (the subtitle's last row)",
        Plain::Cx(delete_to_end),
    ),
    (
        "change_line",
        "delete the current line and enter insert mode",
        Plain::Cx(change_line),
    ),
    (
        "change_to_end",
        "delete from the cursor to the end of the field (the subtitle's last row) and enter insert mode",
        Plain::Cx(change_to_end),
    ),
    (
        "substitute_character",
        "delete the character under the cursor and enter insert mode",
        Plain::Editor(substitute_character),
    ),
];

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<EnterInsert>()?;
    registry.add::<FieldPaste>()?;
    registry.add::<InsertRegister>()?;
    registry.add::<AddToNumber>()?;
    registry.add::<InsertLiteral>()?;
    Ok(())
}

pub(super) fn all() -> impl Iterator<Item = (Spec, Handler)> {
    let plain = PLAIN
        .into_iter()
        .map(|(name, description, run)| (spec(name, description), Handler::edit(run)));
    [
        (
            visible_spec("field_yank_line", "yank the current line to the clipboard"),
            Handler::edit(Plain::Editor(field_yank_line)),
        ),
        (
            spec(
                "yank_to_end",
                "yank from the cursor to the end of the field (the subtitle's last row), charwise",
            ),
            Handler::edit(Plain::Editor(yank_to_end)),
        ),
    ]
    .into_iter()
    .chain(plain)
}

/// Where `enter_insert` puts the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InsertAt {
    Before,
    After,
    LineStart,
    LineEnd,
    /// The subtitle's first non-blank, on its first row (normal mode's
    /// `I`: a subtitle is vim's line).
    FieldStart,
    /// The end of the subtitle's last row (normal mode's `A`).
    FieldEnd,
    OpenBelow,
    OpenAbove,
    /// Replace mode, vim's `R`: typing overwrites.
    Replace,
}

#[derive(Default)]
struct EnterInsert;

command!(
    EnterInsert,
    AsEdit,
    "enter_insert",
    "enter insert mode, positioning the cursor per the given flag: --line-start and --line-end go by row, --field-start and --field-end by the whole field (vim's I and A); --replace types over the text (vim's R)",
    hidden,
    requires_count
);

impl ParseArgs for EnterInsert {
    type Args<'a> = InsertAt;

    fn parse(&self, argv: Argv<'_>) -> Result<InsertAt, ArgError> {
        one_flag(
            argv,
            &[
                ("--before", InsertAt::Before),
                ("--after", InsertAt::After),
                ("--line-start", InsertAt::LineStart),
                ("--line-end", InsertAt::LineEnd),
                ("--field-start", InsertAt::FieldStart),
                ("--field-end", InsertAt::FieldEnd),
                ("--open-below", InsertAt::OpenBelow),
                ("--open-above", InsertAt::OpenAbove),
                ("--replace", InsertAt::Replace),
            ],
        )
    }
}

impl Edit for EnterInsert {
    /// A count types the text in that many times when insert mode ends
    /// (`3ix<esc>`), as in vim.
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, at: InsertAt) -> CommandResult {
        let editor = cx.editor_mut();
        let Some(edit) = editor.modal.field_edit.as_mut() else {
            return Ok(());
        };
        let (start, end) = edit.line_bounds(edit.cursor());
        match at {
            InsertAt::Before | InsertAt::Replace => {}
            InsertAt::After => edit.set_cursor(edit.next_boundary(edit.cursor())),
            InsertAt::LineStart => edit.set_cursor(start),
            InsertAt::LineEnd => edit.set_cursor(end),
            InsertAt::FieldStart => {
                let blanks =
                    edit.buffer().len() - edit.buffer().trim_start_matches([' ', '\t']).len();
                edit.set_cursor(blanks);
            }
            InsertAt::FieldEnd => edit.set_cursor(edit.buffer().len()),
            InsertAt::OpenBelow => open_below(edit),
            InsertAt::OpenAbove => open_above(edit),
        }
        let repeat = count.filter(|&count| count > 1).map(|count| InsertRepeat {
            count,
            start: edit.cursor(),
            length: edit.buffer().len(),
            rows: matches!(at, InsertAt::OpenBelow | InsertAt::OpenAbove) && edit.multiline(),
        });
        editor.enter_text_insert_mode();
        if let Some(edit) = editor.modal.field_edit.as_mut() {
            edit.insert_repeat = repeat;
            edit.replaced = (at == InsertAt::Replace).then(Vec::new);
        }
        Ok(())
    }
}

/// Deletes `count` characters of the cursor's line from the cursor (or
/// before it, `backward`) onto the clipboard; `false` when there were
/// none (`_delete_character_range`).
fn delete_characters(editor: &mut Editor, count: usize, backward: bool) -> bool {
    let name = editor.register();
    let Editor {
        modal: Modal {
            field_edit: Some(edit),
            ..
        },
        registers,
        ..
    } = editor
    else {
        return false;
    };
    let cursor = edit.cursor();
    let (start, end) = edit.line_bounds(cursor);
    let range = if backward {
        edit.backward(cursor, count).max(start)..cursor
    } else {
        cursor..edit.forward(cursor, count).min(end)
    };
    if range.is_empty() {
        return false;
    }
    cut(edit, registers, name, range);
    true
}

fn enter_field_visual(editor: &mut Editor, _: usize) {
    if let Some(edit) = editor.modal.field_edit.as_mut() {
        edit.set_visual_anchor(Some(edit.cursor()));
        editor.set_mode(VimMode::TextVisual);
    }
}

fn exit_field_visual(editor: &mut Editor, _: usize) {
    if let Some(edit) = editor.modal.field_edit.as_mut() {
        edit.set_visual_anchor(None);
        edit.pending_replace_visual = false;
        editor.set_mode(VimMode::TextNormal);
    }
}

fn exit_to_text_normal(cx: &mut Cx<'_>, _: usize) -> CommandResult {
    let Some(edit) = cx.editor_mut().modal.field_edit.as_mut() else {
        return Ok(());
    };
    edit.repeat_insert();
    edit.finish_block_insert();
    let (start, _) = edit.line_bounds(edit.cursor());
    edit.set_cursor(edit.prev_boundary(edit.cursor()).max(start));
    commit_to(cx, VimMode::TextNormal)
}

/// Writes the edit back and leaves for normal mode (Python's
/// `enter_normal_mode`), whose edit of the current line the next
/// `Core::sync_merged_edit` reopens.
fn leave_for_grid(cx: &mut Cx<'_>) -> CommandResult {
    let committed = commit(cx);
    enter_normal(cx, false);
    committed
}

fn exit_to_grid(cx: &mut Cx<'_>, _: usize) -> CommandResult {
    leave_for_grid(cx)
}

fn abort_edit(cx: &mut Cx<'_>, _: usize) -> CommandResult {
    if let Some(edit) = cx.editor_mut().modal.field_edit.as_mut() {
        edit.revert();
    }
    leave_for_grid(cx)
}

/// Deletes from where `start_of` says (given the edit and its cursor)
/// to the cursor, or from the cursor on to where `end_of` says, onto the
/// clipboard when anything went; no write-back, as insert mode's keys.
fn delete_in_insert(editor: &mut Editor, range_of: impl Fn(&FieldEdit) -> std::ops::Range<usize>) {
    let name = editor.register();
    let Editor {
        modal: Modal {
            field_edit: Some(edit),
            ..
        },
        registers,
        ..
    } = editor
    else {
        return;
    };
    let range = range_of(edit);
    if !range.is_empty() {
        cut(edit, registers, name, range);
    }
}

/// Insert mode's `<c-o>`: text normal mode for one command, the field
/// edit kept; the key loop comes back ([`Modal::normal_once`]).
fn normal_once(editor: &mut Editor, _: usize) {
    if editor.modal.mode != VimMode::TextInsert || editor.modal.field_edit.is_none() {
        return;
    }
    editor.modal.input.clear();
    editor.modal.normal_once = true;
    editor.set_mode(VimMode::TextNormal);
}

fn delete_backward(editor: &mut Editor, count: usize) {
    if let Some(edit) = editor.modal.field_edit.as_mut()
        && edit.replaced.is_some()
    {
        (0..count).for_each(|_| _ = edit.unreplace());
        return;
    }
    delete_in_insert(editor, |edit| {
        edit.backward(edit.cursor(), count)..edit.cursor()
    });
}

fn delete_forward(editor: &mut Editor, count: usize) {
    delete_in_insert(editor, |edit| {
        edit.cursor()..edit.forward(edit.cursor(), count)
    });
}

fn delete_character(cx: &mut Cx<'_>, count: usize) -> CommandResult {
    delete_and_commit(cx, count, false)
}

fn delete_previous_character(cx: &mut Cx<'_>, count: usize) -> CommandResult {
    delete_and_commit(cx, count, true)
}

fn delete_and_commit(cx: &mut Cx<'_>, count: usize, backward: bool) -> CommandResult {
    if !delete_characters(cx.editor_mut(), count, backward) {
        return Ok(());
    }
    if let Some(edit) = cx.editor_mut().modal.field_edit.as_mut() {
        edit.clamp_cursor_for_normal_mode();
    }
    commit_to(cx, VimMode::TextNormal)
}

fn start_replace_character(editor: &mut Editor, count: usize) {
    if let Some(edit) = editor.modal.field_edit.as_mut() {
        edit.pending_replace_count = Some(u32::try_from(count).unwrap_or(u32::MAX));
    }
}

fn toggle_case_command(cx: &mut Cx<'_>, count: usize) -> CommandResult {
    let toggled = cx
        .editor_mut()
        .modal
        .field_edit
        .as_mut()
        .is_some_and(|edit| toggle_case(edit, count));
    if toggled {
        commit_to(cx, VimMode::TextNormal)
    } else {
        Ok(())
    }
}

fn delete_previous_word(editor: &mut Editor, count: usize) {
    // insert mode's <c-w> stops only at blanks, normal mode's at classes
    let blank = editor.modal.mode == VimMode::TextInsert;
    delete_in_insert(editor, |edit| {
        let cursor = edit.cursor();
        let start = (0..count).fold(cursor, |at, _| {
            if blank {
                blank_word_start_before(edit, at)
            } else {
                word_start_before(edit, at, false)
            }
        });
        start..cursor
    });
}

fn delete_to_start(editor: &mut Editor, _: usize) {
    // a second <c-u> at the line's start deletes nothing, so the count
    // changes nothing
    delete_in_insert(editor, |edit| {
        let cursor = edit.cursor();
        edit.line_bounds(cursor).0..cursor
    });
}

fn delete_line(cx: &mut Cx<'_>, count: usize) -> CommandResult {
    let name = cx.editor().register();
    let Editor {
        modal: Modal {
            field_edit: Some(edit),
            ..
        },
        registers,
        ..
    } = cx.editor_mut()
    else {
        return Ok(());
    };
    let range = lines_down(edit, count - 1);
    registers.set_text(name, WriteKind::Delete, &linewise_text(edit, count), true);
    edit.replace_range(range, "");
    commit_to(cx, VimMode::TextNormal)
}

fn field_yank_line(editor: &mut Editor, count: usize) {
    let Some(edit) = editor.modal.field_edit.as_ref() else {
        return;
    };
    let text = linewise_text(edit, count);
    yank_text(editor, &text, true);
}

/// neovim's `Y`, `y$`: the text from the cursor to the end of the
/// subtitle, charwise.
fn yank_to_end(editor: &mut Editor, count: usize) {
    let Some(edit) = editor.modal.field_edit.as_ref() else {
        return;
    };
    let text = edit.buffer()[to_field_end(edit, count)].to_owned();
    yank_text(editor, &text, false);
}

/// Cuts what `range_of` spans onto the clipboard, then goes to `mode`:
/// text normal mode writes the edit back; insert mode leaves that to
/// leaving insert mode, so the change and the typing are one undo step,
/// as in vim.
fn cut_then(
    cx: &mut Cx<'_>,
    range_of: impl FnOnce(&FieldEdit) -> std::ops::Range<usize>,
    mode: VimMode,
) -> CommandResult {
    let name = cx.editor().register();
    let Editor {
        modal: Modal {
            field_edit: Some(edit),
            ..
        },
        registers,
        ..
    } = cx.editor_mut()
    else {
        return Ok(());
    };
    let range = range_of(edit);
    cut(edit, registers, name, range);
    if mode == VimMode::TextInsert {
        cx.editor_mut().set_mode(mode);
        Ok(())
    } else {
        commit_to(cx, mode)
    }
}

fn delete_to_end(cx: &mut Cx<'_>, count: usize) -> CommandResult {
    cut_then(cx, |edit| to_field_end(edit, count), VimMode::TextNormal)
}

fn change_line(cx: &mut Cx<'_>, _: usize) -> CommandResult {
    cut_then(cx, line_contents, VimMode::TextInsert)
}

fn change_to_end(cx: &mut Cx<'_>, count: usize) -> CommandResult {
    cut_then(cx, |edit| to_field_end(edit, count), VimMode::TextInsert)
}

fn substitute_character(editor: &mut Editor, count: usize) {
    if delete_characters(editor, count, false) {
        editor.set_mode(VimMode::TextInsert);
    }
}

#[derive(Default)]
struct FieldPaste;

command!(
    FieldPaste,
    AsEdit,
    "field_paste",
    "paste the clipboard before or after the cursor",
    requires_count
);

impl ParseArgs for FieldPaste {
    /// Whether it pastes before the cursor, and whether the cursor goes
    /// after what is put (`--follow`, vim's `gp` and `gP`).
    type Args<'a> = (bool, bool);

    fn parse(&self, argv: Argv<'_>) -> Result<(bool, bool), ArgError> {
        let words: Vec<&str> = argv.iter().filter(|word| *word != "--follow").collect();
        let follow = words.len() != argv.len();
        let before = one_flag(
            Argv::Strs(&words),
            &[("--before", true), ("--after", false)],
        )?;
        Ok((before, follow))
    }
}

impl Edit for FieldPaste {
    fn run(
        &self,
        cx: &mut Cx<'_>,
        count: Option<u32>,
        (before, follow): (bool, bool),
    ) -> CommandResult {
        let name = cx.editor().register();
        let Editor {
            modal: Modal {
                field_edit: Some(edit),
                ..
            },
            registers,
            ..
        } = cx.editor_mut()
        else {
            return Ok(());
        };
        let register = registers.get(name);
        let (text, linewise) = (register.text(), register.linewise());
        if text.is_empty() {
            return Ok(());
        }
        let mut text = Cow::Borrowed(text);
        if linewise && !text.ends_with('\n') {
            text.to_mut().push('\n');
        }
        let count = usize::try_from(count.unwrap_or(1).max(1)).unwrap_or(usize::MAX);
        if count > 1 {
            text = Cow::Owned(text.repeat(count));
        }
        if linewise && edit.multiline() {
            paste_linewise(edit, &text, before, follow);
        } else {
            let at = if before {
                edit.cursor()
            } else {
                edit.next_boundary(edit.cursor())
            };
            edit.replace_range(at..at, &text);
            // as vim's, on the last character pasted, or after it for `gp`
            if follow {
                edit.set_cursor(at + text.len());
                edit.clamp_cursor_for_normal_mode();
            } else {
                edit.set_cursor(edit.prev_boundary(at + text.len()));
            }
        }
        commit(cx)
    }
}

/// Insert mode's `<c-r>{reg}` (after `await_char`): the register's text
/// typed in at the cursor, still in insert mode, as vim's. A linewise
/// register keeps its newline.
#[derive(Default)]
struct InsertRegister;

command!(
    InsertRegister,
    AsEdit,
    "insert_register",
    "type a register's text into the field at the cursor",
    hidden
);

impl ParseArgs for InsertRegister {
    type Args<'a> = RegisterName;

    fn parse(&self, argv: Argv<'_>) -> Result<RegisterName, ArgError> {
        match (argv.get(0), argv.len()) {
            (Some(word), 1) => RegisterName::parse(word)
                .ok_or_else(|| ArgError::Invalid(format!("no register {word}"))),
            _ => Err(ArgError::Invalid("expected a register's name".to_owned())),
        }
    }
}

impl Edit for InsertRegister {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, name: RegisterName) -> CommandResult {
        let Editor {
            modal: Modal {
                field_edit: Some(edit),
                ..
            },
            registers,
            ..
        } = cx.editor_mut()
        else {
            return Ok(());
        };
        edit.insert_text(registers.get(name).text());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::field::testing::{
        clipboard, edit, edit_mut, run, run_counted, setup, setup_field, state, text, undo,
    };
    use crate::field_edit::FieldName;

    #[test]
    fn enter_insert_puts_the_cursor_per_its_flag() {
        // test_text_normal_insert_commands_position_cursor_correctly
        let cases = [
            ("--before", "ab\ncd", 4, "ab\ncd", 4),
            ("--after", "ab\ncd", 4, "ab\ncd", 5),
            ("--line-start", "ab\ncd", 4, "ab\ncd", 3),
            ("--line-end", "ab\ncd", 3, "ab\ncd", 5),
            ("--open-below", "ab\ncd", 0, "ab\n\ncd", 3),
            ("--open-above", "ab\ncd", 4, "ab\n\ncd", 3),
        ];
        for (flag, before, cursor, after, at) in cases {
            let (mut core, registry) = setup(before, cursor);
            run(&mut core, &registry, "enter_insert", &[flag]);
            assert_eq!(state(&core), (after, at), "{flag}");
            assert_eq!(core.editor.modal.mode, VimMode::TextInsert);
        }
    }

    #[test]
    fn leaving_insert_mode_steps_back_within_the_line_and_commits() {
        // test_exit_insert_mode_moves_cursor_left and its multiline case
        let (mut core, registry) = setup("ab\ncd", 3);
        core.editor.modal.mode = VimMode::TextInsert;
        edit_mut(&mut core).insert_text("x");
        run(&mut core, &registry, "exit_to_text_normal", &[]);
        assert_eq!(state(&core), ("ab\nxcd", 3));
        assert_eq!(text(&core), "ab\nxcd");
        assert_eq!(core.editor.modal.mode, VimMode::TextNormal);
        edit_mut(&mut core).set_cursor(3);
        run(&mut core, &registry, "exit_to_text_normal", &[]);
        assert_eq!(state(&core).1, 3);
    }

    #[test]
    fn exit_to_grid_commits_and_abort_restores() {
        // test_text_edit_is_committed_on_leave,
        // test_ctrl_c_aborts_text_insert_edit_and_restores_original_value
        let (mut core, registry) = setup("old", 3);
        edit_mut(&mut core).insert_text(" new");
        run(&mut core, &registry, "exit_to_grid", &[]);
        assert_eq!(text(&core), "old new");
        // merged normal mode: the edit of the same line, cursor kept
        assert_eq!(core.editor.modal.mode, VimMode::TextNormal);
        assert_eq!(state(&core), ("old new", 6));

        let (mut core, registry) = setup("old", 3);
        core.editor.modal.mode = VimMode::TextInsert;
        edit_mut(&mut core).insert_text(" new");
        run(&mut core, &registry, "abort_edit", &[]);
        assert_eq!(text(&core), "old");
        assert_eq!(core.editor.modal.mode, VimMode::TextNormal);
        assert_eq!(state(&core), ("old", 2));
    }

    #[test]
    fn insert_deletes_cut_without_writing_back() {
        // test_text_insert_readline_bindings_work
        let cases = [
            ("delete_backward", 2, "abcd", 3, "ad", 1, "bc"),
            ("delete_backward", 1, "ab", 0, "ab", 0, ""),
            ("delete_backward", 1, "a\nb", 2, "ab", 1, "\n"),
            ("delete_forward", 2, "abcd", 1, "ad", 1, "bc"),
            ("delete_forward", 1, "ab", 2, "ab", 2, ""),
            ("delete_to_start", 2, "ab\ncd", 4, "ab\nd", 3, "c"),
            (
                "delete_previous_word",
                1,
                "foo.bar baz",
                11,
                "foo.bar ",
                8,
                "baz",
            ),
            (
                "delete_previous_word",
                2,
                "foo.bar baz",
                11,
                "foo.",
                4,
                "bar baz",
            ),
        ];
        for (name, count, before, cursor, after, at, cut) in cases {
            let (mut core, registry) = setup(before, cursor);
            core.editor.modal.mode = VimMode::TextNormal;
            run_counted(&mut core, &registry, name, Some(count), &[]);
            assert_eq!(state(&core), (after, at), "{name} {before}");
            assert_eq!(clipboard(&core).0, cut, "{name} {before}");
            assert_eq!(text(&core), before);
        }
    }

    #[test]
    fn insert_mode_c_w_stops_only_at_blanks() {
        let (mut core, registry) = setup("say foo.bar", 11);
        core.editor.modal.mode = VimMode::TextInsert;
        run(&mut core, &registry, "delete_previous_word", &[]);
        assert_eq!(state(&core), ("say ", 4));
    }

    #[test]
    fn x_and_capital_x_delete_on_the_line_and_commit() {
        // test_x_deletes_character_and_p_pastes_it_back
        let cases = [
            ("delete_character", 1, "abc", 1, "ac", 1, "b"),
            ("delete_character", 5, "abc\nd", 1, "a\nd", 0, "bc"),
            ("delete_previous_character", 5, "ab\ncd", 4, "ab\nd", 3, "c"),
            ("delete_character", 1, "é", 0, "", 0, "é"),
        ];
        for (name, count, before, cursor, after, at, cut) in cases {
            let (mut core, registry) = setup(before, cursor);
            run_counted(&mut core, &registry, name, Some(count), &[]);
            assert_eq!(state(&core), (after, at), "{name} {before}");
            assert_eq!(clipboard(&core), (cut, false));
            assert_eq!(text(&core), after);
        }
        // nothing to delete: nothing happens
        let (mut core, registry) = setup("ab", 0);
        core.editor.modal.mode = VimMode::TextInsert;
        run(&mut core, &registry, "delete_previous_character", &[]);
        assert_eq!(core.editor.modal.mode, VimMode::TextInsert);
    }

    #[test]
    fn tilde_toggles_case_within_the_logical_line() {
        // test_text_normal_tilde_toggles_case_within_logical_line
        let (mut core, registry) = setup("ab\ncd", 0);
        run_counted(&mut core, &registry, "toggle_case", Some(5), &[]);
        assert_eq!(state(&core), ("AB\ncd", 1));
        assert_eq!(text(&core), "AB\ncd");
    }

    #[test]
    fn r_waits_for_its_character_with_the_count() {
        let (mut core, registry) = setup("abc", 0);
        run_counted(
            &mut core,
            &registry,
            "start_replace_character",
            Some(2),
            &[],
        );
        assert_eq!(edit(&core).pending_replace_count, Some(2));
    }

    #[test]
    fn dd_deletes_lines_onto_a_linewise_clipboard() {
        // test_dd_deletes_current_logical_line_in_text_normal,
        // test_dd_and_cc_populate_clipboard_in_text_normal
        let (mut core, registry) = setup("one\ntwo\nthree", 4);
        run(&mut core, &registry, "delete_line", &[]);
        assert_eq!(text(&core), "one\nthree");
        assert_eq!(clipboard(&core), ("two\n", true));
        edit_mut(&mut core).set_cursor(0);
        run_counted(&mut core, &registry, "delete_line", Some(2), &[]);
        assert_eq!(text(&core), "");
        assert_eq!(clipboard(&core), ("one\nthree\n", true));
        undo(&mut core, &registry);
        assert_eq!(text(&core), "one\nthree");
    }

    #[test]
    fn yy_yanks_lines_without_changing_them() {
        // test_yy_yanks_whole_logical_line_in_text_normal
        let (mut core, registry) = setup("one\ntwo", 0);
        run_counted(&mut core, &registry, "field_yank_line", Some(2), &[]);
        assert_eq!(clipboard(&core), ("one\ntwo\n", true));
        assert_eq!(core.editor.flash.as_deref(), Some("yanked: one"));
        assert_eq!(state(&core), ("one\ntwo", 0));
    }

    #[test]
    fn d_capital_and_the_changes_cut_to_the_clipboard() {
        // test_D_deletes_to_end_of_logical_line_in_text_normal,
        // test_delete_and_change_operations_populate_clipboard
        let cases = [
            (
                "delete_to_end",
                "ab\ncd",
                1,
                "a",
                "b\ncd",
                VimMode::TextNormal,
            ),
            (
                "change_to_end",
                "ab\ncd",
                1,
                "a",
                "b\ncd",
                VimMode::TextInsert,
            ),
            (
                "change_line",
                "ab\ncd",
                4,
                "ab\n",
                "cd",
                VimMode::TextInsert,
            ),
            (
                "substitute_character",
                "abc",
                1,
                "ac",
                "b",
                VimMode::TextInsert,
            ),
        ];
        for (name, before, cursor, after, cut, mode) in cases {
            let (mut core, registry) = setup(before, cursor);
            run(&mut core, &registry, name, &[]);
            assert_eq!(state(&core).0, after, "{name}");
            assert_eq!(clipboard(&core), (cut, false), "{name}");
            assert_eq!(core.editor.modal.mode, mode, "{name}");
            // only text normal mode writes back at once
            let written = if mode == VimMode::TextNormal {
                after
            } else {
                before
            };
            assert_eq!(text(&core), written, "{name}");
        }
    }

    #[test]
    fn a_change_and_its_typing_undo_as_one_step() {
        let (mut core, registry) = setup("old", 0);
        run(&mut core, &registry, "change_line", &[]);
        edit_mut(&mut core).insert_text("new");
        run(&mut core, &registry, "exit_to_text_normal", &[]);
        assert_eq!(text(&core), "new");
        undo(&mut core, &registry);
        assert_eq!(text(&core), "old");
    }

    #[test]
    fn paste_goes_after_or_before_the_cursor() {
        // test_field_paste_after_and_before_cursor
        let (mut core, registry) = setup("ac", 0);
        core.editor.registers.set_unnamed("b", false);
        run(&mut core, &registry, "field_paste", &["--after"]);
        assert_eq!(state(&core), ("abc", 1));
        assert_eq!(text(&core), "abc");
        run_counted(&mut core, &registry, "field_paste", Some(2), &["--before"]);
        assert_eq!(state(&core), ("abbbc", 2));
    }

    #[test]
    fn paste_without_clipboard_content_does_nothing() {
        // test_field_paste_is_a_noop_without_clipboard_content
        let (mut core, registry) = setup("ab", 0);
        run(&mut core, &registry, "field_paste", &["--after"]);
        assert_eq!(state(&core), ("ab", 0));
    }

    #[test]
    fn a_linewise_paste_is_a_line_of_its_own() {
        // test_linewise_yank_pastes_as_a_line
        let (mut core, registry) = setup("one\ntwo", 0);
        core.editor.registers.set_unnamed("new", true);
        run(&mut core, &registry, "field_paste", &["--after"]);
        assert_eq!(state(&core), ("one\nnew\ntwo", 4));
        run(&mut core, &registry, "field_paste", &["--before"]);
        assert_eq!(state(&core), ("one\nnew\nnew\ntwo", 4));
        // a one-line field takes it at the cursor, newline dropped
        let (mut core, registry) = setup_field(FieldName::Actor, "ab", 0);
        core.editor.registers.set_unnamed("x\n", true);
        run(&mut core, &registry, "field_paste", &["--after"]);
        assert_eq!(state(&core).0, "axb");
    }

    #[test]
    fn visual_mode_anchors_at_the_cursor_and_leaves_clean() {
        // test_v_enters_text_visual_mode_anchored_at_cursor,
        // test_text_visual_exit_clears_anchor_without_mutating_buffer
        let (mut core, registry) = setup("foo bar", 4);
        run(&mut core, &registry, "enter_field_visual", &[]);
        assert_eq!(core.editor.modal.mode, VimMode::TextVisual);
        assert_eq!(edit(&core).visual_anchor(), Some(4));
        edit_mut(&mut core).pending_replace_visual = true;
        run(&mut core, &registry, "exit_field_visual", &[]);
        assert_eq!(core.editor.modal.mode, VimMode::TextNormal);
        assert_eq!(edit(&core).visual_anchor(), None);
        assert!(!edit(&core).pending_replace_visual);
        assert_eq!(text(&core), "foo bar");
    }

    #[test]
    fn bad_flags_are_refused() {
        let (mut core, registry) = setup("ab", 0);
        let id = registry.resolve("enter_insert").unwrap();
        let result = crate::cmd::run(&mut core, &registry, id, None, Argv::NONE);
        assert!(result.is_err());
        assert_eq!(core.editor.modal.mode, VimMode::TextNormal);
    }
}

/// vim's `<c-a>` and `<c-x>`: adds to the number under or after the
/// cursor on its line.
#[derive(Default)]
struct AddToNumber;

command!(
    AddToNumber,
    AsEdit,
    "add_to_number",
    "add N (times the count) to the number under or after the cursor on its line: 1 does what vim's <c-a> does, -1 its <c-x> (no key is bound: <c-x> is the palette)"
);

impl ParseArgs for AddToNumber {
    type Args<'a> = i64;

    fn parse(&self, argv: Argv<'_>) -> Result<i64, ArgError> {
        match (argv.get(0).map(str::parse::<i64>), argv.len()) {
            (Some(Ok(amount)), 1) => Ok(amount),
            _ => Err(ArgError::Invalid(
                "expected an amount, as 1 or -1".to_owned(),
            )),
        }
    }
}

impl Edit for AddToNumber {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, amount: i64) -> CommandResult {
        let amount = amount.saturating_mul(i64::from(count.unwrap_or(1).max(1)));
        let added = cx
            .editor_mut()
            .modal
            .field_edit
            .as_mut()
            .is_some_and(|edit| add_to_number(edit, amount));
        if added {
            commit_to(cx, VimMode::TextNormal)
        } else {
            Ok(())
        }
    }
}

/// Adds `amount` to the number under the cursor or the first one after
/// it on the cursor's line, a `-` right before it its sign, and leaves
/// the cursor on its last digit; `false` when the line has none from the
/// cursor on, or it would not fit. Leading zeros keep the width, as vim
/// does without octal in `nrformats`.
fn add_to_number(edit: &mut FieldEdit, amount: i64) -> bool {
    let cursor = edit.cursor();
    let (start, end) = edit.line_bounds(cursor);
    let line = &edit.buffer()[start..end];
    let bytes = line.as_bytes();
    let at = cursor - start;
    let mut first = if bytes.get(at).is_some_and(u8::is_ascii_digit) {
        bytes[..at]
            .iter()
            .rposition(|byte| !byte.is_ascii_digit())
            .map_or(0, |before| before + 1)
    } else {
        let Some(found) = bytes[at..].iter().position(u8::is_ascii_digit) else {
            return false;
        };
        at + found
    };
    let last = bytes[first..]
        .iter()
        .position(|byte| !byte.is_ascii_digit())
        .map_or(bytes.len(), |after| first + after);
    let digits = &line[first..last];
    if first > 0 && bytes[first - 1] == b'-' {
        first -= 1;
    }
    let Some(value) = line[first..last]
        .parse::<i64>()
        .ok()
        .and_then(|value| value.checked_add(amount))
    else {
        return false;
    };
    let width = if digits.len() > 1 && digits.starts_with('0') {
        digits.len()
    } else {
        0
    };
    let sign = if value < 0 { "-" } else { "" };
    let number = format!("{sign}{:0width$}", value.unsigned_abs());
    edit.replace_range(start + first..start + last, &number);
    edit.set_cursor(start + first + number.len() - 1);
    true
}

/// vim's insert-mode `<c-v>`, behind `await_char`: the next key's
/// character typed as it is, a tab or `<` as much as a letter.
#[derive(Default)]
struct InsertLiteral;

command!(
    InsertLiteral,
    AsEdit,
    "insert_literal",
    "type one character into the field at the cursor as it is; after await_char, the next key (vim's insert-mode <c-v>)",
    hidden
);

impl ParseArgs for InsertLiteral {
    type Args<'a> = char;

    fn parse(&self, argv: Argv<'_>) -> Result<char, ArgError> {
        let mut chars = argv.get(0).unwrap_or_default().chars();
        match (chars.next(), chars.next(), argv.len()) {
            (Some(character), None, 1) => Ok(character),
            _ => Err(ArgError::Invalid("expected one character".to_owned())),
        }
    }
}

impl Edit for InsertLiteral {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, character: char) -> CommandResult {
        let editor = cx.editor_mut();
        if editor.modal.mode == VimMode::TextInsert
            && let Some(edit) = editor.modal.field_edit.as_mut()
        {
            edit.insert_text(character.encode_utf8(&mut [0; 4]));
        }
        Ok(())
    }
}
