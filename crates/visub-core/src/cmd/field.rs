//! The field editor's commands, operators and visual-mode commands: ports
//! of `bubblesub2/commands/field_commands.py`, `field_helpers.py`,
//! `field_operators.py`, `field_visual.py` and `field_base.py`.

use crate::cmd::{CommandError, Registry};

/// Adds this module's commands to `registry`.
pub(crate) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.register_all([])
}
