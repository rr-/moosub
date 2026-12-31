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
use crate::document::subs_query::{SearchOptions, find_matches};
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
    "move to the next search match, in the search's direction",
    jumps()
);
command!(
    SearchStep<true>,
    AsMotion,
    "search_previous",
    "move to the previous search match, against the search's direction",
    jumps()
);

impl<const REVERSE: bool> ParseArgs for SearchStep<REVERSE> {
    type Args<'a> = SearchOptions;

    /// `--text`, `--note`, `--style`, `--actor` pick the fields, `--all`
    /// every one; with none, the text.
    fn parse(&self, argv: Argv<'_>) -> Result<SearchOptions, ArgError> {
        let mut options = SearchOptions {
            text: false,
            note: false,
            style: false,
            actor: false,
            all_fields: false,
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
        if !(options.note || options.style || options.actor) {
            options.text = true;
        }
        Ok(options)
    }
}

/// Where a search stands: a line, and the offset of a match in its text;
/// `None` (before every offset) for a match only in another field.
type Position = (usize, Option<usize>);

/// Past every offset in a line.
const LINE_END: Option<usize> = Some(usize::MAX);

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

/// The field of a line a search looks in for a [`FieldName`].
const fn search_field(field: FieldName) -> SearchField {
    match field {
        FieldName::Text => SearchField::Text,
        FieldName::Note => SearchField::Note,
        FieldName::Actor => SearchField::Actor,
        FieldName::Style => SearchField::Style,
    }
}

impl<const REVERSE: bool> Motion for SearchStep<REVERSE> {
    fn target(
        &self,
        document: &Document,
        editor: &mut MotionCx<'_>,
        count: Option<u32>,
        options: SearchOptions,
    ) -> Option<usize> {
        let subs = &document.subs;
        let query = editor.search.query.as_str();
        if query.is_empty() {
            return None;
        }
        editor.show_search();
        let query = editor.search.query.as_str();
        let results = find_matches(subs.iter(), query, options);
        if results.is_empty() {
            let message = format!("No matches: {query}");
            editor.flash(message);
            return None;
        }
        let current = subs.current_sub().unwrap_or(0);
        // in text normal mode the search starts from the text cursor, and
        // its stops are the matches in the field being edited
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
            .map(|edit| (search_field(edit.field), edit.cursor()));
        let field = in_field.map_or(SearchField::Text, |(field, _)| field);
        // every match in the field is a stop, so a count steps over them
        // one by one, as Python does; a line matching elsewhere is one stop
        let mut positions: Vec<Position> = Vec::with_capacity(results.len());
        for result in &results {
            let spans = result.spans_for(field);
            if spans.is_empty() {
                positions.push((result.index, None));
            } else {
                positions.extend(spans.iter().map(|&(start, _)| (result.index, Some(start))));
            }
        }
        let backward = editor.search.backward != REVERSE;
        let origin = match in_field {
            // the current line's stop before its text is behind the
            // cursor, where `N` would stay forever
            Some((_, cursor)) => {
                positions.retain(|&position| position != (current, None));
                (current, Some(cursor))
            }
            None => (current, if backward { None } else { LINE_END }),
        };
        if positions.is_empty() {
            editor.flash("Search wrapped: only match");
            return None;
        }
        let (mut target, mut wrapped) = (origin, false);
        for _ in 0..count.unwrap_or(1).max(1) {
            let (next, step_wrapped) = step(&positions, target, backward);
            target = next;
            wrapped |= step_wrapped;
        }
        let only_match = if in_field.is_some() {
            target == origin
        } else {
            target.0 == current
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
        if in_field.is_some() {
            editor.place_text_cursor(target.1.unwrap_or(0));
        }
        Some(target.0)
    }
}

/// `search_word`: searches for the word under the text cursor, as a
/// whole word when it is made of word characters, down (`*`) or up
/// (`--backward`, `#`).
#[derive(Default)]
pub(super) struct SearchWord;

command!(
    SearchWord,
    AsEdit,
    "search_word",
    "search for the word under the text cursor, as vim's * and #"
);

impl ParseArgs for SearchWord {
    /// `--backward`.
    type Args<'a> = bool;

    fn parse(&self, argv: Argv<'_>) -> Result<bool, ArgError> {
        match (argv.get(0), argv.len()) {
            (_, 0) => Ok(false),
            (Some("--backward"), 1) => Ok(true),
            _ => Err(ArgError::Invalid(format!(
                "unrecognized argument: {}",
                argv.iter()
                    .find(|&word| word != "--backward")
                    .unwrap_or_default()
            ))),
        }
    }
}

/// Whether `character` is a keyword character, as `*` reads them.
fn is_keyword(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// The word `*` searches for, as vim picks it: the keyword under the
/// cursor at byte `cursor` of `text`, else the first one after it on its
/// row, else the run of non-blanks under or after it on the row.
fn star_word(text: &str, cursor: usize) -> Option<Range<usize>> {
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
fn word_query(word: &str) -> String {
    let escaped = regex::escape(word);
    if word.chars().all(is_keyword) {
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
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, backward: bool) -> CommandResult {
        let in_field = matches!(
            cx.editor().modal.mode,
            VimMode::TextNormal | VimMode::TextVisual | VimMode::TextInsert
        );
        let found = if in_field {
            cx.editor_mut().modal.field_edit.as_mut().and_then(|edit| {
                let range = star_word(edit.buffer(), edit.cursor())?;
                let query = word_query(&edit.buffer()[range.clone()]);
                // from the word's start, so `#` doesn't land on the word
                edit.set_cursor(range.start);
                Some(query)
            })
        } else {
            // in the grid, the current subtitle's first word, as vim's `*`
            // at a line's start takes the word after the cursor
            cx.document().ok().and_then(|document| {
                let subs = &document.subs;
                first_word(&subs.line(subs.current_sub()?).text).map(word_query)
            })
        };
        let editor = cx.editor_mut();
        let Some(query) = found else {
            editor.flash("No word under the cursor");
            return Ok(());
        };
        editor.search.query = query;
        editor.search.backward = backward;
        cx.run("search_next", count, Argv::Strs(&["--all"]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_pick_the_fields_and_default_to_the_text() {
        let parse = |words: &[&str]| SearchStep::<false>.parse(Argv::Strs(words));
        let text = parse(&[]).unwrap();
        assert!(text.text && !text.actor && !text.all_fields);
        let actor = parse(&["--actor"]).unwrap();
        assert!(actor.actor && !actor.text);
        let all = parse(&["--all"]).unwrap();
        assert!(all.all_fields && all.text);
        assert_eq!(
            parse(&["--x"]).unwrap_err().to_string(),
            "unrecognized argument: --x"
        );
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
        let positions = [(0, None), (1, Some(0)), (1, Some(4))];
        assert_eq!(step(&positions, (1, Some(0)), false), ((1, Some(4)), false));
        assert_eq!(step(&positions, (1, LINE_END), false), ((0, None), true));
        assert_eq!(step(&positions, (1, Some(0)), true), ((0, None), false));
        assert_eq!(step(&positions, (0, None), true), ((1, Some(4)), true));
    }
}
