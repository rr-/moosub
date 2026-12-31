//! `:repeat_change`, vim's `.`: plays the keys of the last change again
//! (see [`crate::input::repeat`]).

use crate::cmd::ArgError;
use crate::cmd::{Argv, CommandError, CommandResult, ParseArgs, Registry, Top, TopLevel, no_args};
use crate::input::repeat::repeat;

#[derive(Default)]
pub(super) struct RepeatChange;

command!(
    RepeatChange,
    AsTopLevel,
    "repeat_change",
    "repeat the last change (count times)",
    requires_count
);

impl ParseArgs for RepeatChange {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        no_args(argv)
    }
}

impl TopLevel for RepeatChange {
    fn run(&self, top: Top<'_>, count: Option<u32>, (): ()) -> CommandResult {
        repeat(top.core, top.registry, count.unwrap_or(1))
    }
}

/// Adds this module's commands to `registry`.
pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<RepeatChange>()?;
    Ok(())
}
