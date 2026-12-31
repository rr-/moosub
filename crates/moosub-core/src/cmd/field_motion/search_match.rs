//! `gn` and `gN`: the next or previous match of the last search as a text
//! object, so `cgn` changes it and `.` goes on to the next one.
//!
//! Only the text of the field being edited is searched, wrapping round
//! its ends as `wrapscan` does; the query's column and offset suffixes
//! are ignored. A match the cursor is on is the one taken, as in vim.

use std::ops::Range;

use crate::cmd::field_motion::no_words;
use crate::cmd::{ArgError, CommandError, FieldMotion, Registry, field_base};
use crate::document::subs_query::{compile_query, parse_search, spans_in};
use crate::field_edit::FieldEdit;
use crate::state::VimMode;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<SearchMatch<false>>()?;
    registry.add::<SearchMatch<true>>()?;
    Ok(())
}

/// The match of the last search the cursor is on, else the next one
/// (the previous one, `BACKWARD`).
#[derive(Default)]
struct SearchMatch<const BACKWARD: bool>;

command!(
    SearchMatch<false>,
    AsFieldMotion,
    "search_match",
    "select the search match under or after the cursor",
    hidden
);
command!(
    SearchMatch<true>,
    AsFieldMotion,
    "search_match_back",
    "select the search match under or before the cursor",
    hidden
);

no_words!(SearchMatch<BACKWARD>);

/// The match of `edit`'s last search to take: the one holding the cursor,
/// else the first after it (before it, `backward`), wrapping.
fn search_match(edit: &FieldEdit, backward: bool) -> Option<Range<usize>> {
    let search = &edit.search;
    if search.query.is_empty() {
        return None;
    }
    let spec = parse_search(&search.query, search.backward).ok()?;
    let spans: Vec<_> = spans_in(&compile_query(&spec.pattern), edit.buffer())
        .into_iter()
        .filter(|&(start, end)| start < end)
        .collect();
    let cursor = edit.cursor();
    let under = spans
        .iter()
        .find(|&&(start, end)| start <= cursor && cursor < end);
    let (start, end) = match under {
        Some(&span) => span,
        None if backward => spans
            .iter()
            .rfind(|&&(_, end)| end <= cursor)
            .or(spans.last())
            .copied()?,
        None => spans
            .iter()
            .find(|&&(start, _)| start > cursor)
            .or(spans.first())
            .copied()?,
    };
    Some(start..end)
}

impl<const BACKWARD: bool> FieldMotion for SearchMatch<BACKWARD> {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        _: Option<u32>,
        (): (),
    ) -> Option<Range<usize>> {
        search_match(edit, BACKWARD)
    }

    /// In visual mode the selection grows to the match's end, from where
    /// it began; elsewhere the cursor goes to the match's start.
    fn navigate(&self, edit: &mut FieldEdit, mode: VimMode, count: Option<u32>, (): ()) -> bool {
        let Some(range) = self.range(edit, None, count, ()) else {
            return false;
        };
        if mode == VimMode::TextVisual && edit.selection().is_some() {
            let last = edit.prev_boundary(range.end).max(range.start);
            edit.place_cursor(last);
            true
        } else {
            field_base::navigate_text_object(edit, mode, Some(range))
        }
    }
}
