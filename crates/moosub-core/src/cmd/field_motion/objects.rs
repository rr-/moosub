//! Text objects: the word or WORD under the cursor (`iw`, `aw`, `iW`,
//! `aW`), the enclosing delimiter pair (`ib`, `a[`, `i„`...) and quote
//! pair (`i"`, `a'`).

use std::ops::Range;

use crate::cmd::ArgError;
use crate::cmd::field_motion::scan;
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
/// after it, or before it when none follow; a count takes more of them
/// (see [`word_object`]).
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

/// A run of one class for the word objects: blanks stop at a row break,
/// and a row break is a run of its own, which the objects step over
/// without counting it, as vim steps over a line end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Run {
    start: usize,
    end: usize,
    kind: RunKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunKind {
    Break,
    Blank,
    Word,
}

impl Run {
    /// The run `at` is in, `None` at the end of the text.
    fn at(text: &str, at: usize, big: bool) -> Option<Run> {
        let first = text[at..].chars().next()?;
        let kind = if first == '\n' {
            RunKind::Break
        } else if first.is_whitespace() {
            RunKind::Blank
        } else {
            RunKind::Word
        };
        let word = scan::class(first, big);
        let same = |character: char| match kind {
            RunKind::Break => character == '\n',
            RunKind::Blank => is_blank(character),
            RunKind::Word => scan::class(character, big) == word,
        };
        Some(Run {
            start: scan::skip_back(text, at, same),
            end: scan::skip_forward(text, at, same),
            kind,
        })
    }

    /// The first run from `at` on that is no row break.
    fn after(text: &str, at: usize, big: bool) -> Option<Run> {
        let run = Run::at(text, at, big)?;
        if run.kind == RunKind::Break {
            Run::at(text, run.end, big)
        } else {
            Some(run)
        }
    }
}

/// A blank on a row: whitespace but the row break.
fn is_blank(character: char) -> bool {
    character.is_whitespace() && character != '\n'
}

/// `iw` / `aw` with a count, as vim's `current_word`: `iw` takes `count`
/// runs of words and blanks; `aw` takes `count` words, each with the
/// blanks before it when blanks come next, or else the blanks after it.
/// When `aw` began on a word and ended without blanks after it (a row's
/// last word), the blanks before the first word go too, unless they
/// are the row's indent; the row break itself never does.
fn word_object(edit: &FieldEdit, around: bool, big: bool, count: u32) -> Option<Range<usize>> {
    let text = edit.buffer();
    let mut at = edit.cursor().min(edit.prev_boundary(text.len()));
    if text[at..].starts_with('\n') {
        at = edit.prev_boundary(at);
    }
    let first = Run::at(text, at, big)?;
    let mut end = first.start;
    let mut ends_on_word = false;
    for _ in 0..count.max(1) {
        let run = Run::after(text, end, big)?;
        if !around {
            end = run.end;
            continue;
        }
        if run.kind == RunKind::Blank {
            end = Run::after(text, run.end, big)?.end;
            ends_on_word = true;
        } else {
            end = run.end;
            match Run::at(text, end, big) {
                Some(blanks) if blanks.kind == RunKind::Blank => {
                    end = blanks.end;
                    ends_on_word = false;
                }
                _ => ends_on_word = true,
            }
        }
    }
    let mut start = first.start;
    if around && ends_on_word && first.kind == RunKind::Word && start > 0 {
        let before = edit.prev_boundary(start);
        if let Some(blanks) = Run::at(text, before, big).filter(|run| run.kind == RunKind::Blank)
            && blanks.start > 0
            && !text[..blanks.start].ends_with('\n')
        {
            start = blanks.start;
        }
    }
    Some(start..end)
}

impl<const AROUND: bool, const BIG: bool> FieldMotion for WordObject<AROUND, BIG> {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        count: Option<u32>,
        (): (),
    ) -> Option<Range<usize>> {
        word_object(edit, AROUND, BIG, count.unwrap_or(1))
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

/// The nearest opener before `at` that no closer before `at` closes.
fn unclosed_opener(text: &str, at: usize, pair: Pair<'_>) -> Option<usize> {
    let mut depth = 0_usize;
    text[..at].char_indices().rev().find_map(|(at, character)| {
        if character == pair.close {
            depth += 1;
        } else if pair.open.contains(character) {
            if depth == 0 {
                return Some(at);
            }
            depth -= 1;
        }
        None
    })
}

/// Where the enclosing opener and its closer start
/// (`_find_enclosing_pair`): the opener under the cursor, or the nearest
/// unclosed one before it, or else the first one after it. A count of
/// `n` takes the `n`th pair out from there, as vim's `2i(`.
fn enclosing_pair(edit: &FieldEdit, pair: Pair<'_>, count: u32) -> Option<(usize, usize)> {
    let (text, cursor) = (edit.buffer(), edit.cursor());
    let opens = |character| pair.open.contains(character);
    // a closer under the cursor counts as already passed, so scanning
    // back from it finds its own opener
    let start = if edit.char_at(cursor).is_some_and(opens) {
        Some(cursor)
    } else {
        unclosed_opener(text, cursor, pair)
    };
    let mut start = start.or_else(|| {
        text[cursor..]
            .char_indices()
            .find(|&(_, character)| opens(character))
            .map(|(at, _)| cursor + at)
    })?;
    for _ in 1..count {
        start = unclosed_opener(text, start, pair)?;
    }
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
        count: Option<u32>,
        pair: Pair<'_>,
    ) -> Option<Range<usize>> {
        let (start, end) = enclosing_pair(edit, pair, count.unwrap_or(1))?;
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
/// next one; with `around` the blanks after it too, and with a count of
/// 2 or more (inner only) the quotes without the blanks.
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
        count: Option<u32>,
        quote: char,
    ) -> Option<Range<usize>> {
        let (start, end) = quote_pair(edit, quote)?;
        // as vim's, `2i"` takes the quotes too but not the blanks `a"` does
        if !AROUND {
            return Some(if count.unwrap_or(1) > 1 {
                start..edit.next_boundary(end)
            } else {
                edit.next_boundary(start)..end
            });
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
