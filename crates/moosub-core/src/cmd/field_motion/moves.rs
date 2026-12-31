//! Moving by characters, words and lines: `char`, `home`, `end`,
//! `first_non_blank`, `last_non_blank`, `word`, `big_word`, `word_end`,
//! `big_word_end`, `up`, `down`, `line`, `first_row` and `last_row`.

use std::ops::Range;

use crate::cmd::ArgError;
use crate::cmd::field_motion::flow::open_sub;
use crate::cmd::field_motion::{direction, no_words, scan, times};
use crate::cmd::{Argv, CommandError, FieldMotion, LineSpan, ParseArgs, Registry};
use crate::document::SubsNamespace;
use crate::field_edit::FieldEdit;
use crate::state::VimMode;

/// The operator `cw` and `cW` span differently under.
const CHANGE: &str = "field_change";

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<Char>()?;
    registry.add::<Home<false>>()?;
    registry.add::<Home<true>>()?;
    registry.add::<End<false>>()?;
    registry.add::<End<true>>()?;
    registry.add::<FirstNonBlank<false>>()?;
    registry.add::<FirstNonBlank<true>>()?;
    registry.add::<LastNonBlank<false>>()?;
    registry.add::<LastNonBlank<true>>()?;
    registry.add::<Word<false>>()?;
    registry.add::<Word<true>>()?;
    registry.add::<WordEnd<false>>()?;
    registry.add::<WordEnd<true>>()?;
    registry.add::<Vertical<true>>()?;
    registry.add::<Vertical<false>>()?;
    registry.add::<Line>()?;
    registry.add::<RowTo<false>>()?;
    registry.add::<RowTo<true>>()?;
    Ok(())
}

/// `step` applied `count` times from `from`, stopping once it stays put.
fn repeat(from: usize, count: Option<u32>, step: impl Fn(usize) -> usize) -> usize {
    let mut at = from;
    for _ in 0..times(count) {
        let next = step(at);
        if next == at {
            break;
        }
        at = next;
    }
    at
}

/// From the cursor to `target`, whichever side it is on; `None` when it
/// is the cursor.
fn to_target(edit: &FieldEdit, target: usize) -> Option<Range<usize>> {
    let cursor = edit.cursor();
    match target.cmp(&cursor) {
        std::cmp::Ordering::Less => Some(target..cursor),
        std::cmp::Ordering::Equal => None,
        std::cmp::Ordering::Greater => Some(cursor..target),
    }
}

/// Whole rows `a` to `b` (either order, clamped), linewise: with the
/// newline after them, or the one before when they end the buffer
/// (`range_line_delta`, `range_current_line`).
pub(super) fn rows(edit: &FieldEdit, a: usize, b: usize) -> Range<usize> {
    let last = edit.line_count() - 1;
    let (top, bottom) = (a.min(b).min(last), a.max(b).min(last));
    let start = edit.offset_for_row_col(top, 0);
    let end = edit.offset_for_row_col(bottom, usize::MAX);
    if end < edit.buffer().len() {
        start..end + 1
    } else {
        start.saturating_sub(1)..end
    }
}

/// `h`, `l` and the arrows: `char -1` and `char 1`.
#[derive(Default)]
struct Char;

command!(
    Char,
    AsFieldMotion,
    "char",
    "move the cursor left or right by a character",
    hidden,
    requires_count
);

impl ParseArgs for Char {
    type Args<'a> = bool;

    fn parse(&self, argv: Argv<'_>) -> Result<bool, ArgError> {
        direction(argv)
    }
}

impl FieldMotion for Char {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        count: Option<u32>,
        backward: bool,
    ) -> Option<Range<usize>> {
        let cursor = edit.cursor();
        let target = if backward {
            edit.backward(cursor, times(count))
        } else {
            edit.forward(cursor, times(count))
        };
        to_target(edit, target)
    }

    /// Stays on the cursor's line; in normal mode on its last character.
    fn navigate(
        &self,
        edit: &mut FieldEdit,
        mode: VimMode,
        count: Option<u32>,
        backward: bool,
    ) -> bool {
        let cursor = edit.cursor();
        let (start, end) = edit.line_bounds(cursor);
        let target = if backward {
            edit.backward(cursor, times(count)).max(start)
        } else {
            // Python's `end - 1` on an empty line is the newline before
            // it; the line's start is the last place on it
            let limit = if mode == VimMode::TextInsert {
                end
            } else {
                edit.prev_boundary(end).max(start)
            };
            edit.forward(cursor, times(count)).min(limit)
        };
        edit.set_cursor(target);
        true
    }
}

/// `0` and `g0`: the start of the field (a subtitle is vim's line) or,
/// `ROW`, of the cursor's row.
#[derive(Default)]
struct Home<const ROW: bool>;

command!(
    Home<false>,
    AsFieldMotion,
    "field_home",
    "move the cursor to the start of the field (the subtitle's first row)",
    hidden,
    requires_count
);

command!(
    Home<true>,
    AsFieldMotion,
    "home",
    "move the cursor to the start of the row",
    hidden,
    requires_count
);

/// `$` and `g$`: the end of the field or, `ROW`, of the cursor's row.
#[derive(Default)]
struct End<const ROW: bool>;

command!(
    End<false>,
    AsFieldMotion,
    "field_end",
    "move the cursor to the end of the field (the subtitle's last row), or with a count to the end of the row that many rows down less one",
    hidden,
    requires_count
);

command!(
    End<true>,
    AsFieldMotion,
    "end",
    "move the cursor to the end of the row",
    hidden,
    requires_count
);

/// `^` and `g^`: the first non-blank character of the field, on its
/// first row, or, `ROW`, of the cursor's row.
#[derive(Default)]
struct FirstNonBlank<const ROW: bool>;

command!(
    FirstNonBlank<false>,
    AsFieldMotion,
    "field_first_non_blank",
    "move the cursor to the first non-blank character of the field (on the subtitle's first row)",
    hidden,
    requires_count
);

command!(
    FirstNonBlank<true>,
    AsFieldMotion,
    "first_non_blank",
    "move the cursor to the first non-blank character of the row",
    hidden,
    requires_count
);

/// Where `0` and `$` (`ROW`: `g0` and `g$`) go: the field's or the
/// cursor's row's start and end.
fn bounds<const ROW: bool>(edit: &FieldEdit) -> (usize, usize) {
    if ROW {
        edit.line_bounds(edit.cursor())
    } else {
        (0, edit.buffer().len())
    }
}

/// Where `$` (`ROW`: `g$`) goes: [`bounds`]' end, or with a count of
/// 2 or more (`$` only) the end of the row below that many rows less one.
fn end_of<const ROW: bool>(edit: &FieldEdit, count: Option<u32>) -> usize {
    if ROW {
        return bounds::<ROW>(edit).1;
    }
    edit.end_for_count(count.unwrap_or(1) as usize)
}

/// Where `^` (`ROW`: `g^`) goes: past the blanks of the field's first
/// row or of the cursor's.
fn first_non_blank<const ROW: bool>(edit: &FieldEdit) -> usize {
    if ROW {
        return non_blank_bounds(edit).0;
    }
    let buffer = edit.buffer();
    buffer.len() - buffer.trim_start_matches([' ', '\t']).len()
}

/// `g_`: the last non-blank character of the field, on its last row,
/// or, `ROW`, of the cursor's row.
#[derive(Default)]
struct LastNonBlank<const ROW: bool>;

command!(
    LastNonBlank<false>,
    AsFieldMotion,
    "field_last_non_blank",
    "move the cursor to the last non-blank character of the field (on the subtitle's last row)",
    hidden,
    requires_count
);

command!(
    LastNonBlank<true>,
    AsFieldMotion,
    "last_non_blank",
    "move the cursor to the last non-blank character of the row",
    hidden,
    requires_count
);

/// Where `g_` (`ROW`: on the cursor's row) goes: the last non-blank
/// character of the field or of the cursor's row.
fn last_non_blank<const ROW: bool>(edit: &FieldEdit) -> usize {
    if ROW {
        return non_blank_bounds(edit).1;
    }
    let trimmed = edit.buffer().trim_end();
    trimmed.char_indices().next_back().map_or(0, |(at, _)| at)
}

/// Where the blanks around the cursor's line end: the first non-blank
/// character's offset and the last one's (the line's start for both on
/// a blank line).
fn non_blank_bounds(edit: &FieldEdit) -> (usize, usize) {
    let (start, end) = edit.line_bounds(edit.cursor());
    let line = &edit.buffer()[start..end];
    let first = start + (line.len() - line.trim_start().len());
    let trimmed = line.trim_end();
    let last = trimmed
        .char_indices()
        .next_back()
        .map_or(start, |(at, _)| start + at);
    (first, last)
}

/// `up` and `down`: rows above or below, linewise for an operator.
#[derive(Default)]
struct Vertical<const DOWN: bool>;

command!(
    Vertical<false>,
    AsFieldMotion,
    "up",
    "move the cursor up a line",
    hidden,
    requires_count
);

command!(
    Vertical<true>,
    AsFieldMotion,
    "down",
    "move the cursor down a line",
    hidden,
    requires_count
);

/// vim's `_`: the cursor's row and the count-1 below it, linewise, so
/// `d_` is `dd` and `d3_` is `3dd`; on its own it goes to the first
/// non-blank character count-1 rows down.
#[derive(Default)]
struct Line;

command!(
    Line,
    AsFieldMotion,
    "line",
    "select the current line and count-1 below, whole (vim's _); alone, go to the first non-blank count-1 lines down",
    hidden,
    requires_count
);

impl Line {
    /// The cursor's row and the last row spanned, clamped to the field.
    fn rows(edit: &FieldEdit, count: Option<u32>) -> (usize, usize) {
        let row = edit.row_col(edit.cursor()).0;
        let last = edit.line_count() - 1;
        (row, row.saturating_add(times(count) - 1).min(last))
    }
}

no_words!(Line);
no_words!(LastNonBlank<ROW>);
no_words!(Home<ROW>);
no_words!(End<ROW>);
no_words!(FirstNonBlank<ROW>);
no_words!(Vertical<DOWN>);

impl<const ROW: bool> FieldMotion for Home<ROW> {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        _: Option<u32>,
        (): (),
    ) -> Option<Range<usize>> {
        to_target(edit, bounds::<ROW>(edit).0)
    }

    fn navigate(&self, edit: &mut FieldEdit, _: VimMode, _: Option<u32>, (): ()) -> bool {
        edit.set_cursor(bounds::<ROW>(edit).0);
        true
    }
}

impl<const ROW: bool> FieldMotion for End<ROW> {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        count: Option<u32>,
        (): (),
    ) -> Option<Range<usize>> {
        to_target(edit, end_of::<ROW>(edit, count))
    }

    /// In normal mode onto the last character.
    fn navigate(&self, edit: &mut FieldEdit, mode: VimMode, count: Option<u32>, (): ()) -> bool {
        let cursor = edit.cursor();
        let end = end_of::<ROW>(edit, count);
        let target = if mode == VimMode::TextInsert {
            end
        } else {
            edit.prev_boundary(end).max(cursor)
        };
        edit.set_cursor(target);
        true
    }
}

impl<const ROW: bool> FieldMotion for FirstNonBlank<ROW> {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        _: Option<u32>,
        (): (),
    ) -> Option<Range<usize>> {
        to_target(edit, first_non_blank::<ROW>(edit))
    }

    fn navigate(&self, edit: &mut FieldEdit, _: VimMode, _: Option<u32>, (): ()) -> bool {
        edit.set_cursor(first_non_blank::<ROW>(edit));
        true
    }
}

impl<const ROW: bool> FieldMotion for LastNonBlank<ROW> {
    /// Inclusive, as in vim: `dg_` takes the last non-blank character.
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        _: Option<u32>,
        (): (),
    ) -> Option<Range<usize>> {
        let (cursor, last) = (edit.cursor(), last_non_blank::<ROW>(edit));
        let (from, to) = (cursor.min(last), cursor.max(last));
        Some(from..edit.next_boundary(to)).filter(|range| !range.is_empty())
    }

    fn navigate(&self, edit: &mut FieldEdit, _: VimMode, _: Option<u32>, (): ()) -> bool {
        edit.set_cursor(last_non_blank::<ROW>(edit));
        true
    }
}

impl<const DOWN: bool> Vertical<DOWN> {
    /// The row `count` rows away, clamped to the buffer.
    fn target_row(edit: &FieldEdit, count: Option<u32>) -> usize {
        let row = edit.row_col(edit.cursor()).0;
        if DOWN {
            row.saturating_add(times(count)).min(edit.line_count() - 1)
        } else {
            row.saturating_sub(times(count))
        }
    }
}

impl<const DOWN: bool> FieldMotion for Vertical<DOWN> {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        count: Option<u32>,
        (): (),
    ) -> Option<Range<usize>> {
        let row = edit.row_col(edit.cursor()).0;
        Some(rows(edit, row, Self::target_row(edit, count)))
    }

    /// Keeps the column it started from across short rows
    /// (`move_vertical`).
    fn navigate(&self, edit: &mut FieldEdit, _: VimMode, count: Option<u32>, (): ()) -> bool {
        let column = edit
            .preferred_col
            .unwrap_or_else(|| edit.row_col(edit.cursor()).1);
        let target = edit.offset_for_row_col(Self::target_row(edit, count), column);
        edit.place_cursor(target);
        edit.preferred_col = Some(column);
        true
    }
}

impl FieldMotion for Line {
    /// `c_` keeps the last row's line break, as `cc`, so there is a line
    /// left to type into.
    fn range(
        &self,
        edit: &FieldEdit,
        operator: Option<&str>,
        count: Option<u32>,
        (): (),
    ) -> Option<Range<usize>> {
        let (first, last) = Self::rows(edit, count);
        if operator == Some(CHANGE) {
            return Some(
                edit.offset_for_row_col(first, 0)..edit.offset_for_row_col(last, usize::MAX),
            );
        }
        Some(rows(edit, first, last))
    }

    fn spanned(&self, edit: &mut FieldEdit, count: Option<u32>, (): ()) {
        edit.linewise_rows = Some(Self::rows(edit, count));
    }

    fn linewise(&self) -> bool {
        true
    }

    /// Under an operator, the current subtitle and `count - 1` below, as
    /// `dd` takes them (`d3_`).
    fn lines(&self, current: usize, count_lines: usize, count: Option<u32>, (): ()) -> LineSpan {
        let last = count_lines.saturating_sub(1);
        LineSpan::Lines(current, current.saturating_add(times(count) - 1).min(last))
    }

    fn navigate(&self, edit: &mut FieldEdit, _: VimMode, count: Option<u32>, (): ()) -> bool {
        let row = Self::rows(edit, count).1;
        edit.set_cursor(edit.offset_for_row_col(row, 0));
        edit.set_cursor(non_blank_bounds(edit).0);
        true
    }
}

/// `gg` and `G` after an operator (`dgg`, `yG`): the subtitles from the
/// current one to the first or last, or to subtitle `count` (from 1)
/// when one is typed ([`FieldMotion::lines`]); its rows only where a
/// frontend asks for the range. Plain `gg` and `G` go to a subtitle.
#[derive(Default)]
struct RowTo<const LAST: bool>;

command!(
    RowTo<false>,
    AsFieldMotion,
    "first_row",
    "the subtitles up to the first (or count-th), for an operator",
    hidden
);

command!(
    RowTo<true>,
    AsFieldMotion,
    "last_row",
    "the subtitles down to the last (or count-th), for an operator",
    hidden
);

impl<const LAST: bool> RowTo<LAST> {
    /// The first and last row spanned.
    fn rows(edit: &FieldEdit, count: Option<u32>) -> (usize, usize) {
        let last = edit.line_count() - 1;
        let target = match count {
            Some(count) => (count.max(1) as usize - 1).min(last),
            None if LAST => last,
            None => 0,
        };
        let row = edit.row_col(edit.cursor()).0;
        (row.min(target), row.max(target))
    }
}

no_words!(RowTo<LAST>);

impl<const LAST: bool> FieldMotion for RowTo<LAST> {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        count: Option<u32>,
        (): (),
    ) -> Option<Range<usize>> {
        let (first, last) = Self::rows(edit, count);
        Some(rows(edit, first, last))
    }

    fn spanned(&self, edit: &mut FieldEdit, count: Option<u32>, (): ()) {
        edit.linewise_rows = Some(Self::rows(edit, count));
    }

    fn linewise(&self) -> bool {
        true
    }

    /// Under an operator, the subtitles from the current one to the
    /// first or last, or to subtitle `count` (from 1), as vim's `dgg`
    /// and `d3G` take lines.
    fn lines(&self, current: usize, count_lines: usize, count: Option<u32>, (): ()) -> LineSpan {
        let last = count_lines.saturating_sub(1);
        let target = match count {
            Some(count) => (count.max(1) as usize - 1).min(last),
            None if LAST => last,
            None => 0,
        };
        LineSpan::Lines(current.min(target), current.max(target))
    }

    /// Only an operator uses it; on its own it goes nowhere.
    fn navigate(&self, _: &mut FieldEdit, _: VimMode, _: Option<u32>, (): ()) -> bool {
        false
    }
}

/// `w`, `b` and their WORD forms.
#[derive(Default)]
struct Word<const BIG: bool>;

command!(
    Word<true>,
    AsFieldMotion,
    "big_word",
    "move the cursor to the previous or next WORD",
    hidden,
    requires_count
);

command!(
    Word<false>,
    AsFieldMotion,
    "word",
    "move the cursor to the previous or next word",
    hidden,
    requires_count
);

impl<const BIG: bool> ParseArgs for Word<BIG> {
    type Args<'a> = bool;

    fn parse(&self, argv: Argv<'_>) -> Result<bool, ArgError> {
        direction(argv)
    }
}

impl<const BIG: bool> FieldMotion for Word<BIG> {
    /// `cw` stops at the end of the word rather than the next one. On a
    /// blank it is vim's `dw`, taking just the blanks. Forward, it stops
    /// at the end of a row it would leave.
    fn range(
        &self,
        edit: &FieldEdit,
        operator: Option<&str>,
        count: Option<u32>,
        backward: bool,
    ) -> Option<Range<usize>> {
        let (text, big) = (edit.buffer(), BIG);
        let target = if backward {
            repeat(edit.cursor(), count, |at| scan::word_left(text, at, big))
        } else if operator == Some(CHANGE)
            && !edit
                .char_at(edit.cursor())
                .is_some_and(|character| character.is_whitespace() && character != '\n')
        {
            repeat(edit.cursor(), count, |at| {
                scan::change_word_right(text, at, big)
            })
        } else {
            let cursor = edit.cursor();
            let target = repeat(cursor, count, |at| scan::word_right(text, at, big));
            // vim's special case: when the last word moved over ends its
            // row, the operator stops there rather than taking the newline
            // and joining the rows (`$dw`); an empty row still goes
            match text[cursor..target].rfind('\n') {
                Some(newline)
                    if newline > 0 && text[cursor + newline..target].trim().is_empty() =>
                {
                    let row_end = cursor + newline;
                    let trimmed = text[cursor..row_end].trim_end_matches([' ', '\t']).len();
                    if trimmed > 0 {
                        cursor + trimmed
                    } else {
                        row_end
                    }
                }
                _ => target,
            }
        };
        to_target(edit, target)
    }

    /// Insert mode's `word` (`<a-b>`, `<a-f>`) moves by blank-separated
    /// runs.
    fn navigate(
        &self,
        edit: &mut FieldEdit,
        mode: VimMode,
        count: Option<u32>,
        backward: bool,
    ) -> bool {
        let (text, big) = (edit.buffer(), BIG);
        let blank = mode == VimMode::TextInsert && !big;
        let target = repeat(edit.cursor(), count, |at| match (backward, blank) {
            (true, true) => scan::blank_word_left(text, at),
            (true, false) => scan::word_left(text, at, big),
            (false, true) => scan::blank_word_right(text, at),
            (false, false) => scan::word_right(text, at, big),
        });
        edit.set_cursor(target);
        true
    }

    /// Normal mode's `w` and `b` go on into the next or previous
    /// subtitle, as vim's go on to the next line: `w` past the last word
    /// lands on the first word of the next subtitle, `b` before the first
    /// on the start of the previous one's last word. An empty subtitle is
    /// a stop, as vim's empty line; one of blanks only is not.
    fn navigate_lines(
        &self,
        edit: &mut FieldEdit,
        subs: &mut SubsNamespace,
        mode: VimMode,
        count: Option<u32>,
        backward: bool,
    ) -> bool {
        if mode != VimMode::TextNormal {
            return self.navigate(edit, mode, count, backward);
        }
        let big = BIG;
        for _ in 0..times(count) {
            let (text, cursor) = (edit.buffer(), edit.cursor());
            if backward {
                if blank_before(text, cursor) {
                    if !cross(edit, subs, true, |text| {
                        empty_or(text, || Some(scan::word_left(text, text.len(), big)))
                    }) {
                        edit.set_cursor(0);
                        break;
                    }
                } else {
                    edit.set_cursor(scan::word_left(text, cursor, big));
                }
            } else {
                let target = scan::word_right(text, cursor, big);
                if target < text.len() {
                    edit.set_cursor(target);
                } else if !cross(edit, subs, false, |text| {
                    empty_or(text, || first_word_start(text))
                }) {
                    edit.set_cursor(target);
                    break;
                }
            }
        }
        true
    }
}

/// Whether nothing but blanks comes before `at` in `text`.
fn blank_before(text: &str, at: usize) -> bool {
    text[..at].chars().all(char::is_whitespace)
}

/// The first character of `text` that is no blank, if any.
fn first_word_start(text: &str) -> Option<usize> {
    let at = scan::skip_forward(text, 0, char::is_whitespace);
    (at < text.len()).then_some(at)
}

/// The start of an empty `text`, a word motion's stop as vim's empty
/// line; otherwise where `land` puts it, `None` when it holds only
/// blanks.
fn empty_or(text: &str, land: impl FnOnce() -> Option<usize>) -> Option<usize> {
    if text.is_empty() {
        Some(0)
    } else if text.trim().is_empty() {
        None
    } else {
        land()
    }
}

/// Goes on from the current subtitle into the ones after it (before it
/// with `backward`) for a word motion, opening the first whose field
/// text `land` finds a place in, with the cursor there, as `row_down`
/// flows into the next subtitle. `false`, moving nothing, when no
/// subtitle on that side has one.
fn cross(
    edit: &mut FieldEdit,
    subs: &mut SubsNamespace,
    backward: bool,
    land: impl Fn(&str) -> Option<usize>,
) -> bool {
    let Some(current) = subs.current_sub() else {
        return false;
    };
    let mut candidates: Box<dyn Iterator<Item = usize>> = if backward {
        Box::new((0..current).rev())
    } else {
        Box::new(current + 1..subs.count())
    };
    let Some((target, at)) =
        candidates.find_map(|index| land(edit.field.get(subs.line(index))).map(|at| (index, at)))
    else {
        return false;
    };
    open_sub(edit, subs, target);
    edit.set_cursor(at);
    true
}

/// `e`, `ge` and their WORD forms.
#[derive(Default)]
struct WordEnd<const BIG: bool>;

command!(
    WordEnd<true>,
    AsFieldMotion,
    "big_word_end",
    "move the cursor to the end of the previous or next WORD",
    hidden,
    requires_count
);

command!(
    WordEnd<false>,
    AsFieldMotion,
    "word_end",
    "move the cursor to the end of the previous or next word",
    hidden,
    requires_count
);

impl<const BIG: bool> ParseArgs for WordEnd<BIG> {
    type Args<'a> = bool;

    fn parse(&self, argv: Argv<'_>) -> Result<bool, ArgError> {
        direction(argv)
    }
}

impl<const BIG: bool> WordEnd<BIG> {
    fn target(edit: &FieldEdit, count: Option<u32>, backward: bool) -> usize {
        let (text, big) = (edit.buffer(), BIG);
        if backward {
            repeat(edit.cursor(), count, |at| scan::word_end_left(text, at))
        } else {
            repeat(edit.cursor(), count, |at| {
                scan::word_end_right(text, at, big)
            })
        }
    }
}

impl<const BIG: bool> FieldMotion for WordEnd<BIG> {
    /// The character at either end is in the range (`de`, `dge`).
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        count: Option<u32>,
        backward: bool,
    ) -> Option<Range<usize>> {
        let target = Self::target(edit, count, backward);
        if target == edit.cursor() {
            None
        } else if backward {
            // inclusive both ways: `dge` takes the character under the
            // cursor too
            Some(target..edit.next_boundary(edit.cursor()))
        } else {
            Some(edit.cursor()..edit.next_boundary(target))
        }
    }

    fn navigate(
        &self,
        edit: &mut FieldEdit,
        _: VimMode,
        count: Option<u32>,
        backward: bool,
    ) -> bool {
        edit.set_cursor(Self::target(edit, count, backward));
        true
    }

    /// Normal mode's `e` and `ge` go on into the next or previous
    /// subtitle, as vim's go on to the next line: `e` past the last word
    /// lands on the end of the next subtitle's first word, skipping empty
    /// subtitles as vim's `e` skips empty lines; `ge` before the first
    /// word lands on the previous subtitle's last character, an empty
    /// subtitle being a stop.
    fn navigate_lines(
        &self,
        edit: &mut FieldEdit,
        subs: &mut SubsNamespace,
        mode: VimMode,
        count: Option<u32>,
        backward: bool,
    ) -> bool {
        if mode != VimMode::TextNormal {
            return self.navigate(edit, mode, count, backward);
        }
        let big = BIG;
        for _ in 0..times(count) {
            let (text, cursor) = (edit.buffer(), edit.cursor());
            if backward {
                if blank_before(text, cursor) {
                    if !cross(edit, subs, true, |text| {
                        empty_or(text, || Some(scan::word_end_left(text, text.len())))
                    }) {
                        edit.set_cursor(0);
                        break;
                    }
                } else {
                    edit.set_cursor(scan::word_end_left(text, cursor));
                }
            } else {
                let target = scan::word_end_right(text, cursor, big);
                if target != cursor && target < text.len() {
                    edit.set_cursor(target);
                } else if !cross(edit, subs, false, |text| first_word_end(text, big)) {
                    edit.set_cursor(target);
                    break;
                }
            }
        }
        true
    }
}

/// The last character of the first word of `text`, if it has one.
fn first_word_end(text: &str, big: bool) -> Option<usize> {
    let at = first_word_start(text)?;
    let word = scan::class(text[at..].chars().next()?, big);
    let after = scan::skip_forward(text, at, |next| scan::class(next, big) == word);
    text[..after]
        .char_indices()
        .next_back()
        .map(|(offset, _)| offset)
}
