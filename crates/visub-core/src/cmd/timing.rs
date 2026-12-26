//! Timing commands: ports of `bubblesub2/commands/karaoke_commands.py`,
//! `merged_commands.py`, `timing_ex_commands.py`,
//! `timing_selection_commands.py` and `fade_commands.py`.

use crate::cmd::{CommandError, Registry};

/// Adds this module's commands to `registry`.
pub(crate) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.register_all([])
}
