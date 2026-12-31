//! The mark commands: `mark` (vim's `m{a-z}`) names the cursor's spot,
//! `goto_mark` (`` `{a-z} ``) goes back to its line and column, and
//! `goto_mark_line` (`'{a-z}`) to its line's first non-blank. What a mark
//! is, and the marks set on their own, are [`crate::marks`]'s, as is the
//! change list that `change_older` and `change_newer` (`g;`, `g,`) walk.
//!
//! Under a field operator `'a` spans whole subtitles, and `` `a ``
//! characters up to the mark when it is in the same subtitle
//! ([`MotionCx::span_chars`]), whole subtitles when it is in another.

use crate::cmd::{ArgError, CommandResult, Cx, Edit};
use crate::cmd::{Argv, Motion, MotionCx, ParseArgs, Top, TopLevel, no_args};
use crate::document::Document;
use crate::marks::{self, Marks};
use crate::merged_edit;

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

/// `change_older` and `change_newer` (`NEWER`), vim's `g;` and `g,`:
/// through the change list ([`marks::ChangeList`]).
#[derive(Default)]
pub(super) struct Change<const NEWER: bool>;

command!(
    Change<false>,
    AsTopLevel,
    "change_older",
    "go back to where an earlier change was (count times; vim's g;)",
    requires_count
);
command!(
    Change<true>,
    AsTopLevel,
    "change_newer",
    "go forward again through where the changes were (count times; vim's g,)",
    requires_count
);

impl<const NEWER: bool> ParseArgs for Change<NEWER> {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        no_args(argv)
    }
}

impl<const NEWER: bool> TopLevel for Change<NEWER> {
    fn run(&self, top: Top<'_>, count: Option<u32>, (): ()) -> CommandResult {
        let Some(open) = top.core.documents.active_mut() else {
            return Ok(());
        };
        let editor = &mut top.core.editor;
        let subs = &mut open.document.subs;
        let count = usize::try_from(count.unwrap_or(1)).unwrap_or(usize::MAX);
        let Some((row, column)) = editor.change_list.step(subs, !NEWER, count) else {
            editor.flash(if NEWER {
                "At the newest change"
            } else {
                "At the oldest change"
            });
            return Ok(());
        };
        subs.goto(row);
        let field = editor.modal.normal_field;
        let offset = marks::column_offset(field.get(subs.line(row)), column);
        merged_edit::place_text_cursor(subs, editor, field, offset);
        Ok(())
    }
}
