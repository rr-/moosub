//! Finding a character in the field (`f`, `F`, `t`, `T`, `;`, `,`) and
//! the bracket matching the one under the cursor (`%`).

use std::ops::Range;

use crate::cmd::ArgError;
use crate::cmd::field_motion::{no_words, one_char};
use crate::cmd::{Argv, CommandError, FieldMotion, ParseArgs, Registry, field_base};
use crate::field_edit::{FieldEdit, FindKind, LastFind, PendingFind};
use crate::state::VimMode;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<Find<false>>()?;
    registry.add::<Find<true>>()?;
    registry.add::<RepeatFind<false>>()?;
    registry.add::<RepeatFind<true>>()?;
    registry.add::<MatchingDelimiter>()?;
    Ok(())
}

/// From the cursor to the `count`th `character` on its line, the found
/// one in unless `till`; `None` when it is not there (`_range_find`).
fn find_range(
    edit: &FieldEdit,
    character: char,
    backward: bool,
    till: bool,
    count: Option<u32>,
) -> Option<Range<usize>> {
    let target = edit.find_character(character, backward, count.unwrap_or(1))?;
    let cursor = edit.cursor();
    // F and T are exclusive, as in vim: dFx leaves the cursor's character
    Some(match (backward, till) {
        (true, true) => edit.next_boundary(target)..cursor,
        (true, false) => target..cursor,
        (false, true) => cursor..target,
        (false, false) => cursor..edit.next_boundary(target),
    })
}

/// `f`, `F`, `t` and `T`. On its own it waits for the character; an
/// operator gets the character as its second word (`find 1 x`).
#[derive(Default)]
struct Find<const TILL: bool>;

command!(
    Find<false>,
    AsFieldMotion,
    "find",
    "move the cursor to the next occurrence of a character on the line",
    hidden,
    requires_count
);
command!(
    Find<true>,
    AsFieldMotion,
    "till",
    "move the cursor just before the next occurrence of a character",
    hidden,
    requires_count
);

/// [`Find`]'s words: the direction and the character, if typed yet.
#[derive(Debug, Clone, Copy)]
struct FindArgs {
    backward: bool,
    character: Option<char>,
}

impl<const TILL: bool> ParseArgs for Find<TILL> {
    type Args<'a> = FindArgs;

    fn parse(&self, argv: Argv<'_>) -> Result<FindArgs, ArgError> {
        let character = match (argv.get(1), argv.len()) {
            (_, 0..=1) => None,
            (Some(word), 2) => Some(one_char(word)?),
            _ => {
                return Err(ArgError::Invalid(
                    "expected a direction and a character".to_owned(),
                ));
            }
        };
        let backward = match argv.get(0) {
            Some(word) => field_base::backward(Some(word))?,
            None => {
                return Err(ArgError::Invalid(
                    "expected a direction, 1 or -1".to_owned(),
                ));
            }
        };
        Ok(FindArgs {
            backward,
            character,
        })
    }
}

impl<const TILL: bool> FieldMotion for Find<TILL> {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        count: Option<u32>,
        args: FindArgs,
    ) -> Option<Range<usize>> {
        find_range(edit, args.character?, args.backward, TILL, count)
    }

    /// `dfx` makes `x` the last find, for `;` and `,`.
    fn spanned(&self, edit: &mut FieldEdit, _: Option<u32>, args: FindArgs) {
        if let Some(character) = args.character {
            edit.last_find = Some(LastFind {
                character,
                backward: args.backward,
                till: TILL,
            });
        }
    }

    /// Waits for the character to find
    /// ([`FieldEdit::handle_find`] finds it).
    fn navigate(
        &self,
        edit: &mut FieldEdit,
        _: VimMode,
        count: Option<u32>,
        args: FindArgs,
    ) -> bool {
        let kind = match (TILL, args.backward) {
            (false, false) => FindKind::Find,
            (false, true) => FindKind::FindBackward,
            (true, false) => FindKind::Till,
            (true, true) => FindKind::TillBackward,
        };
        edit.pending_find = Some(PendingFind {
            kind,
            count: count.unwrap_or(1),
        });
        true
    }
}

/// `;` and `,`: the last find again, the same way or the other.
#[derive(Default)]
struct RepeatFind<const OPPOSITE: bool>;

command!(
    RepeatFind<false>,
    AsFieldMotion,
    "repeat_find",
    "repeat the last find/till motion",
    hidden,
    requires_count
);
command!(
    RepeatFind<true>,
    AsFieldMotion,
    "repeat_find_opposite",
    "repeat the last find/till motion in the opposite direction",
    hidden,
    requires_count
);

/// `%`: the bracket matching the one under the cursor.
#[derive(Default)]
struct MatchingDelimiter;

command!(
    MatchingDelimiter,
    AsFieldMotion,
    "matching_delimiter",
    "move the cursor to the matching bracket/quote",
    hidden,
    requires_count
);

no_words!(MatchingDelimiter);
no_words!(RepeatFind<OPPOSITE>);

impl<const OPPOSITE: bool> RepeatFind<OPPOSITE> {
    /// The last find, and whether this one goes back.
    fn last(edit: &FieldEdit) -> Option<(LastFind, bool)> {
        let last = edit.last_find?;
        Some((last, last.backward ^ OPPOSITE))
    }

    /// The count to search with. As in vim without `cpo-;`, a repeated
    /// till skips the character right next to the cursor, the one the
    /// last till stopped at, or `t a ;` would never move. Like vim's,
    /// only without a count of 2 or more.
    fn count(edit: &FieldEdit, last: LastFind, backward: bool, count: Option<u32>) -> u32 {
        let count = count.unwrap_or(1);
        let next = if backward {
            edit.prev_boundary(edit.cursor())
        } else {
            edit.next_boundary(edit.cursor())
        };
        let adjacent = edit.find_character(last.character, backward, 1) == Some(next);
        count + u32::from(last.till && count == 1 && adjacent)
    }
}

impl<const OPPOSITE: bool> FieldMotion for RepeatFind<OPPOSITE> {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        count: Option<u32>,
        (): (),
    ) -> Option<Range<usize>> {
        let (last, backward) = Self::last(edit)?;
        let count = Self::count(edit, last, backward, count);
        find_range(edit, last.character, backward, last.till, Some(count))
    }

    /// As Python's does, `,` turns the last find around, so a `;` after
    /// it goes the new way.
    fn navigate(&self, edit: &mut FieldEdit, _: VimMode, count: Option<u32>, (): ()) -> bool {
        let Some((last, backward)) = Self::last(edit) else {
            return false;
        };
        let count = Self::count(edit, last, backward, count);
        let Some(target) = edit.find_character(last.character, backward, count) else {
            return false;
        };
        edit.last_find = Some(LastFind { backward, ..last });
        let cursor = match (last.till, backward) {
            (true, true) => edit.next_boundary(target),
            (true, false) => edit.prev_boundary(target),
            (false, _) => target,
        };
        edit.set_cursor(cursor);
        true
    }
}

/// The bracket `character` pairs with, and whether that one comes after
/// it; `None` for any other character.
fn bracket_pair(character: char) -> Option<(char, bool)> {
    Some(match character {
        '(' => (')', true),
        '[' => (']', true),
        '{' => ('}', true),
        ')' => ('(', false),
        ']' => ('[', false),
        '}' => ('{', false),
        _ => return None,
    })
}

/// Where the bracket matching the one at the cursor is, nested pairs
/// skipped (`find_matching_delimiter_index`). Off a bracket, as vim's,
/// the first bracket after the cursor on its line is the one matched.
/// `None` without a bracket there or when it is unmatched.
fn matching_delimiter(edit: &FieldEdit) -> Option<usize> {
    let text = edit.buffer();
    let line_end = edit.line_bounds(edit.cursor()).1;
    let (cursor, current, (other, forward)) = text[..line_end]
        .char_indices()
        .skip_while(|&(at, _)| at < edit.cursor())
        .find_map(|(at, character)| Some((at, character, bracket_pair(character)?)))?;
    let mut depth = 0_usize;
    let mut matches = |&(_, character): &(usize, char)| {
        if character == current {
            depth += 1;
        } else if character == other {
            if depth == 0 {
                return true;
            }
            depth -= 1;
        }
        false
    };
    if forward {
        let after = edit.next_boundary(cursor);
        text[after..]
            .char_indices()
            .find(&mut matches)
            .map(|(at, _)| after + at)
    } else {
        text[..cursor]
            .char_indices()
            .rev()
            .find(&mut matches)
            .map(|(at, _)| at)
    }
}

impl FieldMotion for MatchingDelimiter {
    /// The cursor and the matching bracket in.
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        _: Option<u32>,
        (): (),
    ) -> Option<Range<usize>> {
        let target = matching_delimiter(edit)?;
        let cursor = edit.cursor();
        Some(if target < cursor {
            target..edit.next_boundary(cursor)
        } else {
            cursor..edit.next_boundary(target)
        })
    }

    fn navigate(&self, edit: &mut FieldEdit, _: VimMode, _: Option<u32>, (): ()) -> bool {
        let Some(target) = matching_delimiter(edit) else {
            return false;
        };
        edit.set_cursor(target);
        true
    }
}
