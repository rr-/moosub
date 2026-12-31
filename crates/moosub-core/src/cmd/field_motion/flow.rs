//! The up and down motions of normal mode, where a subtitle is vim's
//! line and its rows (`\N`) are its screen lines: `line_down` and
//! `line_up` (vim's `j` and `k`) go to the next or previous subtitle,
//! and under an operator span whole subtitles; `row_down` and `row_up`
//! (`gj`, `gk`) go a row, on into the neighbouring subtitle at the edge
//! of the current one's text (Python's `FlowCommand`), and under an
//! operator span characters up to the same column of the row, never past
//! the subtitle's edge.

use std::ops::Range;

use crate::cmd::field_motion::times;
use crate::cmd::{
    ArgError, Argv, CommandError, FieldMotion, Handler, LineSpan, ParseArgs, Registry, Spec,
};
use crate::document::SubsNamespace;
use crate::field_edit::FieldEdit;
use crate::state::VimMode;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    let spec =
        |name: &str, description: &str| Spec::new(name).describe(description).requires_count();
    registry.register_all([
        (
            spec(
                "row_down",
                "move down a text row, on into the next subtitle at the last row of the current one (vim's gj)",
            ),
            Handler::field_motion(Row { up: false }),
        ),
        (
            spec(
                "row_up",
                "move up a text row, on into the previous subtitle at the first row of the current one (vim's gk)",
            ),
            Handler::field_motion(Row { up: true }),
        ),
        (
            spec(
                "line_down",
                "move down a subtitle, keeping the column; under an operator, whole subtitles (vim's j)",
            ),
            Handler::field_motion(Line { up: false }),
        ),
        (
            spec(
                "line_up",
                "move up a subtitle, keeping the column; under an operator, whole subtitles (vim's k)",
            ),
            Handler::field_motion(Line { up: true }),
        ),
    ])
}

/// `row_down` and `row_up`.
struct Row {
    up: bool,
}

/// `line_down` and `line_up`.
struct Line {
    up: bool,
}

impl ParseArgs for Row {
    type Args<'a> = ();

    fn parse(&self, _: Argv<'_>) -> Result<(), ArgError> {
        Ok(())
    }
}

impl ParseArgs for Line {
    type Args<'a> = ();

    fn parse(&self, _: Argv<'_>) -> Result<(), ArgError> {
        Ok(())
    }
}

/// Where normal mode puts the cursor at `column` (in characters) of
/// `row`: on a character, short rows too; insert mode may sit after the
/// last one.
fn on_char(edit: &FieldEdit, mode: VimMode, row: usize, column: usize) -> usize {
    let length = edit.lines().nth(row).unwrap_or_default().chars().count();
    let column = if mode == VimMode::TextInsert {
        column
    } else {
        column.min(length.saturating_sub(1))
    };
    edit.offset_for_row_col(row, column)
}

impl Row {
    /// The row `count` rows on from the cursor's within the field, `None`
    /// past its edge.
    fn target_row(&self, edit: &FieldEdit, count: Option<u32>) -> Option<usize> {
        let row = edit.row_col(edit.cursor()).0;
        let target = if self.up {
            row.checked_sub(times(count))
        } else {
            row.checked_add(times(count))
        };
        target.filter(|&target| target < edit.line_count())
    }
}

impl FieldMotion for Row {
    /// Under an operator (`dgj`): the characters from the cursor to the
    /// same column `count` rows on, exclusive as vim's `gj`; nothing past
    /// the subtitle's first or last row.
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        count: Option<u32>,
        (): (),
    ) -> Option<Range<usize>> {
        let target = self.target_row(edit, count)?;
        let column = edit
            .preferred_col
            .unwrap_or_else(|| edit.row_col(edit.cursor()).1);
        let to = on_char(edit, VimMode::TextNormal, target, column);
        let cursor = edit.cursor();
        Some(cursor.min(to)..cursor.max(to))
    }

    fn fails_when_empty(&self) -> bool {
        true
    }

    /// With no document there is nowhere to flow to: it goes as far as
    /// the field's edge.
    fn navigate(&self, edit: &mut FieldEdit, mode: VimMode, count: Option<u32>, (): ()) -> bool {
        let column = edit
            .preferred_col
            .unwrap_or_else(|| edit.row_col(edit.cursor()).1);
        let row = edit.row_col(edit.cursor()).0;
        let last = edit.line_count() - 1;
        let target = if self.up {
            row.saturating_sub(times(count))
        } else {
            row.saturating_add(times(count)).min(last)
        };
        let at = on_char(edit, mode, target, column);
        edit.place_cursor(at);
        edit.preferred_col = Some(column);
        target != row
    }

    fn navigate_lines(
        &self,
        edit: &mut FieldEdit,
        subs: &mut SubsNamespace,
        mode: VimMode,
        count: Option<u32>,
        (): (),
    ) -> bool {
        let mut moved = false;
        for _ in 0..times(count) {
            let (row, column) = edit.row_col(edit.cursor());
            let column = edit.preferred_col.unwrap_or(column);
            let next_row = if self.up {
                row.checked_sub(1)
            } else {
                Some(row + 1)
            };
            if let Some(next_row) = next_row.filter(|&next| next < edit.line_count()) {
                let target = on_char(edit, mode, next_row, column);
                edit.place_cursor(target);
                edit.preferred_col = Some(column);
                moved = true;
                continue;
            }
            // a visual selection stays in its subtitle's text
            if mode == VimMode::TextVisual {
                break;
            }
            let Some(target) = neighbour(subs, self.up) else {
                break;
            };
            open_sub(edit, subs, target);
            let land_row = if self.up { edit.line_count() - 1 } else { 0 };
            let at = on_char(edit, mode, land_row, column);
            edit.place_cursor(at);
            edit.preferred_col = Some(column);
            moved = true;
        }
        moved
    }
}

/// Makes subtitle `target` the current one and opens its field in the
/// buffer, for a motion that goes on into another subtitle. What the
/// buffer holds is written back before it leaves the line, so nothing
/// typed or joined is dropped.
pub(super) fn open_sub(edit: &mut FieldEdit, subs: &mut SubsNamespace, target: usize) {
    edit.commit(subs);
    subs.set_current(Some(target));
    edit.reopen(subs, edit.field, target);
}

/// The subtitle after the current one (before it with `up`), if any.
fn neighbour(subs: &SubsNamespace, up: bool) -> Option<usize> {
    let current = subs.current_sub()?;
    let target = if up {
        current.checked_sub(1)
    } else {
        Some(current + 1)
    };
    target.filter(|&target| target < subs.count())
}

impl FieldMotion for Line {
    /// It spans whole subtitles ([`lines`](Self::lines)), no characters.
    fn range(
        &self,
        _: &FieldEdit,
        _: Option<&str>,
        _: Option<u32>,
        (): (),
    ) -> Option<Range<usize>> {
        None
    }

    fn linewise(&self) -> bool {
        true
    }

    /// The current subtitle and `count` below (above with `up`), clamped
    /// to the document as vim's `d9j` near the end; nothing from the last
    /// subtitle down or the first up.
    fn lines(&self, current: usize, count_lines: usize, count: Option<u32>, (): ()) -> LineSpan {
        let last = count_lines.saturating_sub(1);
        match self.up {
            true if current > 0 => LineSpan::Lines(current.saturating_sub(times(count)), current),
            false if current < last => {
                LineSpan::Lines(current, current.saturating_add(times(count)).min(last))
            }
            _ => LineSpan::Nothing,
        }
    }

    /// With no document there is no other subtitle to go to.
    fn navigate(&self, _: &mut FieldEdit, _: VimMode, _: Option<u32>, (): ()) -> bool {
        false
    }

    /// Goes `count` subtitles on, clamped, keeping the column in the
    /// subtitle's text as vim's `j` keeps it in a wrapped line, rows and
    /// all; a visual selection stays in its subtitle's text.
    fn navigate_lines(
        &self,
        edit: &mut FieldEdit,
        subs: &mut SubsNamespace,
        mode: VimMode,
        count: Option<u32>,
        (): (),
    ) -> bool {
        let Some(current) = subs.current_sub() else {
            return false;
        };
        let target = if self.up {
            current.saturating_sub(times(count))
        } else {
            current
                .saturating_add(times(count))
                .min(subs.count().saturating_sub(1))
        };
        if target == current || mode == VimMode::TextVisual {
            return false;
        }
        let column = edit
            .preferred_col
            .unwrap_or_else(|| edit.buffer()[..edit.cursor()].chars().count());
        open_sub(edit, subs, target);
        let length = edit.buffer().chars().count();
        let landing = if mode == VimMode::TextInsert {
            column.min(length)
        } else {
            column.min(length.saturating_sub(1))
        };
        let at = edit
            .buffer()
            .char_indices()
            .nth(landing)
            .map_or(edit.buffer().len(), |(at, _)| at);
        edit.place_cursor(at);
        edit.preferred_col = Some(column);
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

    fn at(core: &crate::session::Core) -> (usize, (usize, usize)) {
        let edit = core.editor.modal.field_edit.as_ref().unwrap();
        (edit.subtitle_index, edit.row_col(edit.cursor()))
    }

    // gj and gk flow across subtitles
    #[test]
    fn rows_go_on_into_the_neighbouring_subtitles_keeping_the_column() {
        let (mut core, registry) = setup(3);
        {
            let subs = &mut core.documents.active_mut().unwrap().document.subs;
            subs.line_mut(0).text = "abcdef\nxy".into();
            subs.line_mut(1).text = "12345\nlast row".into();
        }
        open(&mut core, 0, 4);
        let down = registry.resolve("row_down").unwrap();
        let up = registry.resolve("row_up").unwrap();
        let step = |core: &mut crate::session::Core, id| {
            navigate(core, &registry, id, None, Argv::NONE).unwrap();
            at(core)
        };
        assert_eq!(step(&mut core, down), (0, (1, 1)));
        assert_eq!(step(&mut core, down), (1, (0, 4)));
        assert_eq!(step(&mut core, up), (0, (1, 1)));
        assert_eq!(step(&mut core, up), (0, (0, 4)));
        assert_eq!(step(&mut core, up), (0, (0, 4)));
        navigate(&mut core, &registry, down, Some(3), Argv::NONE).unwrap();
        assert_eq!(at(&core), (1, (1, 4)));
        let subs = &core.documents.active().unwrap().document.subs;
        assert_eq!(subs.current_sub(), Some(1));
    }

    // j and k go by subtitle, keeping the column in its text
    #[test]
    fn lines_go_a_subtitle_keeping_the_column_across_rows() {
        let (mut core, registry) = setup(3);
        {
            let subs = &mut core.documents.active_mut().unwrap().document.subs;
            subs.line_mut(0).text = "ab\ncdef".into();
            subs.line_mut(1).text = "x".into();
            subs.line_mut(2).text = "0123456789".into();
        }
        open(&mut core, 0, 5);
        let down = registry.resolve("line_down").unwrap();
        let up = registry.resolve("line_up").unwrap();
        let step = |core: &mut crate::session::Core, id| {
            let moved = navigate(core, &registry, id, None, Argv::NONE).unwrap();
            (moved, at(core))
        };
        assert_eq!(step(&mut core, down), (true, (1, (0, 0))));
        assert_eq!(step(&mut core, down), (true, (2, (0, 5))));
        assert_eq!(step(&mut core, down), (false, (2, (0, 5))));
        navigate(&mut core, &registry, up, Some(5), Argv::NONE).unwrap();
        assert_eq!(at(&core), (0, (1, 2)));
    }

    #[test]
    fn rows_span_characters_of_this_subtitle_under_an_operator() {
        let (mut core, registry) = setup(2);
        core.documents
            .active_mut()
            .unwrap()
            .document
            .subs
            .line_mut(0)
            .text = "ab\ncd\nef".into();
        open(&mut core, 0, 1);
        let delete = registry.resolve("field_delete").unwrap();
        let range = |core: &crate::session::Core, motion: &str, count| {
            let motion = registry.resolve(motion).unwrap();
            motion_range(core, &registry, motion, Some(delete), count, Argv::NONE).unwrap()
        };
        assert_eq!(range(&core, "row_down", None), Some(1..4));
        assert_eq!(range(&core, "row_down", Some(2)), Some(1..7));
        assert_eq!(range(&core, "row_down", Some(3)), None);
        assert_eq!(range(&core, "row_up", None), None);
        assert_eq!(range(&core, "line_down", None), None);
    }
}
