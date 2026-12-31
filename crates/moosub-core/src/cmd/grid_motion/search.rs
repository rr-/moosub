//! `search_next` and `search_previous`: port of `grid_motions.py`'s
//! `_SearchMotion` and `_SearchStepMotion`, and `search_word`
//! (`SearchWordCommand`), vim's `*` and `#`.
//!
//! In text normal mode, where a subtitle is vim's line, a step starts
//! from the text cursor and lands it on the match, in the current
//! subtitle or another one, so `n` goes match by match as in vim, rows
//! of a subtitle included. In timing mode and the grid's visual mode a
//! step goes from subtitle to subtitle, as in Python.

use std::ops::Range;

use crate::cmd::{ArgError, CommandResult, Cx, Edit};
use crate::cmd::{Argv, Motion, MotionCx, ParseArgs};
use crate::document::Document;
use crate::document::SearchField;
use crate::document::subs_query::{Languages, Offset, SearchOptions, find_matches, parse_search};
use crate::field_edit::FieldName;
use crate::state::VimMode;

/// `search_next` (`REVERSE` false) or `search_previous`: the next match in
/// the search's direction, or against it.
#[derive(Default)]
pub(super) struct SearchStep<const REVERSE: bool>;

command!(
    SearchStep<false>,
    AsMotion,
    "search_next",
    "move to the next search match, in the search's direction; the query's /@column and /offset suffixes apply (docs/SEARCH.md)",
    jumps()
);
command!(
    SearchStep<true>,
    AsMotion,
    "search_previous",
    "move to the previous search match, against the search's direction; the query's /@column and /offset suffixes apply (docs/SEARCH.md)",
    jumps()
);

impl<const REVERSE: bool> ParseArgs for SearchStep<REVERSE> {
    /// The fields the flags pick; `None` for none, where the query's
    /// column suffix and the `search_all_columns` setting pick them.
    type Args<'a> = Option<SearchOptions>;

    /// `--text`, `--note`, `--style`, `--actor` pick the fields, `--all`
    /// every one.
    fn parse(&self, argv: Argv<'_>) -> Result<Option<SearchOptions>, ArgError> {
        if argv.is_empty() {
            return Ok(None);
        }
        let mut options = SearchOptions {
            text: false,
            note: false,
            style: false,
            actor: false,
            all_fields: false,
            languages: Languages::None,
        };
        for word in argv.iter() {
            let flag = match word {
                "--text" => &mut options.text,
                "--note" => &mut options.note,
                "--style" => &mut options.style,
                "--actor" => &mut options.actor,
                "--all" => &mut options.all_fields,
                _ => return Err(ArgError::Invalid(format!("unrecognized argument: {word}"))),
            };
            *flag = true;
        }
        Ok(Some(options))
    }
}

/// Where a search stands: a line, a column (its
/// [`SearchField::column_rank`], the languages shown in neither after
/// them) and the offset of a match in it.
type Position = (usize, u8, usize);

/// The match after `origin` (before it, `backward`), and whether the
/// search went round the end of the document to find it. `positions` is
/// sorted and not empty.
fn step(positions: &[Position], origin: Position, backward: bool) -> (Position, bool) {
    if backward {
        let before = positions.partition_point(|&position| position < origin);
        match before.checked_sub(1) {
            Some(index) => (positions[index], false),
            None => (positions[positions.len() - 1], true),
        }
    } else {
        let after = positions.partition_point(|&position| position <= origin);
        match positions.get(after) {
            Some(&position) => (position, false),
            None => (positions[0], true),
        }
    }
}

/// `byte` of `text` moved `by` characters, kept inside the text (on its
/// last character at most, where a cursor can be).
fn shift_chars(text: &str, byte: usize, by: i64) -> usize {
    let last = text.char_indices().next_back().map_or(0, |(at, _)| at);
    let mut at = byte.min(last);
    for _ in 0..by.unsigned_abs() {
        at = if by < 0 {
            text[..at].char_indices().next_back().map_or(0, |(i, _)| i)
        } else {
            text[at..]
                .chars()
                .next()
                .map_or(at, |c| (at + c.len_utf8()).min(last))
        };
    }
    at
}

/// Where the cursor stops for the match `span` of `text` with `offset`.
fn offset_position(text: &str, span: (usize, usize), offset: Option<Offset>) -> usize {
    match offset {
        Some(Offset::Start(by)) => shift_chars(text, span.0, by),
        Some(Offset::End(by)) => {
            let end = text[..span.1]
                .char_indices()
                .next_back()
                .map_or(span.0, |(at, _)| at);
            shift_chars(text, end, by)
        }
        _ => span.0,
    }
}

/// The field of the column ranked `rank`.
fn ranked(rank: u8) -> SearchField {
    SearchField::ALL
        .into_iter()
        .find(|field| field.column_rank() == rank)
        .unwrap_or(SearchField::Text)
}

impl<const REVERSE: bool> Motion for SearchStep<REVERSE> {
    fn target(
        &self,
        document: &Document,
        editor: &mut MotionCx<'_>,
        count: Option<u32>,
        flags: Option<SearchOptions>,
    ) -> Option<usize> {
        let subs = &document.subs;
        if editor.search.query.is_empty() {
            return None;
        }
        editor.show_search();
        let spec = match parse_search(&editor.search.query, editor.search.backward) {
            Ok(spec) => spec,
            Err(message) => {
                editor.flash(message);
                return None;
            }
        };
        let active = editor.modal.normal_field.search_field();
        let options = match (&spec.column, flags) {
            (None, Some(flags)) => flags,
            (column, _) => SearchOptions::for_columns(
                column.as_ref(),
                editor.settings.search_all_columns,
                active,
            ),
        };
        let results = find_matches(subs.iter(), &spec.pattern, &options);
        if results.is_empty() {
            let message = format!("No matches: {}", editor.search.query);
            editor.flash(message);
            return None;
        }
        let line_offset = match spec.offset {
            Some(Offset::Lines(by)) => by,
            _ => 0,
        };
        let current = subs.current_sub().unwrap_or(0);
        // in text normal mode the search starts from the text cursor and
        // lands it on the match, in whichever column that is
        let in_field = editor
            .modal
            .field_edit
            .as_ref()
            .filter(|edit| {
                editor.modal.mode == VimMode::TextNormal
                    && edit.subtitle_index == current
                    && edit.field == editor.modal.normal_field
                    && !edit.is_dirty()
            })
            .map(|edit| (edit.field.search_field(), edit.cursor()));
        // every match is a stop, so a count steps over them one by one, as
        // Python does, line by line and in a line column by column
        let mut positions: Vec<Position> = Vec::with_capacity(results.len());
        for result in &results {
            let line = subs.line(result.index);
            for found in &result.fields {
                let rank = found.field.column_rank();
                let text = found.field.of(line);
                positions.extend(
                    found.spans.iter().map(|&span| {
                        (result.index, rank, offset_position(text, span, spec.offset))
                    }),
                );
            }
            for (at, (_, spans)) in (4u8..).zip(&result.languages) {
                positions.extend(spans.iter().map(|&(start, _)| (result.index, at, start)));
            }
        }
        positions.sort_unstable();
        let backward = editor.search.backward != REVERSE;
        // a line offset moved the cursor off the match's line: step
        // from the line the match would be on
        let from = usize::try_from(i64::try_from(current).unwrap_or(0) - line_offset).unwrap_or(0);
        let origin = match in_field {
            Some((field, cursor)) => (from, field.column_rank(), cursor),
            None if backward => (from, 0, 0),
            None => (from, u8::MAX, usize::MAX),
        };
        let (mut target, mut wrapped) = (origin, false);
        for _ in 0..count.unwrap_or(1).max(1) {
            let (next, step_wrapped) = step(&positions, target, backward);
            target = next;
            wrapped |= step_wrapped;
        }
        let only_match = if in_field.is_some() {
            target == origin
        } else {
            target.0 == from
        };
        if !wrapped {
            editor.clear_flash();
        } else if only_match {
            editor.flash("Search wrapped: only match");
        } else if backward {
            editor.flash("search hit TOP, continuing at BOTTOM");
        } else {
            editor.flash("search hit BOTTOM, continuing at TOP");
        }
        if in_field.is_some() && line_offset == 0 && target.1 < 4 {
            editor.place_text_cursor(FieldName::of_search_field(ranked(target.1)), target.2);
        }
        let line = i64::try_from(target.0).unwrap_or(0) + line_offset;
        Some(
            usize::try_from(line)
                .unwrap_or(0)
                .min(subs.count().saturating_sub(1)),
        )
    }
}

/// `search_word`: searches for the word under the text cursor, as a
/// whole word when it is made of word characters (unless `--anywhere`,
/// `g*`), down (`*`) or up (`--backward`, `#`).
#[derive(Default)]
pub(super) struct SearchWord;

command!(
    SearchWord,
    AsEdit,
    "search_word",
    "search for the word under the text cursor, as vim's * and #"
);

/// What `search_word` was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct WordSearch {
    backward: bool,
    /// Not between word boundaries (`g*`, `g#`).
    anywhere: bool,
}

impl ParseArgs for SearchWord {
    /// `--backward`, `--anywhere`.
    type Args<'a> = WordSearch;

    fn parse(&self, argv: Argv<'_>) -> Result<WordSearch, ArgError> {
        let mut search = WordSearch {
            backward: false,
            anywhere: false,
        };
        for word in argv.iter() {
            match word {
                "--backward" => search.backward = true,
                "--anywhere" => search.anywhere = true,
                _ => {
                    return Err(ArgError::Invalid(format!("unrecognized argument: {word}")));
                }
            }
        }
        Ok(search)
    }
}

/// Whether `character` is a keyword character, as `*` reads them.
fn is_keyword(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// The word `*` searches for, as vim picks it: the keyword under the
/// cursor at byte `cursor` of `text`, else the first one after it on its
/// row, else the run of non-blanks under or after it on the row.
pub(crate) fn star_word(text: &str, cursor: usize) -> Option<Range<usize>> {
    let row_end = text[cursor..]
        .find('\n')
        .map_or(text.len(), |at| cursor + at);
    let row_start = text[..cursor].rfind('\n').map_or(0, |at| at + 1);
    let around = |is_part: fn(char) -> bool, at: usize| {
        let start = text[row_start..at]
            .char_indices()
            .rev()
            .take_while(|&(_, character)| is_part(character))
            .last()
            .map_or(at, |(offset, _)| row_start + offset);
        let end = text[at..row_end]
            .char_indices()
            .find(|&(_, character)| !is_part(character))
            .map_or(row_end, |(offset, _)| at + offset);
        start..end
    };
    let first = |is_part: fn(char) -> bool| {
        text[cursor..row_end]
            .char_indices()
            .find(|&(_, character)| is_part(character))
            .map(|(offset, _)| around(is_part, cursor + offset))
    };
    first(is_keyword).or_else(|| first(|character| !character.is_whitespace()))
}

/// `word` as a search query: literal, between word boundaries (vim's
/// `\<word\>`) when it is all word characters, and ignoring case, as
/// `*` takes no notice of an upper-case letter (vim's `smartcase`).
fn word_query(word: &str, anywhere: bool) -> String {
    let escaped = regex::escape(word).replace('/', r"\/");
    if !anywhere && word.chars().all(is_keyword) {
        format!(r"\<{escaped}\>\c")
    } else {
        format!(r"{escaped}\c")
    }
}

/// A subtitle text's first word: its first run of letters, digits and
/// underscores, override tags (`{\i1}`) and escapes (`\N`) skipped.
fn first_word(text: &str) -> Option<&str> {
    let mut chars = text.char_indices();
    while let Some((start, character)) = chars.next() {
        match character {
            '{' => {
                chars.find(|&(_, character)| character == '}');
            }
            '\\' => {
                chars.next();
            }
            _ if character.is_alphanumeric() || character == '_' => {
                let end = text[start..]
                    .find(|character: char| !(character.is_alphanumeric() || character == '_'))
                    .map_or(text.len(), |length| start + length);
                return Some(&text[start..end]);
            }
            _ => {}
        }
    }
    None
}

impl Edit for SearchWord {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, args: WordSearch) -> CommandResult {
        let WordSearch { backward, anywhere } = args;
        let in_field = matches!(
            cx.editor().modal.mode,
            VimMode::TextNormal | VimMode::TextVisual | VimMode::TextInsert
        );
        let found = if in_field {
            cx.editor_mut().modal.field_edit.as_mut().and_then(|edit| {
                let range = star_word(edit.buffer(), edit.cursor())?;
                let query = word_query(&edit.buffer()[range.clone()], anywhere);
                // from the word's start, so `#` doesn't land on the word
                edit.set_cursor(range.start);
                Some(query)
            })
        } else {
            // in the grid, the current subtitle's first word, as vim's `*`
            // at a line's start takes the word after the cursor
            cx.document().ok().and_then(|document| {
                let subs = &document.subs;
                first_word(&subs.line(subs.current_sub()?).text)
                    .map(|word| word_query(word, anywhere))
            })
        };
        let editor = cx.editor_mut();
        let Some(query) = found else {
            editor.flash("No word under the cursor");
            return Ok(());
        };
        editor.search.query = query;
        editor.search.backward = backward;
        cx.run("search_next", count, Argv::NONE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_pick_the_fields_and_default_to_the_text() {
        let parse = |words: &[&str]| SearchStep::<false>.parse(Argv::Strs(words));
        assert_eq!(parse(&[]).unwrap(), None);
        let actor = parse(&["--actor"]).unwrap().unwrap();
        assert!(actor.actor && !actor.text);
        let all = parse(&["--all"]).unwrap().unwrap();
        assert!(all.all_fields && !all.text);
        assert_eq!(
            parse(&["--x"]).unwrap_err().to_string(),
            "unrecognized argument: --x"
        );
    }

    #[test]
    fn g_star_searches_without_word_bounds() {
        assert_eq!(word_query("cat", false), r"\<cat\>\c");
        assert_eq!(word_query("cat", true), r"cat\c");
        let parse = |words: &[&str]| SearchWord.parse(Argv::Strs(words)).unwrap();
        assert!(parse(&["--anywhere", "--backward"]).anywhere);
        assert!(!parse(&[]).anywhere);
    }

    #[test]
    fn star_takes_the_keyword_under_or_after_the_cursor_on_its_row() {
        fn word(text: &str, cursor: usize) -> Option<&str> {
            star_word(text, cursor).map(|range| &text[range])
        }
        assert_eq!(word("a cat", 3), Some("cat"));
        assert_eq!(word("a cat", 1), Some("cat"));
        assert_eq!(word("a, cat", 1), Some("cat"));
        assert_eq!(word("cat ...", 3), Some("..."));
        assert_eq!(word("cat\n...", 1), Some("cat"));
        assert_eq!(word("cat ...\ndog", 4), Some("..."));
        assert_eq!(word("cat  ", 3), None);
    }

    #[test]
    fn a_step_goes_strictly_past_the_origin_and_wraps() {
        let positions = [(0, 1, 0), (1, 2, 0), (1, 2, 4)];
        assert_eq!(step(&positions, (1, 2, 0), false), ((1, 2, 4), false));
        assert_eq!(
            step(&positions, (1, u8::MAX, usize::MAX), false),
            ((0, 1, 0), true)
        );
        assert_eq!(step(&positions, (1, 2, 0), true), ((0, 1, 0), false));
        assert_eq!(step(&positions, (0, 0, 0), true), ((1, 2, 4), true));
    }
}
