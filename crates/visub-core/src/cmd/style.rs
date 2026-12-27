//! Styles and per-line metadata: ports of
//! `bubblesub2/commands/style_commands.py`, `metadata_commands.py`,
//! `actor_commands.py` and `language_commands.py`, one submodule each
//! (`list` and `edit` for the styles).
//!
//! Differences from Python: `:actors` still shows its rows in
//! [`Editor::overlay`] as plain text, and the commands a popup
//! runs on its selected row (`style_delete`, `style_move`...) take it as
//! `--index` (the styles popups' keys pass it). The styles popups are
//! ported: their state is [`PopupState`](crate::overlay::PopupState)
//! (the edit page's is `popup`), the field logic `edit`, their keys are
//! in `input::popup::styles`. So is `:metadata`'s (`metadata`,
//! `input::popup::metadata`).

mod actor;
pub mod edit;
mod language;
mod list;
pub mod metadata;
pub mod popup;

use crate::cmd::{CommandError, Registry};
use crate::editor::{Editor, Overlay};

/// Adds this module's commands to `registry`.
pub(crate) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    list::register(registry)?;
    metadata::register(registry)?;
    actor::register(registry)?;
    language::register(registry)
}

/// Shows `rows` over the grid under `title`, as the popups' lists.
fn show_list(editor: &mut Editor, title: &str, rows: Vec<String>) {
    editor.enter_overlay_mode(Overlay::new(title.to_owned(), rows));
}
