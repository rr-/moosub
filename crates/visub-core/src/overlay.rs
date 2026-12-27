//! Port of `bubblesub2/overlay.py`: which popup is open, the state of
//! the ones that keep more than their rows, and the selection,
//! scrolling, filtering and vim-like navigation every popup that is a
//! list of rows shares.
//!
//! Python's `OverlayKind` is [`PopupState`]'s variant here: the popups
//! that hold state (the styles list, a style's edit page, the metadata
//! editor) are its variants, and an [`Overlay`](crate::editor::Overlay)
//! without one is a plain list of rows (help, bindings, themes, actors,
//! lint, conflicts), whose keys are the list's own. The popups' keys are in
//! `input::popup`, one handler per variant; closing a nested popup goes
//! back to its parent (`Overlay::parent`).

use crate::cmd::metadata::MetadataPage;
use crate::cmd::style_popup::EditPage;
use crate::command_line::CommandLineState;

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
}

impl PopupState {
    /// The line being typed into, if any.
    pub fn entry(&self) -> Option<&CommandLineState> {
        match self {
            Self::StylesList { rename } => rename.as_ref(),
            Self::StyleEdit(page) => page.entry.as_ref().map(|(_, line)| line),
            Self::MetadataEdit(page) => page.line(),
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
        }
    }
}

/// Scroll, selection and navigation for a popup that is a vertical list
/// of rows, possibly too tall for its viewport.
///
/// [`handle_navigation_key`](Self::handle_navigation_key) gives every such
/// popup the main editor's feel (count prefixes, `gg`/`G`, page up and
/// down) without the command registry and keymap: popups call it from
/// their own key handling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListPopupState {
    pub selected_index: usize,
    pub viewport_offset: usize,
    /// Rows that fit, fed back by whichever frontend renders the popup
    /// (only it knows), each frame.
    pub visible_rows: usize,
    /// Columns that fit, fed back the same way, for wrapping row text;
    /// 0 until a frontend has rendered a frame.
    pub visible_width: usize,
    /// `/` narrows the rows to those containing this, in any case.
    pub filter_text: String,
    /// The filter is being typed.
    pub filtering: bool,
    pending_count: Option<usize>,
    pending_g: bool,
}

impl Default for ListPopupState {
    fn default() -> Self {
        Self {
            selected_index: 0,
            viewport_offset: 0,
            visible_rows: 10,
            visible_width: 0,
            filter_text: String::new(),
            filtering: false,
            pending_count: None,
            pending_g: false,
        }
    }
}

fn contains_folded(haystack: &str, needle: &[char]) -> bool {
    if needle.is_empty() {
        return true;
    }
    let folded: Vec<char> = haystack.chars().flat_map(char::to_lowercase).collect();
    folded.windows(needle.len()).any(|window| window == needle)
}

impl ListPopupState {
    /// `/` starts a filter, typed keys narrow it, `<enter>` keeps it,
    /// `<esc>` clears it (a second `<esc>` is the popup's own). True if
    /// `key` was consumed.
    pub fn handle_filter_key(&mut self, key: &str) -> bool {
        if self.filtering {
            match key {
                "<enter>" => self.filtering = false,
                "<esc>" => {
                    self.filtering = false;
                    self.set_filter_text(String::clear);
                }
                "<backspace>" if self.filter_text.is_empty() => self.filtering = false,
                "<backspace>" => self.set_filter_text(|text| {
                    text.pop();
                }),
                _ if key.chars().count() == 1 => {
                    self.set_filter_text(|text| text.push_str(key));
                }
                // arrows and the like still move
                _ => return false,
            }
            return true;
        }
        if key == "/" {
            self.filtering = true;
            self.set_filter_text(String::clear);
            return true;
        }
        if key == "<esc>" && !self.filter_text.is_empty() {
            self.set_filter_text(String::clear);
            return true;
        }
        false
    }

    fn set_filter_text(&mut self, change: impl FnOnce(&mut String)) {
        change(&mut self.filter_text);
        self.selected_index = 0;
        self.viewport_offset = 0;
    }

    /// The indices of the rows the filter lets through, in order.
    pub fn visible_indices<S: AsRef<str>>(&self, rows: &[S]) -> Vec<usize> {
        let needle: Vec<char> = self
            .filter_text
            .chars()
            .flat_map(char::to_lowercase)
            .collect();
        rows.iter()
            .enumerate()
            .filter(|(_, row)| contains_folded(row.as_ref(), &needle))
            .map(|(index, _)| index)
            .collect()
    }

    /// The index in `rows` of the selected (filtered) row, if any.
    pub fn selected_row<S: AsRef<str>>(&self, rows: &[S]) -> Option<usize> {
        let visible = self.visible_indices(rows);
        visible
            .get(self.selected_index.min(visible.len().checked_sub(1)?))
            .copied()
    }

    /// `title` with the filter shown after it, while there is one.
    pub fn filter_title(&self, title: &str) -> String {
        if self.filtering || !self.filter_text.is_empty() {
            format!("{title}  /{}", self.filter_text)
        } else {
            title.to_owned()
        }
    }

    pub fn move_selection(&mut self, delta: isize, row_count: usize) {
        let target = self.selected_index.saturating_add_signed(delta);
        self.move_to(target, row_count);
    }

    pub fn move_to(&mut self, index: usize, row_count: usize) {
        self.selected_index = index.min(row_count.saturating_sub(1));
    }

    /// Keeps the viewport following the selection with `scrolloff` rows
    /// of margin above and below it where the list has the slack, the
    /// grid's own formula; `row_count` clamps it at the list's ends (0
    /// for no clamping at the bottom).
    pub fn scroll_to_selected(&mut self, visible_rows: usize, row_count: usize, scrolloff: usize) {
        if visible_rows == 0 {
            return;
        }
        let margin = scrolloff.min((visible_rows - 1) / 2);
        if self.selected_index + margin >= self.viewport_offset + visible_rows {
            self.viewport_offset = self.selected_index + margin + 1 - visible_rows;
        }
        if self.selected_index < self.viewport_offset + margin {
            self.viewport_offset = self.selected_index.saturating_sub(margin);
        }
        let max_offset = row_count.saturating_sub(visible_rows);
        self.viewport_offset = self.viewport_offset.min(max_offset);
    }

    /// The pending count, if one was typed, cleared either way: a bare `G`
    /// (no count) differs from `1G`.
    fn take_count(&mut self) -> Option<usize> {
        self.pending_count.take()
    }

    /// The pending count, 1 without one, for a popup's own repeatable
    /// keys (`+`/`-`).
    pub fn take_pending_count(&mut self) -> usize {
        self.take_count().unwrap_or(1)
    }

    /// True if `key` was navigation (a count digit, `j`/`k`/`gg`/`G`, page
    /// up or down), false if it is the popup's own. An unhandled key
    /// leaves the pending count alone, for `take_pending_count`.
    pub fn handle_navigation_key(&mut self, key: &str, row_count: usize) -> bool {
        if let Some(digit) = key.parse::<u8>().ok().filter(|_| key.len() == 1)
            && (digit != 0 || self.pending_count.is_some())
        {
            let count = self.pending_count.unwrap_or(0);
            self.pending_count = Some(count.saturating_mul(10).saturating_add(digit.into()));
            return true;
        }
        let had_pending_g = std::mem::take(&mut self.pending_g);
        if key == "g" {
            if had_pending_g {
                let row = self.take_count().map_or(0, |count| count.saturating_sub(1));
                self.move_to(row, row_count);
            } else {
                self.pending_g = true;
            }
            return true;
        }
        let page = isize::try_from(self.visible_rows.max(1)).unwrap_or(isize::MAX);
        let count = match key {
            "j" | "<down>" | "k" | "<up>" | "G" | "<pagedown>" | "<pageup>" => self.take_count(),
            // a bare "g" then some other key does nothing
            _ => return had_pending_g,
        };
        let step = isize::try_from(count.unwrap_or(1)).unwrap_or(isize::MAX);
        match key {
            "j" | "<down>" => self.move_selection(step, row_count),
            "k" | "<up>" => self.move_selection(-step, row_count),
            "G" => self.move_to(
                count.map_or(row_count.saturating_sub(1), |count| count.saturating_sub(1)),
                row_count,
            ),
            "<pagedown>" => self.move_selection(step.saturating_mul(page), row_count),
            _ => self.move_selection(-step.saturating_mul(page), row_count),
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(state: &mut ListPopupState, keys: &[&str], row_count: usize) {
        for key in keys {
            assert!(state.handle_navigation_key(key, row_count), "{key}");
        }
    }

    #[test]
    fn plain_j_k_move_by_one() {
        let mut state = ListPopupState::default();
        keys(&mut state, &["j"], 10);
        assert_eq!(state.selected_index, 1);
        keys(&mut state, &["j", "k", "k"], 10);
        assert_eq!(state.selected_index, 0);
    }

    #[test]
    fn a_count_prefix_moves_by_that_many_once() {
        let mut state = ListPopupState::default();
        keys(&mut state, &["9", "j"], 20);
        assert_eq!(state.selected_index, 9);
        keys(&mut state, &["j"], 20);
        assert_eq!(state.selected_index, 10, "the count is consumed");
        keys(&mut state, &["1", "2", "j"], 20);
        assert_eq!(state.selected_index, 19, "clamped to the last row");
    }

    #[test]
    fn gg_goes_to_the_first_row_and_g_to_the_last() {
        let mut state = ListPopupState::default();
        keys(&mut state, &["G"], 10);
        assert_eq!(state.selected_index, 9);
        keys(&mut state, &["g", "g"], 10);
        assert_eq!(state.selected_index, 0);
    }

    #[test]
    fn a_count_before_g_or_gg_goes_to_that_row() {
        for sequence in [&["5", "G"][..], &["5", "g", "g"]] {
            let mut state = ListPopupState::default();
            keys(&mut state, sequence, 10);
            assert_eq!(state.selected_index, 4, "{sequence:?}");
        }
    }

    #[test]
    fn page_keys_move_by_the_visible_rows() {
        let mut state = ListPopupState {
            visible_rows: 4,
            ..ListPopupState::default()
        };
        keys(&mut state, &["<pagedown>"], 20);
        assert_eq!(state.selected_index, 4);
        keys(&mut state, &["2", "<pagedown>", "<pageup>"], 20);
        assert_eq!(state.selected_index, 8);
    }

    #[test]
    fn other_keys_are_left_with_their_count() {
        let mut state = ListPopupState::default();
        assert!(state.handle_navigation_key("3", 10));
        assert!(!state.handle_navigation_key("a", 10));
        assert_eq!(state.take_pending_count(), 3);
        assert_eq!(state.take_pending_count(), 1);
        assert!(!state.handle_navigation_key("0", 10), "0 alone is no count");
        assert!(state.handle_navigation_key("g", 10));
        assert!(
            state.handle_navigation_key("a", 10),
            "g then a does nothing"
        );
    }

    #[test]
    fn the_filter_narrows_the_rows_in_any_case() {
        let rows = ["Default", "Signs", "sign top"];
        let mut state = ListPopupState::default();
        for key in ["/", "S", "I"] {
            assert!(state.handle_filter_key(key));
        }
        assert_eq!(state.visible_indices(&rows), [1, 2]);
        assert_eq!(state.filter_title("Styles"), "Styles  /SI");
        assert!(!state.handle_filter_key("<down>"), "arrows still move");
        assert!(state.handle_filter_key("<enter>"));
        state.selected_index = 5;
        assert_eq!(state.selected_row(&rows), Some(2));
        assert!(state.handle_filter_key("<esc>"));
        assert_eq!(state.filter_title("Styles"), "Styles");
        assert_eq!(state.visible_indices(&rows), [0, 1, 2]);
        assert!(!state.handle_filter_key("<esc>"), "the popup's own");
    }

    #[test]
    fn backspace_shortens_the_filter_then_stops_it() {
        let mut state = ListPopupState::default();
        for key in ["/", "a", "<backspace>", "<backspace>"] {
            assert!(state.handle_filter_key(key));
        }
        assert!(!state.filtering);
        assert!(state.filter_text.is_empty());
    }

    #[test]
    fn the_viewport_keeps_a_margin_around_the_selection() {
        let mut state = ListPopupState {
            selected_index: 7,
            ..ListPopupState::default()
        };
        state.scroll_to_selected(5, 20, 1);
        assert_eq!(state.viewport_offset, 4);
        state.selected_index = 4;
        state.scroll_to_selected(5, 20, 1);
        assert_eq!(state.viewport_offset, 3);
        state.selected_index = 19;
        state.scroll_to_selected(5, 20, 1);
        assert_eq!(state.viewport_offset, 15, "clamped at the bottom");
        assert_eq!(ListPopupState::default().selected_row(&[] as &[&str]), None);
    }
}
