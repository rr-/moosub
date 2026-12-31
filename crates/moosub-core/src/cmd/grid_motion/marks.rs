//! Marks: `mark` (vim's `m{a-z}`) names the current subtitle line, and
//! `goto_mark` (`` `{a-z} ``) goes back to it.
//!
//! A mark holds the line's [`LineId`], which edits, undo and the lines
//! moving around keep, so it follows the line rather than its row. Ids
//! are unique in the process, so a mark finds its line only in the
//! document that holds it; setting the same name in another tab moves
//! it there (vim's uppercase marks, for every name). A deleted line takes
//! its marks with it until undo brings it back.
//!
//! `'` is not a mark key here: timing mode seeks with it, and the field
//! editor focuses a field with `'a` and `'s`.

use crate::cmd::{ArgError, CommandResult, Cx, Edit};
use crate::cmd::{Argv, Motion, MotionCx, ParseArgs};
use crate::document::Document;

/// A mark's name: one letter.
fn parse_name(argv: Argv<'_>) -> Result<char, ArgError> {
    let mut chars = argv.get(0).unwrap_or_default().chars();
    match (chars.next(), chars.next(), argv.len()) {
        (Some(name), None, 1) if name.is_ascii_alphabetic() => Ok(name),
        _ => Err(ArgError::Invalid(
            "expected a mark's name, a letter".to_owned(),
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
    "name the current subtitle line with a letter, for goto_mark"
);

impl ParseArgs for Mark {
    type Args<'a> = char;

    fn parse(&self, argv: Argv<'_>) -> Result<char, ArgError> {
        parse_name(argv)
    }
}

impl Edit for Mark {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, name: char) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let line = document.and_then(|document| {
            let subs = &document.subs;
            Some(subs.line(subs.current_sub()?).id)
        });
        match line {
            Some(line) => {
                editor.marks.insert(name, line);
            }
            None => editor.flash("no line to mark"),
        }
        Ok(())
    }
}

/// `goto_mark`: the line a mark names.
#[derive(Default)]
pub(super) struct GotoMark;

command!(
    GotoMark,
    AsMotion,
    "goto_mark",
    "move to the subtitle line a mark names",
    jumps()
);

impl ParseArgs for GotoMark {
    type Args<'a> = char;

    fn parse(&self, argv: Argv<'_>) -> Result<char, ArgError> {
        parse_name(argv)
    }
}

impl Motion for GotoMark {
    fn target(
        &self,
        document: &Document,
        cx: &mut MotionCx<'_>,
        _: Option<u32>,
        name: char,
    ) -> Option<usize> {
        let target = cx
            .mark(name)
            .and_then(|id| document.subs.iter().position(|line| line.id == id));
        if target.is_none() {
            cx.flash(format!("mark not set: {name}"));
        }
        target
    }
}
