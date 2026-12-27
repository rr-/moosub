//! The style edit page's state: port of `StyleEditState` in
//! `style_commands.py` (its `handle_key` is in `input::popup::styles`,
//! which runs the commands). The popup it belongs to is
//! [`PopupState::StyleEdit`](crate::overlay::PopupState::StyleEdit).

use crate::cmd::style::edit::{Field, StyleEdit};
use crate::command_line::CommandLineState;

/// The style edit popup: a working copy, not the document's style, until
/// `w` commits it.
#[derive(Debug, Clone, PartialEq)]
pub struct EditPage {
    /// The style's place in the document.
    pub index: usize,
    pub edit: StyleEdit,
    /// The field whose text is being typed, and that text.
    pub entry: Option<(Field, CommandLineState)>,
}
