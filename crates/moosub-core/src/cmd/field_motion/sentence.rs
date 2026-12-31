//! Sentences: the motions `(` and `)` and the objects `is` and `as`.
//!
//! A sentence ends at `.`, `!` or `?`, any `)`, `]`, `"` or `'` after
//! it, and then a blank or the end of the text; a blank row ends one
//! too. It starts at the first non-blank after the one before it.

use std::ops::Range;

use crate::cmd::ArgError;
use crate::cmd::field_motion::{direction, no_words, times};
use crate::cmd::{Argv, CommandError, FieldMotion, ParseArgs, Registry, field_base};
use crate::field_edit::FieldEdit;
use crate::state::VimMode;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<Sentence>()?;
    registry.add::<SentenceObject<false>>()?;
    registry.add::<SentenceObject<true>>()?;
    Ok(())
}

/// The sentences of `text`: where each starts and where its last
/// character ends.
fn sentences(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut at = skip_blanks(text, 0);
    while at < text.len() {
        let end = sentence_end(text, at);
        found.push(at..end);
        at = skip_blanks(text, end);
    }
    found
}

fn skip_blanks(text: &str, at: usize) -> usize {
    text[at..]
        .find(|character: char| !character.is_whitespace())
        .map_or(text.len(), |offset| at + offset)
}

/// Where the sentence starting at `start` ends: after its terminator
/// and closers, before the blank row that cuts it, or at the text's
/// end less its trailing blanks.
fn sentence_end(text: &str, start: usize) -> usize {
    for (offset, character) in text[start..].char_indices() {
        let at = start + offset;
        if character == '\n' && text[at + 1..].lines().next().is_some_and(blank_row) {
            return at;
        }
        if !matches!(character, '.' | '!' | '?') {
            continue;
        }
        let mut end = at + character.len_utf8();
        while let Some(closer) = text[end..].chars().next().filter(|c| ")]\"'".contains(*c)) {
            end += closer.len_utf8();
        }
        if text[end..].chars().next().is_none_or(char::is_whitespace) {
            return end;
        }
    }
    text.trim_end().len()
}

fn blank_row(row: &str) -> bool {
    row.trim().is_empty()
}

/// The start of the sentence after `at`, or the text's last character.
fn next_start(text: &str, at: usize) -> usize {
    sentences(text)
        .into_iter()
        .map(|sentence| sentence.start)
        .find(|&start| start > at)
        .unwrap_or_else(|| text.trim_end().len().saturating_sub(1).max(at))
}

/// The start of the sentence `at` is in, or of the one before when `at`
/// is on its start.
fn previous_start(text: &str, at: usize) -> usize {
    sentences(text)
        .into_iter()
        .map(|sentence| sentence.start)
        .rfind(|&start| start < at)
        .unwrap_or(0)
}

/// `(` and `)`.
#[derive(Default)]
struct Sentence;

command!(
    Sentence,
    AsFieldMotion,
    "sentence",
    "move the cursor to the start of the previous or next sentence",
    hidden,
    requires_count
);

impl ParseArgs for Sentence {
    type Args<'a> = bool;

    fn parse(&self, argv: Argv<'_>) -> Result<bool, ArgError> {
        direction(argv)
    }
}

impl Sentence {
    fn target(edit: &FieldEdit, count: Option<u32>, backward: bool) -> usize {
        let text = edit.buffer();
        (0..times(count)).fold(edit.cursor(), |at, _| {
            if backward {
                previous_start(text, at)
            } else {
                next_start(text, at)
            }
        })
    }
}

impl FieldMotion for Sentence {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        count: Option<u32>,
        backward: bool,
    ) -> Option<Range<usize>> {
        let target = Self::target(edit, count, backward);
        let cursor = edit.cursor();
        let target = if !backward && target + 1 == edit.buffer().trim_end().len() {
            // the last sentence: an operator takes it to its end
            edit.buffer().trim_end().len()
        } else {
            target
        };
        match target.cmp(&cursor) {
            std::cmp::Ordering::Less => Some(target..cursor),
            std::cmp::Ordering::Equal => None,
            std::cmp::Ordering::Greater => Some(cursor..target),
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
}

/// `is` and `as`: the sentence under the cursor, and with `around` the
/// blanks after it, or before it when none follow. On blanks between
/// two sentences `is` takes the blanks and `as` the next sentence too.
/// A count takes more of them (`is`: sentences and blanks alike).
#[derive(Default)]
struct SentenceObject<const AROUND: bool>;

command!(
    SentenceObject<false>,
    AsFieldMotion,
    "inner_sentence",
    "select the sentence under the cursor",
    hidden,
    requires_count
);
command!(
    SentenceObject<true>,
    AsFieldMotion,
    "around_sentence",
    "select the sentence under the cursor and the blanks after it",
    hidden,
    requires_count
);

no_words!(SentenceObject<AROUND>);

/// The text as alternating blanks and sentences, as ranges, with
/// whether each is a sentence.
fn units(text: &str) -> Vec<(Range<usize>, bool)> {
    let mut found = Vec::new();
    let mut at = 0;
    for sentence in sentences(text) {
        if sentence.start > at {
            found.push((at..sentence.start, false));
        }
        at = sentence.end;
        found.push((sentence, true));
    }
    if at < text.len() {
        found.push((at..text.len(), false));
    }
    found
}

fn sentence_object(edit: &FieldEdit, around: bool, count: u32) -> Option<Range<usize>> {
    let text = edit.buffer();
    let units = units(text);
    let cursor = edit.cursor();
    let first = units
        .iter()
        .position(|(range, _)| range.contains(&cursor))?;
    let mut last = first;
    let mut start = units[first].0.start;
    if !around {
        last = (first + count.max(1) as usize - 1).min(units.len() - 1);
        return Some(start..units[last].0.end);
    }
    let on_sentence = units[first].1;
    // `as` counts sentences, each with the blanks after it; from blanks
    // it takes those and the sentence after them, without its blanks
    let mut left = count.max(1);
    let mut index = first;
    let mut took_blanks_after = false;
    if !on_sentence {
        index += 1;
        last = index.min(units.len() - 1);
        index += 1;
        left -= 1;
    }
    while left > 0 && index < units.len() {
        last = index;
        took_blanks_after = false;
        if units.get(index + 1).is_some_and(|(_, sentence)| !sentence) {
            last = index + 1;
            took_blanks_after = true;
        }
        index = last + 1;
        left -= 1;
    }
    if on_sentence && !took_blanks_after && first > 0 {
        // the last sentence: the blanks before it go instead
        start = units[first - 1].0.start;
    }
    Some(start..units[last].0.end)
}

impl<const AROUND: bool> FieldMotion for SentenceObject<AROUND> {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        count: Option<u32>,
        (): (),
    ) -> Option<Range<usize>> {
        sentence_object(edit, AROUND, count.unwrap_or(1))
    }

    fn navigate(&self, edit: &mut FieldEdit, mode: VimMode, count: Option<u32>, (): ()) -> bool {
        field_base::navigate_text_object(edit, mode, self.range(edit, None, count, ()))
    }
}
