//! `jump_older` and `jump_newer`, vim's `<c-o>` and `<c-i>`: back and
//! forth through the lines jumps left (see [`crate::jumps`]).

use crate::cmd::{ArgError, Argv, CommandResult, ParseArgs, Top, TopLevel, no_args};

/// `jump_older`, or `jump_newer` when `NEWER`.
#[derive(Default)]
pub(super) struct Jump<const NEWER: bool>;

command!(
    Jump<false>,
    AsTopLevel,
    "jump_older",
    "go back to the line an earlier jump left (count times)",
    requires_count
);
command!(
    Jump<true>,
    AsTopLevel,
    "jump_newer",
    "go forward again through the lines jumps left (count times)",
    requires_count
);

impl<const NEWER: bool> ParseArgs for Jump<NEWER> {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        no_args(argv)
    }
}

impl<const NEWER: bool> TopLevel for Jump<NEWER> {
    fn run(&self, top: Top<'_>, count: Option<u32>, (): ()) -> CommandResult {
        let Some(open) = top.core.documents.active_mut() else {
            return Ok(());
        };
        let subs = &mut open.document.subs;
        let current = subs.current_sub().map(|row| subs.line(row).id);
        let count = count.unwrap_or(1) as usize;
        match top.core.editor.jumps.step(subs, current, !NEWER, count) {
            Some(row) => {
                subs.goto(row);
            }
            None => top.core.editor.flash(if NEWER {
                "At the newest jump"
            } else {
                "At the oldest jump"
            }),
        }
        Ok(())
    }
}
