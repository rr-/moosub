//! Port of `bubblesub2/clipboard.py`: the single unnamed yank register,
//! which the field editor's yanks, deletes and pastes share.
//!
//! Differences from Python: no `changed` hook; the frontends that keep
//! the OS clipboard in step compare the text instead.

use std::sync::Arc;

use crate::document::SubtitleLine;

/// What was last yanked or deleted.
#[derive(Debug, Clone, Default)]
pub struct Clipboard {
    text: String,
    /// The whole subtitles a grid yank took, timing and all; `None` after
    /// a text yank, which is how `sub_paste` tells there is nothing
    /// subtitle-shaped to paste. Shared with the document, as lines never
    /// change in place (see `SubsNamespace`), so a yank copies no text.
    lines: Option<Vec<Arc<SubtitleLine>>>,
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

    /// The subtitles yanked whole, if the last yank was of subtitles.
    pub fn lines(&self) -> Option<&[Arc<SubtitleLine>]> {
        self.lines.as_deref()
    }

    /// Holds `text` from now on, reusing the old text's storage.
    pub fn set_text(&mut self, text: &str, linewise: bool) {
        self.text.clear();
        self.text.push_str(text);
        self.lines = None;
        self.linewise = linewise;
    }

    /// Holds copies of `lines` from now on, and their texts a row each as
    /// the text.
    pub fn set_lines<'a>(&mut self, lines: impl IntoIterator<Item = &'a Arc<SubtitleLine>>) {
        let kept = self.lines.get_or_insert_with(Vec::new);
        kept.clear();
        kept.extend(lines.into_iter().map(Arc::clone));
        self.text.clear();
        for (at, line) in kept.iter().enumerate() {
            if at > 0 {
                self.text.push('\n');
            }
            self.text.push_str(&line.text);
        }
        self.linewise = true;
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

    #[test]
    fn set_lines_keeps_whole_subtitles_until_a_text_yank() {
        let mut clipboard = Clipboard::default();
        let lines = ["a", "b"].map(|text| Arc::new(SubtitleLine::with_text(text)));
        clipboard.set_lines(&lines);
        assert_eq!((clipboard.text(), clipboard.linewise()), ("a\nb", true));
        assert_eq!(clipboard.lines(), Some(&lines[..]));
        clipboard.set_text("c", false);
        assert_eq!(clipboard.lines(), None);
    }
}
