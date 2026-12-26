//! Port of `bubblesub2/clipboard.py`: the single unnamed yank register,
//! which the field editor's yanks, deletes and pastes share.
//!
//! Differences from Python: only the text half is ported. The subtitle
//! lines a grid yank keeps (`lines`, `set_lines`) and the `changed` hook
//! come with the grid's `sub_yank` and `sub_paste`.

/// What was last yanked or deleted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Clipboard {
    text: String,
    linewise: bool,
}

impl Clipboard {
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether it holds whole lines (vim's `yy`, `dd`), which a paste
    /// puts on lines of their own rather than at the cursor.
    pub const fn linewise(&self) -> bool {
        self.linewise
    }

    /// Holds `text` from now on, reusing the old text's storage.
    pub fn set_text(&mut self, text: &str, linewise: bool) {
        self.text.clear();
        self.text.push_str(text);
        self.linewise = linewise;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_text_replaces_the_text_and_the_linewise_mark() {
        let mut clipboard = Clipboard::default();
        clipboard.set_text("a\n", true);
        assert_eq!((clipboard.text(), clipboard.linewise()), ("a\n", true));
        clipboard.set_text("b", false);
        assert_eq!((clipboard.text(), clipboard.linewise()), ("b", false));
    }
}
