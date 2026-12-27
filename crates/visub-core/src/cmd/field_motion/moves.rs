//! Moving by characters, words and lines: `char`, `home`, `end`, `word`,
//! `big_word`, `word_end`, `big_word_end`, `up`, `down` and `line`.

use std::ops::Range;

use crate::cmd::field_motion::{direction, no_words, scan, times};
use crate::cmd::{Argv, FieldMotion, Handler, ParseArgs, Spec, field_base};
use crate::field_edit::FieldEdit;
use crate::state::VimMode;

/// The operator `cw` and `cW` span differently under.
const CHANGE: &str = "field_change";

pub(super) fn commands() -> [(Spec, Handler); 10] {
    let spec = field_base::spec;
    [
        (
            spec("char", "move the cursor left or right by a character"),
            Handler::field_motion(Char),
        ),
        (
            spec("home", "move the cursor to the start of the line"),
            Handler::field_motion(Home),
        ),
        (
            spec("end", "move the cursor to the end of the line"),
            Handler::field_motion(End),
        ),
        (
            spec("word", "move the cursor to the previous or next word"),
            Handler::field_motion(Word { big: false }),
        ),
        (
            spec("big_word", "move the cursor to the previous or next WORD"),
            Handler::field_motion(Word { big: true }),
        ),
        (
            spec(
                "word_end",
                "move the cursor to the end of the previous or next word",
            ),
            Handler::field_motion(WordEnd { big: false }),
        ),
        (
            spec(
                "big_word_end",
                "move the cursor to the end of the previous or next WORD",
            ),
            Handler::field_motion(WordEnd { big: true }),
        ),
        (
            spec("down", "move the cursor down a line"),
            Handler::field_motion(Vertical { down: true }),
        ),
        (
            spec("up", "move the cursor up a line"),
            Handler::field_motion(Vertical { down: false }),
        ),
        (
            spec("line", "select the current line"),
            Handler::field_motion(Line),
        ),
    ]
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
fn rows(edit: &FieldEdit, a: usize, b: usize) -> Range<usize> {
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
struct Char;

impl ParseArgs for Char {
    type Args<'a> = bool;

    fn parse(&self, argv: Argv<'_>) -> Result<bool, String> {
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

/// `0`: the start of the cursor's line.
struct Home;

/// `$`: the end of the cursor's line.
struct End;

/// `up` and `down`: rows above or below, linewise for an operator.
struct Vertical {
    down: bool,
}

/// The cursor's row, linewise.
struct Line;

no_words!(Home, End, Vertical, Line);

impl FieldMotion for Home {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        _: Option<u32>,
        (): (),
    ) -> Option<Range<usize>> {
        to_target(edit, edit.line_bounds(edit.cursor()).0)
    }

    fn navigate(&self, edit: &mut FieldEdit, _: VimMode, _: Option<u32>, (): ()) -> bool {
        edit.set_cursor(edit.line_bounds(edit.cursor()).0);
        true
    }
}

impl FieldMotion for End {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        _: Option<u32>,
        (): (),
    ) -> Option<Range<usize>> {
        to_target(edit, edit.line_bounds(edit.cursor()).1)
    }

    /// In normal mode onto the line's last character.
    fn navigate(&self, edit: &mut FieldEdit, mode: VimMode, _: Option<u32>, (): ()) -> bool {
        let cursor = edit.cursor();
        let end = edit.line_bounds(cursor).1;
        let target = if mode == VimMode::TextInsert {
            end
        } else {
            edit.prev_boundary(end).max(cursor)
        };
        edit.set_cursor(target);
        true
    }
}

impl Vertical {
    /// The row `count` rows away, clamped to the buffer.
    fn target_row(&self, edit: &FieldEdit, count: Option<u32>) -> usize {
        let row = edit.row_col(edit.cursor()).0;
        if self.down {
            row.saturating_add(times(count)).min(edit.line_count() - 1)
        } else {
            row.saturating_sub(times(count))
        }
    }
}

impl FieldMotion for Vertical {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        count: Option<u32>,
        (): (),
    ) -> Option<Range<usize>> {
        let row = edit.row_col(edit.cursor()).0;
        Some(rows(edit, row, self.target_row(edit, count)))
    }

    /// Keeps the column it started from across short rows
    /// (`move_vertical`).
    fn navigate(&self, edit: &mut FieldEdit, _: VimMode, count: Option<u32>, (): ()) -> bool {
        let column = edit
            .preferred_col
            .unwrap_or_else(|| edit.row_col(edit.cursor()).1);
        let target = edit.offset_for_row_col(self.target_row(edit, count), column);
        edit.place_cursor(target);
        edit.preferred_col = Some(column);
        true
    }
}

impl FieldMotion for Line {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        _: Option<u32>,
        (): (),
    ) -> Option<Range<usize>> {
        let row = edit.row_col(edit.cursor()).0;
        Some(rows(edit, row, row))
    }

    /// Only an operator uses it (`dd`); on its own it goes nowhere.
    fn navigate(&self, _: &mut FieldEdit, _: VimMode, _: Option<u32>, (): ()) -> bool {
        false
    }
}

/// `w`, `b` and their WORD forms.
struct Word {
    big: bool,
}

impl ParseArgs for Word {
    type Args<'a> = bool;

    fn parse(&self, argv: Argv<'_>) -> Result<bool, String> {
        direction(argv)
    }
}

impl FieldMotion for Word {
    /// `cw` stops at the end of the word rather than the next one.
    fn range(
        &self,
        edit: &FieldEdit,
        operator: Option<&str>,
        count: Option<u32>,
        backward: bool,
    ) -> Option<Range<usize>> {
        let (text, big) = (edit.buffer(), self.big);
        let target = if backward {
            repeat(edit.cursor(), count, |at| scan::word_left(text, at, big))
        } else if operator == Some(CHANGE) {
            repeat(edit.cursor(), count, |at| {
                scan::change_word_right(text, at, big)
            })
        } else {
            repeat(edit.cursor(), count, |at| scan::word_right(text, at, big))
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
        let (text, big) = (edit.buffer(), self.big);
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
}

/// `e`, `ge` and their WORD forms.
struct WordEnd {
    big: bool,
}

impl ParseArgs for WordEnd {
    type Args<'a> = bool;

    fn parse(&self, argv: Argv<'_>) -> Result<bool, String> {
        direction(argv)
    }
}

impl WordEnd {
    fn target(&self, edit: &FieldEdit, count: Option<u32>, backward: bool) -> usize {
        let (text, big) = (edit.buffer(), self.big);
        if backward {
            repeat(edit.cursor(), count, |at| scan::word_end_left(text, at))
        } else {
            repeat(edit.cursor(), count, |at| {
                scan::word_end_right(text, at, big)
            })
        }
    }
}

impl FieldMotion for WordEnd {
    /// Forward, the last character is in the range (`de`).
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        count: Option<u32>,
        backward: bool,
    ) -> Option<Range<usize>> {
        let target = self.target(edit, count, backward);
        if backward || target == edit.cursor() {
            to_target(edit, target)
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
        edit.set_cursor(self.target(edit, count, backward));
        true
    }
}
