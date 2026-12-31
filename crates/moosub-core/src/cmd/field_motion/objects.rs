//! Text objects: the word or WORD under the cursor (`iw`, `aw`, `iW`,
//! `aW`), the enclosing delimiter pair (`ib`, `a[`, `i„`...) and quote
//! pair (`i"`, `a'`).

use std::ops::Range;

use crate::cmd::ArgError;
use crate::cmd::field_motion::scan::{self, Class};
use crate::cmd::field_motion::{no_words, one_char};
use crate::cmd::{Argv, CommandError, FieldMotion, ParseArgs, Registry, field_base};
use crate::field_edit::FieldEdit;
use crate::state::VimMode;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<WordObject<false, false>>()?;
    registry.add::<WordObject<true, false>>()?;
    registry.add::<WordObject<false, true>>()?;
    registry.add::<WordObject<true, true>>()?;
    registry.add::<Delimited<false>>()?;
    registry.add::<Delimited<true>>()?;
    registry.add::<Quote<false>>()?;
    registry.add::<Quote<true>>()?;
    Ok(())
}

/// The word (or WORD) under the cursor, and with `around` the blanks
/// after it, or before it when none follow.
#[derive(Default)]
struct WordObject<const AROUND: bool, const BIG: bool>;

command!(
    WordObject<false, false>,
    AsFieldMotion,
    "inner_word",
    "select the word under the cursor",
    hidden,
    requires_count
);
command!(
    WordObject<true, false>,
    AsFieldMotion,
    "around_word",
    "select the word under the cursor and its trailing whitespace",
    hidden,
    requires_count
);
command!(
    WordObject<false, true>,
    AsFieldMotion,
    "inner_big_word",
    "select the WORD under the cursor",
    hidden,
    requires_count
);
command!(
    WordObject<true, true>,
    AsFieldMotion,
    "around_big_word",
    "select the WORD under the cursor and its trailing whitespace",
    hidden,
    requires_count
);

no_words!(WordObject<AROUND, BIG>);

/// The word under the cursor (`range_inner_word`). On a blank it is the
/// word before the blanks, or the one after them at the start.
pub(in crate::cmd) fn inner_word(edit: &FieldEdit, big: bool) -> Option<Range<usize>> {
    let text = edit.buffer();
    let last = edit.prev_boundary(text.len());
    let index = edit.cursor().min(last);
    let index = if edit.char_at(index)?.is_whitespace() {
        let end = edit.next_boundary(index);
        match text[..end]
            .char_indices()
            .rev()
            .find(|&(_, character)| !character.is_whitespace())
        {
            Some((before, _)) => before,
            None => scan::skip_forward(text, edit.cursor(), char::is_whitespace),
        }
    } else {
        index
    };
    let word = scan::class(edit.char_at(index)?, big);
    if word == Class::Blank {
        return None;
    }
    let same = |character| scan::class(character, big) == word;
    Some(scan::skip_back(text, index, same)..scan::skip_forward(text, index, same))
}

/// `iw` on a blank: as in vim, the run of blanks around the cursor on
/// its row, not the word before them.
fn blank_run(edit: &FieldEdit) -> Option<Range<usize>> {
    let blank = |character: char| character.is_whitespace() && character != '\n';
    if !blank(edit.char_at(edit.cursor())?) {
        return None;
    }
    let text = edit.buffer();
    let at = edit.cursor();
    Some(scan::skip_back(text, at, blank)..scan::skip_forward(text, at, blank))
}

impl<const AROUND: bool, const BIG: bool> FieldMotion for WordObject<AROUND, BIG> {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        _: Option<u32>,
        (): (),
    ) -> Option<Range<usize>> {
        if !AROUND && let Some(blanks) = blank_run(edit) {
            return Some(blanks);
        }
        let word = inner_word(edit, BIG)?;
        if !AROUND {
            return Some(word);
        }
        let text = edit.buffer();
        let trailing = scan::skip_forward(text, word.end, char::is_whitespace);
        Some(if trailing > word.end {
            word.start..trailing
        } else {
            scan::skip_back(text, word.start, char::is_whitespace)..word.end
        })
    }

    fn navigate(&self, edit: &mut FieldEdit, mode: VimMode, count: Option<u32>, (): ()) -> bool {
        field_base::grow_text_object(edit, mode, |edit| self.range(edit, None, count, ()))
    }
}

/// The pair around the cursor of an opener (any character of the first
/// word, so `„` and `“` can share `”`) and a closer.
#[derive(Default)]
struct Delimited<const AROUND: bool>;

command!(
    Delimited<false>,
    AsFieldMotion,
    "inner_delimited",
    "select the contents of the enclosing delimiter pair",
    hidden,
    requires_count
);
command!(
    Delimited<true>,
    AsFieldMotion,
    "around_delimited",
    "select the enclosing delimiter pair and their contents",
    hidden,
    requires_count
);

/// [`Delimited`]'s words: the openers and the closer.
#[derive(Debug, Clone, Copy)]
struct Pair<'a> {
    open: &'a str,
    close: char,
}

impl<const AROUND: bool> ParseArgs for Delimited<AROUND> {
    type Args<'a> = Pair<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Pair<'a>, ArgError> {
        match (argv.get(0), argv.get(1), argv.len()) {
            (Some(open), Some(close), 2) if !open.is_empty() => Ok(Pair {
                open,
                close: one_char(close)?,
            }),
            _ => Err(ArgError::Invalid(
                "expected the opening and the closing character".to_owned(),
            )),
        }
    }
}

/// Where the enclosing opener and its closer start
/// (`_find_enclosing_pair`): the opener under the cursor, or the nearest
/// unclosed one before it, or else the first one after it.
fn enclosing_pair(edit: &FieldEdit, pair: Pair<'_>) -> Option<(usize, usize)> {
    let (text, cursor) = (edit.buffer(), edit.cursor());
    let opens = |character| pair.open.contains(character);
    // a closer under the cursor counts as already passed, so scanning
    // back from it finds its own opener
    let start = if edit.char_at(cursor).is_some_and(opens) {
        Some(cursor)
    } else {
        let mut depth = 0_usize;
        text[..cursor]
            .char_indices()
            .rev()
            .find_map(|(at, character)| {
                if character == pair.close {
                    depth += 1;
                } else if opens(character) {
                    if depth == 0 {
                        return Some(at);
                    }
                    depth -= 1;
                }
                None
            })
    };
    let start = start.or_else(|| {
        text[cursor..]
            .char_indices()
            .find(|&(_, character)| opens(character))
            .map(|(at, _)| cursor + at)
    })?;
    let mut depth = 0_usize;
    let end = text[start..]
        .char_indices()
        .skip(1)
        .find_map(|(at, character)| {
            if opens(character) {
                depth += 1;
            } else if character == pair.close {
                if depth == 0 {
                    return Some(start + at);
                }
                depth -= 1;
            }
            None
        })?;
    Some((start, end))
}

impl<const AROUND: bool> FieldMotion for Delimited<AROUND> {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        _: Option<u32>,
        pair: Pair<'_>,
    ) -> Option<Range<usize>> {
        let (start, end) = enclosing_pair(edit, pair)?;
        Some(if AROUND {
            start..edit.next_boundary(end)
        } else {
            edit.next_boundary(start)..end
        })
    }

    fn navigate(
        &self,
        edit: &mut FieldEdit,
        mode: VimMode,
        count: Option<u32>,
        pair: Pair<'_>,
    ) -> bool {
        field_base::navigate_text_object(edit, mode, self.range(edit, None, count, pair))
    }
}

/// The quote pair on the cursor's line around the cursor, or else the
/// next one; with `around` the blanks after it too.
#[derive(Default)]
struct Quote<const AROUND: bool>;

command!(
    Quote<false>,
    AsFieldMotion,
    "inner_quote",
    "select the contents of the enclosing quote pair",
    hidden,
    requires_count
);
command!(
    Quote<true>,
    AsFieldMotion,
    "around_quote",
    "select the enclosing quote pair and their contents",
    hidden,
    requires_count
);

impl<const AROUND: bool> ParseArgs for Quote<AROUND> {
    type Args<'a> = char;

    fn parse(&self, argv: Argv<'_>) -> Result<char, ArgError> {
        match (argv.get(0), argv.len()) {
            (Some(quote), 1) => one_char(quote),
            _ => Err(ArgError::Invalid("expected the quote character".to_owned())),
        }
    }
}

/// Where the quotes of the pair start (`_line_quote_pair`): the line's
/// quotes pair up in order, first with second, third with fourth.
fn quote_pair(edit: &FieldEdit, quote: char) -> Option<(usize, usize)> {
    let cursor = edit.cursor();
    let (line_start, line_end) = edit.line_bounds(cursor);
    let mut quotes = edit.buffer()[line_start..line_end]
        .match_indices(quote)
        .map(|(at, _)| line_start + at);
    let mut next = None;
    while let (Some(start), Some(end)) = (quotes.next(), quotes.next()) {
        if (start..=end).contains(&cursor) {
            return Some((start, end));
        }
        if start > cursor && next.is_none() {
            next = Some((start, end));
        }
    }
    next
}

impl<const AROUND: bool> FieldMotion for Quote<AROUND> {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        _: Option<u32>,
        quote: char,
    ) -> Option<Range<usize>> {
        let (start, end) = quote_pair(edit, quote)?;
        if !AROUND {
            return Some(edit.next_boundary(start)..end);
        }
        let after = edit.next_boundary(end);
        let line_end = edit.line_bounds(edit.cursor()).1;
        let line = &edit.buffer()[..line_end];
        Some(start..scan::skip_forward(line, after.min(line_end), char::is_whitespace))
    }

    fn navigate(
        &self,
        edit: &mut FieldEdit,
        mode: VimMode,
        count: Option<u32>,
        quote: char,
    ) -> bool {
        field_base::navigate_text_object(edit, mode, self.range(edit, None, count, quote))
    }
}
