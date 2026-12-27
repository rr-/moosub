//! Document-wide commands: tabs, includes, `:s`, settings and themes,
//! key bindings and help, undo and the command line. Ports of
//! `bubblesub2/commands/document_commands.py`, `include_commands.py`,
//! `substitute_commands.py`, `set_commands.py`, `theme_commands.py`,
//! `keybinding_commands.py`, `bindings_commands.py`, `help_commands.py`,
//! `undo_commands.py` and `command_line_edit_commands.py`, one submodule
//! per group; each says how it differs from Python.

mod cmdline;
mod keys;
mod set;
mod snap;
mod substitute;
mod tabs;
mod undo;

pub(crate) use crate::cmd::document::substitute::substitute_words;

use crate::cmd::{CommandError, Registry};

/// Adds this module's commands to `registry`.
pub(crate) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    tabs::register(registry)?;
    snap::register(registry)?;
    substitute::register(registry)?;
    set::register(registry)?;
    keys::register(registry)?;
    undo::register(registry)?;
    cmdline::register(registry)
}
