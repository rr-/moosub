//! The state and keys every list-shaped popup shares: port of
//! `ListPopupState` in `bubblesub2/overlay.py`. Selection and scrolling,
//! vim-like navigation (count prefixes, `gg`/`G`, page up and down) and the
//! `/` filter.
//!
//! Differences from Python: the popups' rows are plain text, so there is
//! one state type, which [`Overlay`](crate::editor::Overlay) holds. Keys
//! never allocate, and the filter matches without lower-casing the rows
//! (`visible` is an iterator, not a list).

/// A popup's selection, scroll position, filter and half-typed count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListPopup {
    pub selected_index: usize,
    pub viewport_offset: usize,
    /// How many rows the frontend shows, fed back each time it draws.
    pub visible_rows: usize,
    /// `/` narrows the rows to those containing this, in any case.
    pub filter_text: String,
    /// Whether the filter is being typed.
    pub filtering: bool,
    pending_count: Option<usize>,
    pending_g: bool,
}

impl Default for ListPopup {
    fn default() -> Self {
        Self::default_const()
    }
}

impl ListPopup {
    /// [`Default`], usable in a `const fn`.
    pub const fn default_const() -> Self {
        Self {
            selected_index: 0,
            viewport_offset: 0,
            visible_rows: 10,
            filter_text: String::new(),
            filtering: false,
            pending_count: None,
            pending_g: false,
        }
    }
}

/// Whether `row` contains `needle` (already lower case), ignoring case.
/// Allocates nothing.
fn contains_folded(row: &str, needle: &str) -> bool {
    row.char_indices().any(|(start, _)| {
        let mut folded = row[start..].chars().flat_map(char::to_lowercase);
        needle
            .chars()
            .all(|expected| folded.next() == Some(expected))
    })
}

impl ListPopup {
    /// `/` starts a filter, typed keys narrow it, `<enter>` keeps it, `<esc>`
    /// clears it (a second `<esc>` is the popup's own). Whether `key` was
    /// taken.
    pub fn handle_filter_key(&mut self, key: &str) -> bool {
        if self.filtering {
            match key {
                "<enter>" => self.filtering = false,
                "<esc>" => self.clear_filter(false),
                "<backspace>" => {
                    if self.filter_text.is_empty() {
                        self.filtering = false;
                    } else {
                        self.filter_text.pop();
                        self.reset_view();
                    }
                }
                _ if key.chars().nth(1).is_none() && !key.is_empty() => {
                    self.filter_text.push_str(key);
                    self.reset_view();
                }
                // arrows and the like still move
                _ => return false,
            }
            return true;
        }
        if key == "/" {
            self.clear_filter(true);
            return true;
        }
        if key == "<esc>" && !self.filter_text.is_empty() {
            self.clear_filter(false);
            return true;
        }
        false
    }

    fn clear_filter(&mut self, filtering: bool) {
        self.filter_text.clear();
        self.filtering = filtering;
        self.reset_view();
    }

    const fn reset_view(&mut self) {
        self.selected_index = 0;
        self.viewport_offset = 0;
    }

    /// The indices of the rows the filter lets through, in order.
    pub fn visible<'a>(&'a self, rows: &'a [String]) -> impl Iterator<Item = usize> + 'a {
        // the needle is lower-cased once per call; the rows never are
        let needle = self.filter_text.to_lowercase();
        rows.iter()
            .enumerate()
            .filter(move |(_, row)| needle.is_empty() || contains_folded(row, &needle))
            .map(|(index, _)| index)
    }

    /// How many rows the filter lets through.
    pub fn visible_count(&self, rows: &[String]) -> usize {
        if self.filter_text.is_empty() {
            rows.len()
        } else {
            self.visible(rows).count()
        }
    }

    /// The index in `rows` of the selected (filtered) row, if any.
    pub fn selected_row(&self, rows: &[String]) -> Option<usize> {
        let count = self.visible_count(rows);
        let at = self.selected_index.min(count.checked_sub(1)?);
        self.visible(rows).nth(at)
    }

    /// `title` with the filter shown after it, while there is one.
    pub fn filter_title(&self, title: &str) -> String {
        if self.filtering || !self.filter_text.is_empty() {
            format!("{title}  /{}", self.filter_text)
        } else {
            title.to_owned()
        }
    }

    /// Moves the selection by `delta` rows, within `0..row_count`.
    pub fn move_selection(&mut self, delta: isize, row_count: usize) {
        let moved = self.selected_index.saturating_add_signed(delta);
        self.move_to(moved, row_count);
    }

    pub fn move_to(&mut self, index: usize, row_count: usize) {
        self.selected_index = index.min(row_count.saturating_sub(1));
    }

    /// Keeps `viewport_offset` following `selected_index`, with
    /// `scrolloff` rows of margin kept visible when the list is long
    /// enough (the grid's own rule, `viewport_sync`'s `sync`).
    pub fn scroll_to_selected(&mut self, row_count: usize, scrolloff: usize) {
        let visible = self.visible_rows;
        if visible == 0 {
            return;
        }
        let margin = scrolloff.min((visible - 1) / 2);
        if self.selected_index + margin >= self.viewport_offset + visible {
            self.viewport_offset = self.selected_index + margin + 1 - visible;
        }
        if self.selected_index < self.viewport_offset + margin {
            self.viewport_offset = self.selected_index.saturating_sub(margin);
        }
        self.viewport_offset = self.viewport_offset.min(row_count.saturating_sub(visible));
    }

    /// The typed count, `None` when there was none (a bare `G` is the
    /// last row, `5G` the fifth). Clears it either way.
    fn take_count(&mut self) -> Option<usize> {
        self.pending_count.take()
    }

    /// The typed count, or 1: for a popup's own `+` and `-` keys.
    pub fn take_pending_count(&mut self) -> usize {
        self.take_count().unwrap_or(1)
    }

    /// Whether `key` was navigation (a count digit, `j`, `k`, `gg`, `G`,
    /// the page keys). A key it does not know leaves a typed count alone,
    /// for the popup's own action keys.
    pub fn handle_navigation_key(&mut self, key: &str, row_count: usize) -> bool {
        if let [digit @ b'0'..=b'9'] = key.as_bytes()
            && (*digit != b'0' || self.pending_count.is_some())
        {
            let count = self.pending_count.unwrap_or(0);
            self.pending_count = Some(
                count
                    .saturating_mul(10)
                    .saturating_add(usize::from(digit - b'0')),
            );
            return true;
        }
        let had_pending_g = std::mem::take(&mut self.pending_g);
        if key == "g" {
            if had_pending_g {
                let count = self.take_count();
                self.move_to(count.map_or(0, |count| count.saturating_sub(1)), row_count);
            } else {
                self.pending_g = true;
            }
            return true;
        }
        if !matches!(
            key,
            "j" | "<down>" | "k" | "<up>" | "G" | "<pagedown>" | "<pageup>"
        ) {
            // a bare "g" followed by an unrelated key is a no-op
            return had_pending_g;
        }
        let count = self.take_count();
        let step = count.unwrap_or(1);
        let page = step.saturating_mul(self.visible_rows.max(1));
        match key {
            "j" | "<down>" => self.move_to(self.selected_index.saturating_add(step), row_count),
            "k" | "<up>" => self.move_to(self.selected_index.saturating_sub(step), row_count),
            "G" => self.move_to(
                count.map_or(row_count.saturating_sub(1), |count| count.saturating_sub(1)),
                row_count,
            ),
            "<pagedown>" => self.move_to(self.selected_index.saturating_add(page), row_count),
            _ => self.move_to(self.selected_index.saturating_sub(page), row_count),
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(popup: &mut ListPopup, keys: &str, rows: usize) {
        for key in keys.chars() {
            popup.handle_navigation_key(key.encode_utf8(&mut [0; 4]), rows);
        }
    }

    fn rows(rows: &[&str]) -> Vec<String> {
        rows.iter().map(|row| (*row).to_owned()).collect()
    }

    #[test]
    fn j_and_k_move_by_one() {
        let mut popup = ListPopup::default();
        assert!(popup.handle_navigation_key("j", 10));
        assert!(popup.handle_navigation_key("j", 10));
        assert_eq!(popup.selected_index, 2);
        assert!(popup.handle_navigation_key("k", 10));
        assert_eq!(popup.selected_index, 1);
    }

    #[test]
    fn a_count_prefix_moves_by_that_many_once() {
        let mut popup = ListPopup::default();
        keys(&mut popup, "9j", 20);
        assert_eq!(popup.selected_index, 9);
        keys(&mut popup, "j", 20);
        assert_eq!(popup.selected_index, 10, "the count was used up");
    }

    #[test]
    fn gg_and_g_go_to_the_ends_and_counts_to_rows() {
        let mut popup = ListPopup {
            selected_index: 5,
            ..ListPopup::default()
        };
        assert!(popup.handle_navigation_key("g", 10));
        assert_eq!(popup.selected_index, 5, "one g does nothing yet");
        assert!(popup.handle_navigation_key("g", 10));
        assert_eq!(popup.selected_index, 0);
        keys(&mut popup, "G", 10);
        assert_eq!(popup.selected_index, 9);
        for (typed, row) in [("5G", 4), ("5gg", 4), ("gg", 0)] {
            keys(&mut popup, typed, 20);
            assert_eq!(popup.selected_index, row, "{typed}");
        }
    }

    #[test]
    fn the_page_keys_move_by_the_visible_rows() {
        let mut popup = ListPopup {
            visible_rows: 4,
            ..ListPopup::default()
        };
        assert!(popup.handle_navigation_key("<pagedown>", 20));
        assert_eq!(popup.selected_index, 4);
        assert!(popup.handle_navigation_key("<pageup>", 20));
        assert_eq!(popup.selected_index, 0);
    }

    #[test]
    fn an_unknown_key_is_not_navigation_and_keeps_the_count() {
        let mut popup = ListPopup::default();
        keys(&mut popup, "3", 10);
        assert!(!popup.handle_navigation_key("a", 10));
        assert_eq!(popup.take_pending_count(), 3);
        assert_eq!(popup.take_pending_count(), 1);
        keys(&mut popup, "g", 10);
        assert!(popup.handle_navigation_key("a", 10), "g then a is a no-op");
        assert!(!popup.handle_navigation_key("a", 10));
    }

    #[test]
    fn a_selection_stays_inside_an_empty_or_short_list() {
        let mut popup = ListPopup::default();
        keys(&mut popup, "5j", 0);
        assert_eq!(popup.selected_index, 0);
        keys(&mut popup, "9j", 3);
        assert_eq!(popup.selected_index, 2);
    }

    #[test]
    fn the_filter_narrows_the_rows_and_escape_clears_it() {
        let rows = rows(&["Alpha", "beta", "GAMMA", "alphabet"]);
        let mut popup = ListPopup {
            selected_index: 2,
            ..ListPopup::default()
        };
        assert!(popup.handle_filter_key("/"));
        assert!(popup.filtering);
        for key in ["A", "l"] {
            assert!(popup.handle_filter_key(key));
        }
        assert_eq!(popup.visible(&rows).collect::<Vec<_>>(), [0, 3]);
        assert_eq!(popup.selected_index, 0, "typing resets the view");
        assert!(!popup.handle_filter_key("<down>"), "arrows still move");
        assert!(popup.handle_filter_key("<enter>"));
        assert!(!popup.filtering);
        assert_eq!(popup.selected_row(&rows), Some(0));
        assert_eq!(popup.filter_title("Styles"), "Styles  /Al");
        popup.selected_index = 7;
        assert_eq!(popup.selected_row(&rows), Some(3), "clamped");
        assert!(popup.handle_filter_key("<esc>"));
        assert!(popup.filter_text.is_empty());
        assert!(
            !popup.handle_filter_key("<esc>"),
            "the second one is the popup's"
        );
        assert_eq!(popup.filter_title("Styles"), "Styles");
    }

    #[test]
    fn backspace_trims_the_filter_then_leaves_typing() {
        let mut popup = ListPopup::default();
        popup.handle_filter_key("/");
        popup.handle_filter_key("a");
        popup.handle_filter_key("<backspace>");
        assert!(popup.filtering && popup.filter_text.is_empty());
        popup.handle_filter_key("<backspace>");
        assert!(!popup.filtering);
        popup.handle_filter_key("/");
        popup.handle_filter_key("x");
        popup.handle_filter_key("<esc>");
        assert!(!popup.filtering && popup.filter_text.is_empty());
    }

    #[test]
    fn nothing_matching_selects_nothing() {
        let rows = rows(&["a", "b"]);
        let mut popup = ListPopup::default();
        popup.handle_filter_key("/");
        popup.handle_filter_key("z");
        assert_eq!(popup.selected_row(&rows), None);
        assert_eq!(popup.visible_count(&rows), 0);
    }

    #[test]
    fn folding_ignores_case_beyond_ascii() {
        assert!(contains_folded("Zażółć", "żółć"));
        assert!(contains_folded("ŁÓDŹ", "łódź"));
        assert!(!contains_folded("ab", "abc"));
    }

    #[test]
    fn scrolling_keeps_the_selection_and_its_margin_in_view() {
        let mut popup = ListPopup {
            visible_rows: 5,
            selected_index: 9,
            ..ListPopup::default()
        };
        popup.scroll_to_selected(20, 0);
        assert_eq!(popup.viewport_offset, 5);
        popup.selected_index = 12;
        popup.scroll_to_selected(20, 2);
        assert_eq!(popup.viewport_offset, 10, "two rows of margin below");
        popup.selected_index = 3;
        popup.scroll_to_selected(20, 2);
        assert_eq!(popup.viewport_offset, 1, "and above");
        popup.selected_index = 19;
        popup.scroll_to_selected(20, 2);
        assert_eq!(popup.viewport_offset, 15, "no margin past the end");
        popup.selected_index = 0;
        popup.scroll_to_selected(20, 2);
        assert_eq!(popup.viewport_offset, 0);
    }
}
