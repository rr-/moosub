//! The keys of the popups that keep state ([`PopupState`]): each
//! variant's `handle_key` port is in its own submodule (`styles`,
//! `metadata`, `conflicts`, `languages`). They
//! take a key before the list's own filter and navigation, which they
//! use for the rows (the filter is not offered, as in Python). What is
//! shared here: the typed line's editing (`line_edit.handle_key`) and
//! the dispatch.

mod conflicts;
mod languages;
mod metadata;
mod styles;

use crate::command_line::CommandLineState;
use crate::input::{CommandResult, Input, is_char};
use crate::overlay::PopupState;

/// What a key did to a line being typed.
enum Entry {
    Commit,
    Cancel,
    Typing,
}

/// `<enter>` and `<esc>` end the line; the command line's editing keys
/// and typed characters edit it.
fn entry_key(line: &mut CommandLineState, key: &str) -> Entry {
    match key {
        "<enter>" => return Entry::Commit,
        "<esc>" => return Entry::Cancel,
        "<left>" | "<c-b>" => line.move_left(),
        "<right>" | "<c-f>" => line.move_right(),
        "<home>" | "<c-a>" => line.move_home(),
        "<end>" | "<c-e>" => line.move_end(),
        "<backspace>" | "<c-h>" => line.delete_backward(),
        "<delete>" | "<c-d>" => line.delete_forward(),
        "<a-b>" => line.move_word_left(),
        "<a-f>" => line.move_word_right(),
        "<c-w>" => line.delete_previous_word(),
        "<c-u>" => line.delete_to_start(),
        _ if is_char(key) => line.insert_text(key),
        _ => {}
    }
    Entry::Typing
}

impl Input<'_> {
    /// Takes `key` for the open popup, unless it has no state.
    pub(super) fn popup_key(&mut self, key: &str) -> Option<CommandResult> {
        let popup = self.core.editor.modal.overlay.as_mut()?.popup.as_mut()?;
        if let Some(line) = popup.entry_mut() {
            let commit = match entry_key(line, key) {
                Entry::Typing => return Some(Ok(())),
                Entry::Cancel => false,
                Entry::Commit => true,
            };
            let end: fn(&mut Self, bool) -> CommandResult = match popup {
                PopupState::StylesList { .. } => Self::end_rename,
                PopupState::StyleEdit(_) => Self::end_style_field,
                PopupState::MetadataEdit(_) => Self::end_metadata_line,
                PopupState::Conflicts | PopupState::Languages => {
                    unreachable!("the conflicts and languages lists take no text")
                }
            };
            return Some(end(self, commit));
        }
        let handle: fn(&mut Self, &str) -> CommandResult = match popup {
            PopupState::StylesList { .. } => Self::styles_list_key,
            PopupState::StyleEdit(_) => Self::style_page_key,
            PopupState::MetadataEdit(_) => Self::metadata_key,
            PopupState::Conflicts => Self::conflicts_key,
            PopupState::Languages => Self::languages_key,
        };
        Some(handle(self, key))
    }

    /// The open popup's state.
    fn popup_mut(&mut self) -> Option<&mut PopupState> {
        self.core.editor.modal.overlay.as_mut()?.popup.as_mut()
    }

    /// The selected row, kept in range.
    fn selected(&self) -> Option<usize> {
        let overlay = self.core.editor.modal.overlay.as_ref()?;
        let count = overlay.rows.len();
        (count > 0).then(|| overlay.list.selected_index.min(count - 1))
    }

    /// Replaces the open popup's rows with `rows`, selecting `select`
    /// (the current row when `None`), kept in range and in view.
    fn set_rows(&mut self, rows: Vec<String>, select: Option<usize>) {
        let scrolloff = usize::try_from(self.core.editor.settings.scrolloff).unwrap_or(0);
        let Some(overlay) = self.core.editor.modal.overlay.as_mut() else {
            return;
        };
        overlay.rows = rows;
        let count = overlay.rows.len();
        let at = select.unwrap_or(overlay.list.selected_index);
        overlay.list.selected_index = at.min(count.saturating_sub(1));
        overlay.list.scroll_to_selected(count, scrolloff);
    }
}
