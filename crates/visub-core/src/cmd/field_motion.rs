//! The field editor's motions and jumping to a text: ports of
//! `bubblesub2/commands/field_motions.py` and `text_jump.py`.

use crate::cmd::{CommandError, Registry};

/// Adds this module's commands to `registry`.
pub(crate) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.register_all([])
}
