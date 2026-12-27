//! `search_next` and `search_previous`: port of `grid_motions.py`'s
//! `_SearchMotion` and `_SearchStepMotion`.
//!
//! Differences from Python: they step through the grid only. Stepping
//! through the matches inside the text being edited, from the text
//! cursor, waits for the field editor.

use crate::cmd::ArgError;
use crate::cmd::{Argv, Motion, MotionCx, ParseArgs};
use crate::document::Document;
use crate::document::SearchField;
use crate::document::subs_query::{SearchOptions, find_matches};

/// `search_next` (`REVERSE` false) or `search_previous`: the next match in
/// the search's direction, or against it.
#[derive(Default)]
pub(super) struct SearchStep<const REVERSE: bool>;

command!(
    SearchStep<false>,
    AsMotion,
    "search_next",
    "move to the next search match, in the search's direction"
);
command!(
    SearchStep<true>,
    AsMotion,
    "search_previous",
    "move to the previous search match, against the search's direction"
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
        let results = find_matches(subs.iter(), query, options);
        if results.is_empty() {
            let message = format!("No matches: {query}");
            editor.flash(message);
            return None;
        }
        // every text match is a stop, so a count steps over them one by
        // one, as Python does; a line matching elsewhere is one stop
        let mut positions: Vec<Position> = Vec::with_capacity(results.len());
        for result in &results {
            let spans = result.spans_for(SearchField::Text);
            if spans.is_empty() {
                positions.push((result.index, None));
            } else {
                positions.extend(spans.iter().map(|&(start, _)| (result.index, Some(start))));
            }
        }
        let backward = editor.search.backward != REVERSE;
        let current = subs.current_sub().unwrap_or(0);
        let origin = (current, if backward { None } else { LINE_END });
        let (mut target, mut wrapped) = (origin, false);
        for _ in 0..count.unwrap_or(1).max(1) {
            let (next, step_wrapped) = step(&positions, target, backward);
            target = next;
            wrapped |= step_wrapped;
        }
        if !wrapped {
            editor.clear_flash();
        } else if target.0 == current {
            editor.flash("Search wrapped: only match");
        } else if backward {
            editor.flash("search hit TOP, continuing at BOTTOM");
        } else {
            editor.flash("search hit BOTTOM, continuing at TOP");
        }
        Some(target.0)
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
    fn a_step_goes_strictly_past_the_origin_and_wraps() {
        let positions = [(0, None), (1, Some(0)), (1, Some(4))];
        assert_eq!(step(&positions, (1, Some(0)), false), ((1, Some(4)), false));
        assert_eq!(step(&positions, (1, LINE_END), false), ((0, None), true));
        assert_eq!(step(&positions, (1, Some(0)), true), ((0, None), false));
        assert_eq!(step(&positions, (0, None), true), ((1, Some(4)), true));
    }
}
