//! Port of `bubblesub2/overlay.py`: which popup is open and the state
//! of the ones that keep more than their rows. The selection, scrolling,
//! filtering and navigation every list popup shares is in
//! [`crate::list_popup`].
//!
//! Python's `OverlayKind` is [`PopupState`]'s variant here: the popups
//! that hold state (the styles list, a style's edit page, the metadata
//! editor, the conflicts list) are its variants, and an [`Overlay`]
//! without one is a plain list of rows (help, bindings, themes, actors,
//! lint), whose keys are the list's own. The popups' keys are in
//! `input::popup`, one handler per variant; closing a nested popup goes
//! back to its parent (`Overlay::parent`).

use crate::command_line::CommandLineState;
use crate::disk_sync::DiskSync;
use crate::editor::Overlay;
use crate::metadata_page::MetadataPage;
use crate::style_edit::EditPage;
use crate::undo::UndoHistory;

/// The state of a popup that is more than a list of rows: Python's
/// `OverlayState`s, by their `OverlayKind`.
#[derive(Debug, Clone, PartialEq)]
pub enum PopupState {
    /// `styles_list` (`:styles`): the rows are the style names; `rename`
    /// is the name being typed over the selected one.
    StylesList { rename: Option<CommandLineState> },
    /// `style_edit`, pushed from the list: the rows are the field labels.
    StyleEdit(Box<EditPage>),
    /// `metadata_edit` (`:metadata`): the rows are the field names.
    MetadataEdit(Box<MetadataPage>),
    /// `:conflicts`: the rows are the active document's conflicts with
    /// its file, which its [`DiskSync`] holds.
    Conflicts,
}

/// The conflicts popup's title.
pub fn conflicts_title(count: usize) -> String {
    format!("Conflicts with the file on disk ({count})")
}

/// The conflicts popup (`ConflictListState`) of a document's `sync`:
/// what the last merge of its file kept the document's side of.
pub fn conflicts_overlay(sync: &DiskSync, history: &UndoHistory) -> Overlay {
    let mut overlay = Overlay::new(
        conflicts_title(sync.conflict_count()),
        sync.conflict_rows(history),
    );
    overlay.popup = Some(PopupState::Conflicts);
    overlay
}

impl PopupState {
    /// The line being typed into, if any.
    pub fn entry(&self) -> Option<&CommandLineState> {
        match self {
            Self::StylesList { rename } => rename.as_ref(),
            Self::StyleEdit(page) => page.entry.as_ref().map(|(_, line)| line),
            Self::MetadataEdit(page) => page.line(),
            Self::Conflicts => None,
        }
    }

    pub const fn entry_mut(&mut self) -> Option<&mut CommandLineState> {
        match self {
            Self::StylesList { rename } => rename.as_mut(),
            Self::StyleEdit(page) => match &mut page.entry {
                Some((_, line)) => Some(line),
                None => None,
            },
            Self::MetadataEdit(page) => page.line_mut(),
            Self::Conflicts => None,
        }
    }
}
