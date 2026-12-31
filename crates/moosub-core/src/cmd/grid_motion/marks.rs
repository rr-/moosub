//! The mark commands: `mark` (vim's `m{a-z}`) names the cursor's spot,
//! `goto_mark` (`` `{a-z} ``) goes back to its line and column, and
//! `goto_mark_line` (`'{a-z}`) to its line's first non-blank. What a mark
//! is, and the marks set on their own, are [`crate::marks`]'s.
//!
//! Under a field operator `'a` spans whole subtitles, and `` `a ``
//! characters up to the mark when it is in the same subtitle
//! ([`MotionCx::span_chars`]), whole subtitles when it is in another.

use crate::cmd::{ArgError, CommandResult, Cx, Edit};
use crate::cmd::{Argv, Motion, MotionCx, ParseArgs};
use crate::document::Document;
use crate::marks::{self, Marks};

/// A mark's name, one character that `allowed` takes.
fn parse_name(argv: Argv<'_>, allowed: fn(char) -> bool) -> Result<char, ArgError> {
    let mut chars = argv.get(0).unwrap_or_default().chars();
    match (chars.next(), chars.next(), argv.len()) {
        (Some(name), None, 1) if allowed(name) => Ok(name),
        _ => Err(ArgError::Invalid(
            "expected a mark's name, a letter or one of ' ` [ ] < > . ^".to_owned(),
        )),
    }
}

/// `mark`: names the current line.
#[derive(Default)]
pub(super) struct Mark;

command!(
    Mark,
    AsEdit,
    "mark",
    "name the cursor's spot with a letter, for goto_mark and goto_mark_line"
);

impl ParseArgs for Mark {
    type Args<'a> = char;

    fn parse(&self, argv: Argv<'_>) -> Result<char, ArgError> {
        parse_name(argv, Marks::settable)
    }
}

impl Edit for Mark {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, name: char) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let at = document.and_then(|document| marks::cursor_pos(&document.subs, editor));
        match at {
            Some(at) => editor.marks.set(name, at),
            None => editor.flash("no line to mark"),
        }
        Ok(())
    }
}

/// `goto_mark` and `goto_mark_line`: the spot a mark names, or its
/// line.
#[derive(Default)]
pub(super) struct GotoMark<const LINE: bool>;

command!(
    GotoMark<false>,
    AsMotion,
    "goto_mark",
    "move to the line and column a mark names (vim's `a)",
    jumps()
);

command!(
    GotoMark<true>,
    AsMotion,
    "goto_mark_line",
    "move to the first non-blank of the line a mark names (vim's 'a)",
    jumps()
);

impl<const LINE: bool> ParseArgs for GotoMark<LINE> {
    type Args<'a> = char;

    fn parse(&self, argv: Argv<'_>) -> Result<char, ArgError> {
        parse_name(argv, Marks::readable)
    }
}

impl<const LINE: bool> Motion for GotoMark<LINE> {
    fn target(
        &self,
        document: &Document,
        cx: &mut MotionCx<'_>,
        _: Option<u32>,
        name: char,
    ) -> Option<usize> {
        let found = cx.mark(name).and_then(|mark| {
            let index = document.subs.iter().position(|line| line.id == mark.line)?;
            Some((index, mark.column))
        });
        let Some((index, column)) = found else {
            cx.flash(format!("mark not set: {name}"));
            return None;
        };
        let field = cx.modal.normal_field;
        let text = field.get(document.subs.line(index));
        let offset = if LINE {
            text.len() - text.trim_start().len()
        } else {
            cx.span_chars();
            text.char_indices()
                .nth(column)
                .map_or(text.len(), |(at, _)| at)
        };
        cx.place_text_cursor(field, offset);
        Some(index)
    }
}
