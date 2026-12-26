//! Styles and per-line metadata: ports of
//! `bubblesub2/commands/style_commands.py`, `metadata_commands.py`,
//! `actor_commands.py` and `language_commands.py`.

use crate::cmd::{CommandError, Registry};

/// Adds this module's commands to `registry`.
pub(crate) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.register_all([])
}
