//! What the styles popups keep while open: port of `StylesListState` and
//! `StyleEditState` in `style_commands.py` (their `handle_key`s are in
//! `input::popup`, which runs the commands).

use crate::cmd::style::edit::{Field, StyleEdit};
use crate::command_line::CommandLineState;

/// The state of a popup that is more than a list of rows.
#[derive(Debug, Clone, PartialEq)]
pub enum PopupState {
    /// `:styles`: the rows are the style names; `rename` is the name
    /// being typed over the selected one.
    StylesList { rename: Option<CommandLineState> },
    /// The edit page pushed from the list: the rows are the field labels.
    StyleEdit(Box<EditPage>),
}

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

impl PopupState {
    /// The line being typed into, if any.
    pub fn entry(&self) -> Option<&CommandLineState> {
        match self {
            Self::StylesList { rename } => rename.as_ref(),
            Self::StyleEdit(page) => page.entry.as_ref().map(|(_, line)| line),
        }
    }

    pub const fn entry_mut(&mut self) -> Option<&mut CommandLineState> {
        match self {
            Self::StylesList { rename } => rename.as_mut(),
            Self::StyleEdit(page) => match &mut page.entry {
                Some((_, line)) => Some(line),
                None => None,
            },
        }
    }
}
