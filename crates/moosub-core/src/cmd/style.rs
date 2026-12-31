//! Styles and per-line metadata: styles, metadata and languages, one
//! submodule each (`list` and `edit` for the styles). `:actors` and
//! `actor_rename` are Lua, the repo's `commands/actors.lua`.
//!
//! Differences from Python: the commands a popup
//! runs on its selected row (`style_delete`, `style_move`...) take it as
//! `--index` (the styles popups' keys pass it). The styles popups are
//! ported: their state is [`PopupState`](crate::overlay::PopupState)
//! (the edit page's is `popup`), the field logic `edit`, their keys are
//! in `input::popup::styles`. So is `:metadata`'s (`metadata`,
//! `input::popup::metadata`).

mod language;
mod list;
mod metadata;
mod transfer;

use crate::cmd::{CommandError, Registry};

/// Adds this module's commands to `registry`.
pub(crate) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    list::register(registry)?;
    metadata::register(registry)?;
    transfer::register(registry)?;
    language::register(registry)
}
