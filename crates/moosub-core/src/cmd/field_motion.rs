//! The field editor's motions: with the helper parts they use.
//!
//! Every motion is a [`FieldMotion`](crate::cmd::FieldMotion): its range
//! is what an operator acts on, its `navigate` is the key pressed on its
//! own. Python's ranges move the cursor and put it back to see where a
//! motion lands; here the scans in `scan` return the offset, and only
//! `navigate` moves.
//!
//! - `moves`: `char`, `home`, `end`, `word`, `big_word`, `word_end`,
//!   `big_word_end`, `up`, `down` and `line`
//! - `objects`: the word, delimiter and quote text objects
//! - `flow`: `row_down`, `row_up` (`FlowCommand`, from `merged_commands.py`),
//!   and `line_down`, `line_up`
//! - `find`: `find`, `till`, `repeat_find`, `repeat_find_opposite` and
//!   `matching_delimiter`
//!
//! `text_jump.py` (jumping to the next problem or misspelling, on through
//! the other lines) is not here yet: it needs the field editor's
//! controller, which opens an edit on another line, and its only users
//! are the problem and spellcheck commands.

mod find;
mod flow;
mod moves;
pub(super) mod objects;
mod scan;
mod search_match;
mod sentence;
#[cfg(test)]
mod tests;

use crate::cmd::ArgError;
use crate::cmd::field_base;
use crate::cmd::{Argv, CommandError, Registry};

/// Adds this module's commands to `registry`.
pub(crate) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    moves::register(registry)?;
    objects::register(registry)?;
    sentence::register(registry)?;
    search_match::register(registry)?;
    find::register(registry)?;
    flow::register(registry)
}

/// The count as a number of repeats; field commands always get one.
fn times(count: Option<u32>) -> usize {
    usize::try_from(count.unwrap_or(1).max(1)).unwrap_or(usize::MAX)
}

/// A motion's one direction word (`1` or `-1`): whether it goes back.
fn direction(argv: Argv<'_>) -> Result<bool, ArgError> {
    match (argv.get(0), argv.len()) {
        (Some(word), 1) => field_base::backward(Some(word)),
        _ => Err(ArgError::Invalid(
            "expected a direction, 1 or -1".to_owned(),
        )),
    }
}

/// A word that must be one character (a find's target, a quote).
fn one_char(word: &str) -> Result<char, ArgError> {
    let mut chars = word.chars();
    match (chars.next(), chars.next()) {
        (Some(character), None) => Ok(character),
        _ => Err(ArgError::Invalid(format!(
            "expected one character, not {word:?}"
        ))),
    }
}

/// [`ParseArgs`](crate::cmd::ParseArgs) for motions that take no words.
macro_rules! no_words {
    ($motion:ident<$($param:ident),+>) => {
        impl<$(const $param: bool),+> $crate::cmd::ParseArgs for $motion<$($param),+> {
            type Args<'a> = ();

            fn parse(&self, argv: $crate::cmd::Argv<'_>) -> Result<(), ArgError> {
                $crate::cmd::no_args(argv)
            }
        }
    };
    ($($motion:ty),+ $(,)?) => {$(
        impl $crate::cmd::ParseArgs for $motion {
            type Args<'a> = ();

            fn parse(&self, argv: $crate::cmd::Argv<'_>) -> Result<(), ArgError> {
                $crate::cmd::no_args(argv)
            }
        }
    )+};
}
use no_words;
