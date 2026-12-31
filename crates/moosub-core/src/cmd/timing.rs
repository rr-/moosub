//! Timing commands: merged lines ([`merged`]).
//!
//! The karaoke commands, `:fade`, `:shift`, `:stretch`, `:start`,
//! `:end_time` and `:dur` are Lua now: the repo's `commands/karaoke.lua`,
//! `commands/fade.lua` and `commands/timing.lua`; `:merge_next` is too, in
//! `commands/lines.lua`, and `:seek`, in `commands/playhead.lua`.

pub(super) mod merged;

use crate::cmd::{CommandError, Registry};

/// Adds this module's commands to `registry`.
pub(crate) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    merged::register(registry)
}
