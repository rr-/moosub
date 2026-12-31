//! `flow`: Python's `FlowCommand` (`merged_commands.py`), `j` and `k` in
//! text normal mode, which go on into the next or previous subtitle at the
//! edge of the current one's text.

use std::ops::Range;

use crate::cmd::field_motion::moves::rows;
use crate::cmd::field_motion::{direction, times};
use crate::cmd::{ArgError, Argv, CommandError, FieldMotion, ParseArgs, Registry};
use crate::document::SubsNamespace;
use crate::field_edit::FieldEdit;
use crate::state::VimMode;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<Flow>()?;
    Ok(())
}

#[derive(Default)]
struct Flow;

command!(
    Flow,
    AsFieldMotion,
    "flow",
    "move down/up a text line, on into the next/previous subtitle at the first/last line of the current one",
    requires_count
);

impl ParseArgs for Flow {
    /// Whether it goes up.
    type Args<'a> = bool;

    fn parse(&self, argv: Argv<'_>) -> Result<bool, ArgError> {
        direction(argv)
    }
}

/// The first and last row `count` rows down (up with `up`) span from the
/// cursor's, clamped to the field; `None` from the last row down or the
/// first up.
fn spanned_rows(edit: &FieldEdit, count: Option<u32>, up: bool) -> Option<(usize, usize)> {
    let row = edit.row_col(edit.cursor()).0;
    let last = edit.line_count() - 1;
    if up {
        (row > 0).then(|| (row.saturating_sub(times(count)), row))
    } else {
        (row < last).then(|| (row, row.saturating_add(times(count)).min(last)))
    }
}

impl FieldMotion for Flow {
    /// Under an operator (`dj`, `cj`, `yk`): whole text lines, as vim,
    /// within the subtitle; `cj` leaves one empty line to type into.
    /// Nothing on the last row going down or the first going up, where
    /// vim's `dj` and `yk` fail.
    fn range(
        &self,
        edit: &FieldEdit,
        operator: Option<&str>,
        count: Option<u32>,
        up: bool,
    ) -> Option<Range<usize>> {
        let (first, last) = spanned_rows(edit, count, up)?;
        if operator == Some("field_change") {
            return Some(
                edit.offset_for_row_col(first, 0)..edit.offset_for_row_col(last, usize::MAX),
            );
        }
        Some(rows(edit, first, last))
    }

    fn spanned(&self, edit: &mut FieldEdit, count: Option<u32>, up: bool) {
        edit.linewise_rows = spanned_rows(edit, count, up);
    }

    fn linewise(&self) -> bool {
        true
    }

    /// With no document there is nowhere to flow to; it stays.
    fn navigate(&self, _: &mut FieldEdit, _: VimMode, _: Option<u32>, _: bool) -> bool {
        true
    }

    fn navigate_lines(
        &self,
        edit: &mut FieldEdit,
        subs: &mut SubsNamespace,
        mode: VimMode,
        count: Option<u32>,
        up: bool,
    ) -> bool {
        // normal mode keeps the cursor on a character, short rows too
        let on_char = |edit: &FieldEdit, row: usize, column: usize| {
            let length = edit.lines().nth(row).unwrap_or_default().chars().count();
            let column = if mode == VimMode::TextInsert {
                column
            } else {
                column.min(length.saturating_sub(1))
            };
            edit.offset_for_row_col(row, column)
        };
        for _ in 0..times(count) {
            let (row, column) = edit.row_col(edit.cursor());
            let column = edit.preferred_col.unwrap_or(column);
            let last_row = edit.line_count() - 1;
            let next_row = if up {
                row.checked_sub(1)
            } else {
                Some(row + 1)
            };
            if let Some(next_row) = next_row.filter(|&next| next <= last_row) {
                let target = on_char(edit, next_row, column);
                edit.place_cursor(target);
                edit.preferred_col = Some(column);
                continue;
            }
            let Some(current) = subs.current_sub() else {
                return true;
            };
            let target = if up {
                current.checked_sub(1)
            } else {
                Some(current + 1)
            };
            let Some(target) = target.filter(|&target| target < subs.count()) else {
                return true;
            };
            // what the buffer holds is written back before it leaves the
            // line, so nothing typed or joined is dropped
            edit.commit(subs);
            subs.set_current(Some(target));
            edit.reopen(subs, edit.field, target);
            let land_row = if up { edit.line_count() - 1 } else { 0 };
            let length = edit
                .lines()
                .nth(land_row)
                .unwrap_or_default()
                .chars()
                .count();
            let at = edit.offset_for_row_col(land_row, column.min(length.saturating_sub(1)));
            edit.place_cursor(at);
            edit.preferred_col = Some(column);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::cmd::Argv;
    use crate::cmd::testing::setup;
    use crate::cmd::{motion_range, navigate};
    use crate::field_edit::{FieldEdit, FieldName};
    use crate::state::VimMode;

    fn open(core: &mut crate::session::Core, index: usize, cursor: usize) {
        let subs = &mut core.documents.active_mut().unwrap().document.subs;
        subs.set_current(Some(index));
        let text = subs.line(index).text.clone();
        core.editor.modal.field_edit = Some(FieldEdit::new(FieldName::Text, index, text, cursor));
        core.editor.set_mode(VimMode::TextNormal);
    }

    // j and k flow across subtitles
    #[test]
    fn flow_goes_on_into_the_neighbouring_subtitles_keeping_the_column() {
        let (mut core, registry) = setup(3);
        {
            let subs = &mut core.documents.active_mut().unwrap().document.subs;
            subs.line_mut(0).text = "abcdef\nxy".into();
            subs.line_mut(1).text = "12345\nlast row".into();
        }
        open(&mut core, 0, 4);
        let flow = registry.resolve("flow").unwrap();
        let step = |core: &mut crate::session::Core, word: &str| {
            navigate(core, &registry, flow, None, Argv::Strs(&[word])).unwrap();
            let edit = core.editor.modal.field_edit.as_ref().unwrap();
            (edit.subtitle_index, edit.row_col(edit.cursor()))
        };
        assert_eq!(step(&mut core, "1"), (0, (1, 1)));
        assert_eq!(step(&mut core, "1"), (1, (0, 4)));
        assert_eq!(step(&mut core, "-1"), (0, (1, 1)));
        assert_eq!(step(&mut core, "-1"), (0, (0, 4)));
        assert_eq!(step(&mut core, "-1"), (0, (0, 4)));
        navigate(&mut core, &registry, flow, Some(3), Argv::Strs(&["1"])).unwrap();
        let edit = core.editor.modal.field_edit.as_ref().unwrap();
        assert_eq!(
            (edit.subtitle_index, edit.row_col(edit.cursor())),
            (1, (1, 4))
        );
        let subs = &core.documents.active().unwrap().document.subs;
        assert_eq!(subs.current_sub(), Some(1));
    }

    #[test]
    fn flow_spans_whole_rows_of_this_subtitle_under_an_operator() {
        let (mut core, registry) = setup(2);
        core.documents
            .active_mut()
            .unwrap()
            .document
            .subs
            .line_mut(0)
            .text = "ab\ncd\nef".into();
        open(&mut core, 0, 0);
        let flow = registry.resolve("flow").unwrap();
        let delete = registry.resolve("field_delete").unwrap();
        let change = registry.resolve("field_change").unwrap();
        let range = |core: &crate::session::Core, operator, count| {
            motion_range(
                core,
                &registry,
                flow,
                Some(operator),
                count,
                Argv::Strs(&["1"]),
            )
            .unwrap()
        };
        assert_eq!(range(&core, delete, None), Some(0..6));
        assert_eq!(range(&core, change, None), Some(0..5));
        assert_eq!(range(&core, delete, Some(9)), Some(0..8));
    }
}
