//! Text objects: the word or WORD under the cursor (`iw`, `aw`, `iW`,
//! `aW`), the enclosing delimiter pair (`ib`, `a[`, `i„`...) and quote
//! pair (`i"`, `a'`).

use std::ops::Range;

use crate::cmd::field_motion::scan::{self, Class};
use crate::cmd::field_motion::{no_words, one_char};
use crate::cmd::{Argv, FieldMotion, Handler, ParseArgs, Spec, field_base};
use crate::field_edit::FieldEdit;
use crate::state::VimMode;

pub(super) fn commands() -> [(Spec, Handler); 8] {
    let spec = field_base::spec;
    [
        (
            spec("inner_word", "select the word under the cursor"),
            Handler::field_motion(WordObject::INNER),
        ),
        (
            spec(
                "around_word",
                "select the word under the cursor and its trailing whitespace",
            ),
            Handler::field_motion(WordObject::AROUND),
        ),
        (
            spec("inner_big_word", "select the WORD under the cursor"),
            Handler::field_motion(WordObject::INNER_BIG),
        ),
        (
            spec(
                "around_big_word",
                "select the WORD under the cursor and its trailing whitespace",
            ),
            Handler::field_motion(WordObject::AROUND_BIG),
        ),
        (
            spec(
                "inner_delimited",
                "select the contents of the enclosing delimiter pair",
            ),
            Handler::field_motion(Delimited { around: false }),
        ),
        (
            spec(
                "around_delimited",
                "select the enclosing delimiter pair and their contents",
            ),
            Handler::field_motion(Delimited { around: true }),
        ),
        (
            spec(
                "inner_quote",
                "select the contents of the enclosing quote pair",
            ),
            Handler::field_motion(Quote { around: false }),
        ),
        (
            spec(
                "around_quote",
                "select the enclosing quote pair and their contents",
            ),
            Handler::field_motion(Quote { around: true }),
        ),
    ]
}

/// The word (or WORD) under the cursor, and with `around` the blanks
/// after it, or before it when none follow.
struct WordObject {
    around: bool,
    big: bool,
}

impl WordObject {
    const INNER: Self = Self {
        around: false,
        big: false,
    };
    const AROUND: Self = Self {
        around: true,
        big: false,
    };
    const INNER_BIG: Self = Self {
        around: false,
        big: true,
    };
    const AROUND_BIG: Self = Self {
        around: true,
        big: true,
    };
}

no_words!(WordObject);

/// The word under the cursor (`range_inner_word`). On a blank it is the
/// word before the blanks, or the one after them at the start.
fn inner_word(edit: &FieldEdit, big: bool) -> Option<Range<usize>> {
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

impl FieldMotion for WordObject {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        _: Option<u32>,
        (): (),
    ) -> Option<Range<usize>> {
        let word = inner_word(edit, self.big)?;
        if !self.around {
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
        field_base::navigate_text_object(edit, mode, self.range(edit, None, count, ()))
    }
}

/// The pair around the cursor of an opener (any character of the first
/// word, so `„` and `“` can share `”`) and a closer.
struct Delimited {
    around: bool,
}

/// [`Delimited`]'s words: the openers and the closer.
#[derive(Debug, Clone, Copy)]
struct Pair<'a> {
    open: &'a str,
    close: char,
}

impl ParseArgs for Delimited {
    type Args<'a> = Pair<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Pair<'a>, String> {
        match (argv.get(0), argv.get(1), argv.len()) {
            (Some(open), Some(close), 2) if !open.is_empty() => Ok(Pair {
                open,
                close: one_char(close)?,
            }),
            _ => Err("expected the opening and the closing character".to_owned()),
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

impl FieldMotion for Delimited {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        _: Option<u32>,
        pair: Pair<'_>,
    ) -> Option<Range<usize>> {
        let (start, end) = enclosing_pair(edit, pair)?;
        Some(if self.around {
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
struct Quote {
    around: bool,
}

impl ParseArgs for Quote {
    type Args<'a> = char;

    fn parse(&self, argv: Argv<'_>) -> Result<char, String> {
        match (argv.get(0), argv.len()) {
            (Some(quote), 1) => one_char(quote),
            _ => Err("expected the quote character".to_owned()),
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

impl FieldMotion for Quote {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        _: Option<u32>,
        quote: char,
    ) -> Option<Range<usize>> {
        let (start, end) = quote_pair(edit, quote)?;
        if !self.around {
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
