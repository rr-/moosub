//! Which popup is open and the state of the ones that keep more than their
//! rows. The selection, scrolling, filtering and navigation every list
//! popup shares is in [`crate::list_popup`].
//!
//! Python's `OverlayKind` is [`PopupState`]'s variant here: the popups
//! that hold state (the styles list, a style's edit page, the metadata
//! editor, the conflicts list, the languages list) are its variants, and an [`Overlay`]
//! without one is a plain list of rows (help, bindings, themes, actors,
//! lint), whose keys are the list's own. The popups' keys are in
//! `input::popup`, one handler per variant; closing a nested popup goes
//! back to its parent (`Overlay::parent`).

use crate::command_line::CommandLineState;
use crate::disk_sync::DiskSync;
use crate::document::Document;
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
    /// `:languages`: the rows are the document's languages, in its order,
    /// the one edited and the side column marked.
    Languages,
}

/// The languages popup's rows: each code of `document`, in its order,
/// with the one edited and the one in the side column marked.
pub fn language_rows(document: &Document) -> Vec<String> {
    let (editing, side) = document
        .view
        .as_deref()
        .map_or(("", ""), |view| (view.0.as_str(), view.1.as_str()));
    document
        .languages
        .iter()
        .map(|code| match code.as_str() {
            code if code == editing => format!("{code}  (edited)"),
            code if code == side => format!("{code}  (side column)"),
            code => code.to_owned(),
        })
        .collect()
}

/// The languages popup (`:languages`) of `document`.
pub fn languages_overlay(document: &Document) -> Overlay {
    let mut overlay = Overlay::new("Languages".to_owned(), language_rows(document));
    overlay.popup = Some(PopupState::Languages);
    overlay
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
    /// The keys line a plain list popup shows for it, when its keys are
    /// not the list's own.
    pub const fn hint(&self) -> Option<&'static str> {
        match self {
            Self::Languages => Some("j/k:move  J/K:reorder  d:remove  enter:edit  esc:close"),
            _ => None,
        }
    }

    /// The line being typed into, if any.
    pub fn entry(&self) -> Option<&CommandLineState> {
        match self {
            Self::StylesList { rename } => rename.as_ref(),
            Self::StyleEdit(page) => page.entry.as_ref().map(|(_, line)| line),
            Self::MetadataEdit(page) => page.line(),
            Self::Conflicts | Self::Languages => None,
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
            Self::Conflicts | Self::Languages => None,
        }
    }
}
