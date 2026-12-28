//! The editor's yank register and the OS clipboard, kept in step both ways.
//!
//! Push: a yank in the editor is written to the OS clipboard. Pull: text
//! copied in another program becomes the register's, so it pastes in the
//! editor. `last` (what the two last agreed on) keeps either direction
//! from echoing back as a change of the other.
//!
//! Differences from Python: Qt signalled both changes. The register has
//! no change hook and the OS clipboard no change event under egui, so
//! the app pushes after each turn whose keys or commands may have
//! yanked (comparing the register with `last`, no copy unless it moved)
//! and pulls when the window gets the focus back, which is when text
//! copied elsewhere can arrive. A pulled text is not linewise.

use std::fmt;

use eframe::egui::Context;
use moosub_core::registers::Registers;

/// The OS side.
pub(crate) trait OsClipboard {
    fn get_text(&mut self) -> Option<String>;
    fn set_text(&mut self, text: &str);
}

/// Keeps a [`Registers`]'s unnamed register and the OS clipboard in step.
#[derive(Debug)]
pub(crate) struct ClipboardSync<O> {
    os: O,
    last: String,
}

impl<O: OsClipboard> ClipboardSync<O> {
    pub(crate) const fn new(os: O) -> Self {
        Self {
            os,
            last: String::new(),
        }
    }

    /// Writes the register to the OS clipboard if it changed since the
    /// two last agreed.
    pub(crate) fn push(&mut self, clipboard: &Registers) {
        let text = clipboard.unnamed().text();
        if text == self.last {
            return;
        }
        text.clone_into(&mut self.last);
        self.os.set_text(text);
    }

    /// Takes text copied elsewhere into the register.
    pub(crate) fn pull(&mut self, clipboard: &mut Registers) {
        let Some(text) = self.os.get_text() else {
            return;
        };
        if text == clipboard.unnamed().text() {
            return;
        }
        clipboard.set_unnamed(&text, false);
        self.last = text;
    }
}

/// The real OS clipboard: written through egui (which knows the
/// window's display server), read with arboard, as egui has no read.
pub(crate) struct SystemClipboard {
    ctx: Context,
    reader: Option<arboard::Clipboard>,
}

impl fmt::Debug for SystemClipboard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SystemClipboard")
            .field("ctx", &self.ctx)
            .field("readable", &self.reader.is_some())
            .finish_non_exhaustive()
    }
}

impl SystemClipboard {
    pub(crate) fn new(ctx: Context) -> Self {
        let reader = arboard::Clipboard::new()
            .inspect_err(|error| log::warn!("cannot read the clipboard: {error}"))
            .ok();
        Self { ctx, reader }
    }
}

impl OsClipboard for SystemClipboard {
    fn get_text(&mut self) -> Option<String> {
        self.reader.as_mut()?.get_text().ok()
    }

    fn set_text(&mut self, text: &str) {
        self.ctx.copy_text(text.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default)]
    struct FakeOs {
        text: Option<String>,
        writes: Vec<String>,
    }

    impl OsClipboard for FakeOs {
        fn get_text(&mut self) -> Option<String> {
            self.text.clone()
        }

        fn set_text(&mut self, text: &str) {
            self.text = Some(text.to_owned());
            self.writes.push(text.to_owned());
        }
    }

    #[test]
    fn a_yank_is_pushed_once() {
        let mut sync = ClipboardSync::new(FakeOs::default());
        let mut clipboard = Registers::default();
        clipboard.set_unnamed("yanked", false);
        sync.push(&clipboard);
        sync.push(&clipboard);
        assert_eq!(sync.os.writes, ["yanked"]);
    }

    #[test]
    fn text_copied_elsewhere_is_pulled_and_not_pushed_back() {
        let mut sync = ClipboardSync::new(FakeOs {
            text: Some("from firefox".into()),
            ..FakeOs::default()
        });
        let mut clipboard = Registers::default();
        clipboard.set_unnamed("old", true);
        sync.pull(&mut clipboard);
        assert_eq!(clipboard.unnamed().text(), "from firefox");
        assert!(!clipboard.unnamed().linewise());
        sync.push(&clipboard);
        assert!(sync.os.writes.is_empty());
    }

    #[test]
    fn pulling_the_same_text_keeps_the_register_as_it_is() {
        let mut sync = ClipboardSync::new(FakeOs {
            text: Some("line".into()),
            ..FakeOs::default()
        });
        let mut clipboard = Registers::default();
        clipboard.set_unnamed("line", true);
        sync.pull(&mut clipboard);
        assert!(clipboard.unnamed().linewise());
    }

    #[test]
    fn an_unreadable_os_clipboard_changes_nothing() {
        let mut sync = ClipboardSync::new(FakeOs::default());
        let mut clipboard = Registers::default();
        clipboard.set_unnamed("kept", false);
        sync.pull(&mut clipboard);
        assert_eq!(clipboard.unnamed().text(), "kept");
    }
}
