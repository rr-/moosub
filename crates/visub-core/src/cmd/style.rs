//! Styles and per-line metadata: ports of
//! `bubblesub2/commands/style_commands.py`, `metadata_commands.py`,
//! `actor_commands.py` and `language_commands.py`, one submodule each
//! (`list` and `edit` for the styles).
//!
//! Differences from Python: there are no interactive popups yet, so
//! `:styles`, `:actors` and `:metadata` show their rows in
//! [`Editor::overlay`] as plain text, and the commands the popups run on
//! their selected row (`style_delete`, `style_move`...) take it as
//! `--index` only. What the popups do in place (renaming an actor or a
//! style on its row, the style and Script Info edit popups with their
//! `style_set_fields` and `metadata_set_fields`) waits for them; the
//! style edit popup's field logic is ported, in `edit`. Yanking and
//! pasting a style wait for a clipboard.

mod actor;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "for the style edit popup, not ported yet")
)]
mod edit;
mod language;
mod list;
mod metadata;

use crate::cmd::{CommandError, Registry};
use crate::editor::{Editor, Overlay};
use crate::state::VimMode;

/// Adds this module's commands to `registry`.
pub(crate) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    list::register(registry)?;
    metadata::register(registry)?;
    actor::register(registry)?;
    language::register(registry)
}

/// Shows `rows` over the grid under `title`, as the popups' lists.
fn show_list(editor: &mut Editor, title: &str, rows: Vec<String>) {
    editor.overlay = Some(Overlay {
        title: title.to_owned(),
        rows,
    });
    editor.set_mode(VimMode::Overlay);
}
