//! The word and range helpers that the field commands use. The motions' own
//! (text objects, finds, the matching delimiter) are the `field_motion`
//! module's.
//!
//! Offsets are bytes of [`FieldEdit::buffer`] on character boundaries, as
//! everywhere in the field editor; Python's `cursor - 1` and `cursor + 1`
//! are [`FieldEdit::prev_boundary`] and [`FieldEdit::next_boundary`].

use std::ops::Range;

use crate::field_edit::FieldEdit;

/// Vim's word classes: blanks, word characters (letters, digits, `_`)
/// and the rest. For a big word (`W`) only blanks split.
fn char_class(character: char, big_word: bool) -> u8 {
    if character.is_whitespace() {
        0
    } else if big_word || character.is_alphanumeric() || character == '_' {
        1
    } else {
        2
    }
}

/// Where `b` from `offset` goes: back over blanks, then over one run of
/// a word class (`move_word_left`).
pub(super) fn word_start_before(edit: &FieldEdit, offset: usize, big_word: bool) -> usize {
    let head = &edit.buffer()[..offset];
    let trimmed = head.trim_end_matches(char::is_whitespace);
    let Some(last) = trimmed.chars().next_back() else {
        return 0;
    };
    let class = char_class(last, big_word);
    trimmed
        .char_indices()
        .rev()
        .find(|&(_, c)| char_class(c, big_word) != class)
        .map_or(0, |(at, c)| at + c.len_utf8())
}

/// Where `B` from `offset` goes: back over blanks, then over non-blanks
/// (`move_blank_word_left`).
pub(super) fn blank_word_start_before(edit: &FieldEdit, offset: usize) -> usize {
    let head = edit.buffer()[..offset].trim_end_matches(char::is_whitespace);
    head.trim_end_matches(|c: char| !c.is_whitespace()).len()
}

/// The line the cursor is on, its newline left out (`range_line_contents`).
pub(super) fn line_contents(edit: &FieldEdit) -> Range<usize> {
    let (start, end) = edit.line_bounds(edit.cursor());
    start..end
}

/// From the cursor to the end of the field, its last row's end: a
/// subtitle is vim's line, so `D`, `C` and `Y` take its rows below.
/// A count of 2 or more ends on the row below, as [`FieldEdit::end_for_count`].
pub(super) fn to_field_end(edit: &FieldEdit, count: usize) -> Range<usize> {
    edit.cursor()..edit.end_for_count(count)
}

/// The cursor's line and `below` more under it, with one newline along
/// so that deleting them leaves no empty line: the one after the last
/// line, or before the first when the last is the buffer's
/// (`range_line_delta` with a delta of `below`).
pub(super) fn lines_down(edit: &FieldEdit, below: usize) -> Range<usize> {
    let (row, _) = edit.row_col(edit.cursor());
    let last_row = row.saturating_add(below).min(edit.line_count() - 1);
    let mut start = edit.offset_for_row_col(row, 0);
    let last_start = edit.offset_for_row_col(last_row, 0);
    let (_, mut end) = edit.line_bounds(last_start);
    if end < edit.buffer().len() {
        end += 1;
    } else {
        start = start.saturating_sub(1);
    }
    start..end
}

/// The cursor's line and `count - 1` below it as a linewise register
/// holds them, each ending in a newline, as vim's `yy` (`linewise_text`).
pub(super) fn linewise_text(edit: &FieldEdit, count: usize) -> String {
    let (row, _) = edit.row_col(edit.cursor());
    let mut text = String::new();
    for line in edit.lines().skip(row).take(count.max(1)) {
        text.push_str(line);
        text.push('\n');
    }
    text
}

/// Puts linewise `text` on lines of its own below the cursor's line
/// (above it with `before`), the cursor on the first pasted line, as
/// vim's `p` and `P` after `yy` (`paste_linewise`); with `follow`
/// (`gp`) on the line after them, or the last of them at the end.
pub(super) fn paste_linewise(edit: &mut FieldEdit, text: &str, before: bool, follow: bool) {
    let payload = text.strip_suffix('\n').unwrap_or(text);
    let (start, end) = edit.line_bounds(edit.cursor());
    if before {
        edit.replace_range(start..start, &format!("{payload}\n"));
        edit.set_cursor(if follow {
            start + payload.len() + 1
        } else {
            start
        });
    } else {
        edit.replace_range(end..end, &format!("\n{payload}"));
        let after = end + 1 + payload.len() + 1;
        let lands = follow && after <= edit.buffer().len();
        edit.set_cursor(if lands { after } else { end + 1 });
    }
}

/// `text` with each letter's case swapped (`str.swapcase`, and
/// `toggle_case_range` with it).
pub(super) fn swap_case(text: &str) -> String {
    let mut swapped = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_lowercase() {
            swapped.extend(c.to_uppercase());
        } else if c.is_uppercase() {
            swapped.extend(c.to_lowercase());
        } else {
            swapped.push(c);
        }
    }
    swapped
}

/// Swaps the case of `range`, the cursor after it; `false` when it is
/// empty (`toggle_case_range`).
pub(super) fn toggle_case_range(edit: &mut FieldEdit, range: Range<usize>) -> bool {
    if range.is_empty() {
        return false;
    }
    let swapped = swap_case(&edit.buffer()[range.clone()]);
    edit.replace_range(range, &swapped);
    true
}

/// Vim's `~`: swaps the case of `count` characters from the cursor, up
/// to the end of its line, and steps onto the last of them
/// (`toggle_case`).
pub(super) fn toggle_case(edit: &mut FieldEdit, count: usize) -> bool {
    let cursor = edit.cursor();
    if cursor >= edit.buffer().len() {
        return false;
    }
    let (_, end) = edit.line_bounds(cursor);
    let toggle_end = edit.forward(cursor, count.max(1)).min(end);
    if !toggle_case_range(edit, cursor..toggle_end) {
        return false;
    }
    edit.clamp_cursor_for_normal_mode();
    true
}

/// `o`: a new line under the cursor's, the cursor on it; a one-line
/// field only goes to its end (`open_below`).
pub(super) fn open_below(edit: &mut FieldEdit) {
    if !edit.multiline() {
        edit.set_cursor(edit.buffer().len());
        return;
    }
    let (_, end) = edit.line_bounds(edit.cursor());
    edit.replace_range(end..end, "\n");
}

/// `O`: a new line above the cursor's, the cursor on it; a one-line
/// field only goes to its start (`open_above`).
pub(super) fn open_above(edit: &mut FieldEdit) {
    if !edit.multiline() {
        edit.set_cursor(0);
        return;
    }
    let (start, _) = edit.line_bounds(edit.cursor());
    edit.replace_range(start..start, "\n");
    edit.set_cursor(start);
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::field_edit::FieldName;

    /// An edit of `text` with the cursor at byte `cursor`.
    pub(in crate::cmd::field) fn edit(text: &str, cursor: usize) -> FieldEdit {
        FieldEdit::new(FieldName::Text, 0, text.to_owned(), cursor)
    }

    #[test]
    fn word_starts_skip_blanks_then_one_class() {
        let cases = [
            ("foo bar", 7, false, 4),
            ("foo bar  ", 9, false, 4),
            ("foo.bar", 7, false, 4),
            ("foo.bar", 4, false, 3),
            ("foo.bar", 7, true, 0),
            ("   ", 3, false, 0),
            ("héllo wörld", 13, false, 7),
        ];
        for (text, offset, big, expected) in cases {
            let edit = edit(text, offset);
            assert_eq!(word_start_before(&edit, offset, big), expected, "{text}");
        }
        assert_eq!(blank_word_start_before(&edit("a.b c.d ", 8), 8), 4);
        assert_eq!(blank_word_start_before(&edit("a.b", 3), 3), 0);
    }

    #[test]
    fn lines_down_take_one_newline_along() {
        // a middle line takes its own newline, the last one the one before
        assert_eq!(lines_down(&edit("a\nbb\nc", 2), 0), 2..5);
        assert_eq!(lines_down(&edit("a\nbb\nc", 5), 0), 4..6);
        assert_eq!(lines_down(&edit("a\nbb\nc", 0), 1), 0..5);
        assert_eq!(lines_down(&edit("a\nbb\nc", 2), 9), 1..6);
        assert_eq!(lines_down(&edit("abc", 1), 0), 0..3);
    }

    #[test]
    fn linewise_text_ends_every_line() {
        assert_eq!(linewise_text(&edit("a\nbb\nc", 2), 1), "bb\n");
        assert_eq!(linewise_text(&edit("a\nbb\nc", 2), 5), "bb\nc\n");
    }

    #[test]
    fn a_linewise_paste_gets_lines_of_its_own() {
        let mut below = edit("a\nb", 0);
        paste_linewise(&mut below, "x\n", false, false);
        assert_eq!((below.buffer(), below.cursor()), ("a\nx\nb", 2));
        let mut above = edit("a\nb", 2);
        paste_linewise(&mut above, "x\n", true, false);
        assert_eq!((above.buffer(), above.cursor()), ("a\nx\nb", 2));
    }

    #[test]
    fn a_following_linewise_paste_lands_on_the_line_after() {
        let mut below = edit("a\nb", 0);
        paste_linewise(&mut below, "x\n", false, true);
        assert_eq!((below.buffer(), below.cursor()), ("a\nx\nb", 4));
        let mut last = edit("a\nb", 2);
        paste_linewise(&mut last, "x\n", false, true);
        assert_eq!((last.buffer(), last.cursor()), ("a\nb\nx", 4));
        let mut above = edit("a\nb", 2);
        paste_linewise(&mut above, "x\n", true, true);
        assert_eq!((above.buffer(), above.cursor()), ("a\nx\nb", 4));
    }

    #[test]
    fn toggle_case_stays_on_the_line() {
        let mut edit = edit("aB\ncd", 0);
        assert!(toggle_case(&mut edit, 5));
        assert_eq!((edit.buffer(), edit.cursor()), ("Ab\ncd", 1));
        assert_eq!(swap_case("ßa1É"), "SSA1é");
    }

    #[test]
    fn open_lines_in_multiline_and_one_line_fields() {
        let mut text = edit("ab\ncd", 1);
        open_below(&mut text);
        assert_eq!((text.buffer(), text.cursor()), ("ab\n\ncd", 3));
        open_above(&mut text);
        assert_eq!((text.buffer(), text.cursor()), ("ab\n\n\ncd", 3));
        let mut actor = FieldEdit::new(FieldName::Actor, 0, "ab".to_owned(), 1);
        open_below(&mut actor);
        assert_eq!((actor.buffer(), actor.cursor()), ("ab", 2));
        open_above(&mut actor);
        assert_eq!((actor.buffer(), actor.cursor()), ("ab", 0));
    }
}
