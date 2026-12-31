//! The operators a field motion's range feeds (`d`, `y`, `c`, `gu`, `gU`,
//! `g~`), the doubled case keys (`guu`) and their visual form (`u`, `U`).

use std::ops::Range;

use crate::cmd::ArgError;
use crate::cmd::field::helpers::{lines_down, swap_case};
use crate::cmd::field::{commit_to, cut, store, text_in, yanked_message};
use crate::cmd::field_base::{enter_normal, spec};
use crate::cmd::timing::merged::{change_lines, delete_lines, yank_lines};
use crate::cmd::{
    Argv, CommandError, CommandResult, Cx, Edit, FieldOperator, Handler, ParseArgs, Registry, Spec,
};
use crate::editor::{Editor, Modal};
use crate::field_edit::FieldEdit;
use crate::registers::WriteKind;
use crate::state::VimMode;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<Yank>()?;
    registry.add::<CaseLine>()?;
    registry.add::<VisualCase>()?;
    Ok(())
}

pub(super) fn all() -> [(Spec, Handler); 5] {
    [
        (
            spec("field_delete", "delete the text covered by a motion"),
            Handler::field_operator(Cut(VimMode::TextNormal)),
        ),
        (
            spec(
                "field_change",
                "delete the text covered by a motion and enter insert mode",
            ),
            Handler::field_operator(Cut(VimMode::TextInsert)),
        ),
        (
            spec("field_lowercase", "lowercase the text covered by a motion"),
            Handler::field_operator(CaseOperator(Case::Lower)),
        ),
        (
            spec("field_uppercase", "uppercase the text covered by a motion"),
            Handler::field_operator(CaseOperator(Case::Upper)),
        ),
        (
            spec(
                "field_swap_case",
                "swap the case of the text covered by a motion",
            ),
            Handler::field_operator(CaseOperator(Case::Swap)),
        ),
    ]
}

/// An operator that takes no words: the range is all it needs.
macro_rules! no_words {
    ($($operator:ty),*) => {$(
        impl ParseArgs for $operator {
            type Args<'a> = ();

            fn parse(&self, _: Argv<'_>) -> Result<(), ArgError> {
                Ok(())
            }
        }
    )*};
}

no_words!(Cut, Yank, CaseOperator);

/// `d` and `c`: cuts the range onto the clipboard, then goes to the
/// mode. Text normal mode writes the edit back; insert mode leaves that
/// to leaving it, so the change and the typing are one undo step, as in
/// vim.
struct Cut(VimMode);

impl FieldOperator for Cut {
    fn run(&self, cx: &mut Cx<'_>, range: Range<usize>, _: Option<u32>, (): ()) -> CommandResult {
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
        cut(edit, registers, name, range);
        if self.0 == VimMode::TextInsert {
            cx.editor_mut().set_mode(self.0);
            Ok(())
        } else {
            commit_to(cx, self.0)
        }
    }

    /// `dj` deletes the subtitles; `cj` empties the first and deletes
    /// the rest, then types into it.
    fn run_lines(&self, cx: &mut Cx<'_>, first: usize, last: usize, (): ()) -> CommandResult {
        if self.0 == VimMode::TextInsert {
            change_lines(cx, first, last)
        } else {
            delete_lines(cx, first, last)
        }
    }
}

#[derive(Default)]
struct Yank;

command!(
    Yank,
    AsFieldOperator,
    "field_yank",
    "yank the text covered by a motion to the clipboard",
    requires_count
);

impl FieldOperator for Yank {
    fn run(&self, cx: &mut Cx<'_>, range: Range<usize>, _: Option<u32>, (): ()) -> CommandResult {
        let editor = cx.editor_mut();
        let name = editor.register();
        let Editor {
            modal: Modal {
                field_edit: Some(edit),
                ..
            },
            registers,
            ..
        } = &mut *editor
        else {
            return Ok(());
        };
        let Some(text) = store(edit, registers, name, WriteKind::Yank, range.clone()) else {
            return Ok(());
        };
        let message = yanked_message(text);
        // as in vim, the cursor goes to the start of the yanked text
        // (`y0`, `yb`); `yw` leaves it where it is, and `yk` keeps its
        // column on the first row
        let start = match edit.linewise_rows {
            Some((first, _)) => edit.offset_for_row_col(first, edit.row_col(edit.cursor()).1),
            None => range.start,
        };
        edit.set_cursor(start);
        editor.flash(message);
        Ok(())
    }

    fn run_lines(&self, cx: &mut Cx<'_>, first: usize, last: usize, (): ()) -> CommandResult {
        yank_lines(cx, first, last)
    }
}

/// The case `gu`, `gU` and `g~` change to (Python's `CASE_CHANGES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Case {
    Lower,
    Upper,
    Swap,
}

impl Case {
    fn apply(self, text: &str) -> String {
        match self {
            Self::Lower => text.to_lowercase(),
            Self::Upper => text.to_uppercase(),
            Self::Swap => swap_case(text),
        }
    }
}

/// Changes `range` to `case`, the cursor on its start as in vim, and
/// writes it back (`_change_case`).
fn change_case(cx: &mut Cx<'_>, range: Range<usize>, case: Case) -> CommandResult {
    let Some(edit) = cx.editor_mut().modal.field_edit.as_mut() else {
        return Ok(());
    };
    let Some(changed) = text_in(edit, range.clone()).map(|text| case.apply(text)) else {
        return Ok(());
    };
    if range.is_empty() {
        return Ok(());
    }
    // a linewise range on the last line starts at the newline before it
    // (see lines_down); the cursor goes to the line after it
    let buffer = edit.buffer().as_bytes();
    let mut start = range.start;
    if buffer[start] == b'\n' && start > 0 && buffer[start - 1] != b'\n' {
        start += 1;
    }
    edit.replace_range(range, &changed);
    edit.set_cursor(start);
    commit_to(cx, VimMode::TextNormal)
}

struct CaseOperator(Case);

impl FieldOperator for CaseOperator {
    fn run(&self, cx: &mut Cx<'_>, range: Range<usize>, _: Option<u32>, (): ()) -> CommandResult {
        change_case(cx, range, self.0)
    }

    /// `guj`: the case of the edited field of each subtitle, the cursor
    /// going to the first, as vim's.
    fn run_lines(&self, cx: &mut Cx<'_>, first: usize, last: usize, (): ()) -> CommandResult {
        commit_to(cx, VimMode::TextNormal)?;
        let (document, editor, _) = cx.parts();
        let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
        let field = editor.modal.normal_field;
        for index in first..=last {
            let changed = self.0.apply(field.get(subs.line(index)));
            if field.get(subs.line(index)) != changed {
                field.set(subs.line_mut(index), &changed);
            }
        }
        subs.set_current(Some(first));
        enter_normal(cx, true);
        Ok(())
    }
}

/// `guu`, `gUU`, `g~~`: the case of the cursor's line and `count - 1`
/// below it.
#[derive(Default)]
struct CaseLine;

command!(
    CaseLine,
    AsEdit,
    "field_case_line",
    "change the case of the current line (and count-1 below it)",
    hidden,
    requires_count
);

/// The one word naming a [`Case`]: `lower`, `upper` or `swap`.
fn case_word(argv: Argv<'_>) -> Result<Case, ArgError> {
    match argv.get(0) {
        Some("lower") => Ok(Case::Lower),
        Some("upper") => Ok(Case::Upper),
        Some("swap") => Ok(Case::Swap),
        _ => Err(ArgError::Invalid(
            "expected lower, upper or swap".to_owned(),
        )),
    }
}

impl ParseArgs for CaseLine {
    type Args<'a> = Case;

    fn parse(&self, argv: Argv<'_>) -> Result<Case, ArgError> {
        case_word(argv)
    }
}

/// Visual `u`, `U`, `gu`, `gU`, `g~`: the selection's case, the cursor on
/// its start, back in text normal mode. Unlike normal mode's `u`, visual
/// `u` is no undo, as in vim.
#[derive(Default)]
struct VisualCase;

command!(
    VisualCase,
    AsEdit,
    "field_visual_case",
    "change the case of the visual selection (lower, upper or swap)",
    hidden
);

impl ParseArgs for VisualCase {
    type Args<'a> = Case;

    fn parse(&self, argv: Argv<'_>) -> Result<Case, ArgError> {
        case_word(argv)
    }
}

impl Edit for VisualCase {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, case: Case) -> CommandResult {
        let editor = cx.editor_mut();
        let Some(edit) = editor.modal.field_edit.as_mut() else {
            return Ok(());
        };
        let range = edit.selection();
        edit.set_visual_anchor(None);
        editor.set_mode(VimMode::TextNormal);
        match range {
            Some(range) => change_case(cx, range, case),
            None => Ok(()),
        }
    }
}

impl Edit for CaseLine {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, case: Case) -> CommandResult {
        let Some(edit) = cx.editor().modal.field_edit.as_ref() else {
            return Ok(());
        };
        let below = usize::try_from(count.unwrap_or(1).max(1) - 1).unwrap_or(usize::MAX);
        let range = line_span(edit, below);
        change_case(cx, range, case)
    }
}

/// The cursor's line and `below` lines under it, without the newline
/// [`lines_down`] takes along.
fn line_span(edit: &FieldEdit, below: usize) -> Range<usize> {
    let start = edit.line_bounds(edit.cursor()).0;
    let mut end = lines_down(edit, below).end;
    if end > 0 && edit.buffer().as_bytes()[end - 1] == b'\n' {
        end -= 1;
    }
    start..end
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::field::testing::{
        clipboard, operate, run, run_counted, setup, state, text, undo,
    };

    #[test]
    fn d_cuts_the_range_and_writes_it_back() {
        // test_delete_and_change_operations_populate_clipboard
        let (mut core, registry) = setup("foo bar", 0);
        operate(&mut core, &registry, "field_delete", 0..4);
        assert_eq!(state(&core), ("bar", 0));
        assert_eq!(clipboard(&core), ("foo ", false));
        assert_eq!(text(&core), "bar");
        assert_eq!(core.editor.modal.mode, VimMode::TextNormal);
        undo(&mut core, &registry);
        assert_eq!(text(&core), "foo bar");
    }

    #[test]
    fn c_cuts_the_range_and_types_over_it() {
        let (mut core, registry) = setup("foo bar", 4);
        operate(&mut core, &registry, "field_change", 4..7);
        assert_eq!(state(&core), ("foo ", 4));
        assert_eq!(clipboard(&core), ("bar", false));
        assert_eq!(core.editor.modal.mode, VimMode::TextInsert);
        assert_eq!(text(&core), "foo bar");
    }

    #[test]
    fn y_yanks_the_range_and_flashes_it() {
        // test_yank_operator_copies_motion_text
        let (mut core, registry) = setup("foo bar", 4);
        operate(&mut core, &registry, "field_yank", 0..3);
        assert_eq!(clipboard(&core), ("foo", false));
        assert_eq!(core.editor.flash.as_deref(), Some("yanked: foo"));
        // the cursor goes to the start of the yank, as in vim
        assert_eq!(state(&core), ("foo bar", 0));
    }

    #[test]
    fn the_case_operators_change_the_range() {
        // test_gu_gU_gtilde_change_case_of_motion_range
        let cases = [
            ("field_lowercase", "FOO Bar", "foo Bar"),
            ("field_uppercase", "foo bar", "FOO bar"),
            ("field_swap_case", "oNe two", "OnE two"),
        ];
        for (name, before, after) in cases {
            let (mut core, registry) = setup(before, 2);
            operate(&mut core, &registry, name, 0..3);
            assert_eq!(state(&core), (after, 0), "{name}");
            assert_eq!(text(&core), after);
        }
    }

    #[test]
    fn a_case_change_may_grow_the_text() {
        let (mut core, registry) = setup("straße", 0);
        operate(&mut core, &registry, "field_uppercase", 0..7);
        assert_eq!(state(&core), ("STRASSE", 0));
    }

    #[test]
    fn guu_changes_lines_without_their_newline() {
        // test_guu_gUU_gtilde_tilde_change_case_of_lines
        let (mut core, registry) = setup("ab\ncd\nef", 1);
        run(&mut core, &registry, "field_case_line", &["upper"]);
        assert_eq!(state(&core), ("AB\ncd\nef", 0));
        run_counted(&mut core, &registry, "field_case_line", Some(5), &["swap"]);
        assert_eq!(state(&core), ("ab\nCD\nEF", 0));
        // from the last line the range starts at the newline before it
        let (mut core, registry) = setup("ab\ncd", 4);
        run(&mut core, &registry, "field_case_line", &["upper"]);
        assert_eq!(state(&core), ("ab\nCD", 3));
    }

    #[test]
    fn an_empty_range_changes_nothing() {
        let (mut core, registry) = setup("", 0);
        run(&mut core, &registry, "field_case_line", &["upper"]);
        assert_eq!(state(&core), ("", 0));
        assert_eq!(core.editor.modal.mode, VimMode::TextNormal);
    }
}
