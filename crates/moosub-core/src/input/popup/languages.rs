//! The languages popup's keys (`:languages`). Every change goes through
//! `:language` (`--order`, `-d`, a code), so it is one undo step and
//! says what it did, as typing the command would.

use crate::input::{CommandResult, Input};
use crate::overlay::language_rows;

impl Input<'_> {
    /// The active document's languages, in its order.
    fn languages(&self) -> Vec<String> {
        self.core
            .documents
            .active()
            .map_or_else(Vec::new, |open| open.document.languages.clone())
    }

    fn reload_languages(&mut self, select: Option<usize>) {
        let rows = self
            .core
            .documents
            .active()
            .map_or_else(Vec::new, |open| language_rows(&open.document));
        self.set_rows(rows, select);
    }

    pub(super) fn languages_key(&mut self, key: &str) -> CommandResult {
        let scrolloff = usize::try_from(self.core.editor.settings.scrolloff).unwrap_or(0);
        let Some(overlay) = self.core.editor.modal.overlay.as_mut() else {
            return Ok(());
        };
        let count = overlay.rows.len();
        if overlay.list.handle_navigation_key(key, count) {
            overlay.list.scroll_to_selected(count, scrolloff);
            return Ok(());
        }
        let languages = self.languages();
        let at = self.selected().filter(|&at| at < languages.len());
        match (key, at) {
            ("J" | "K", Some(at)) => {
                let to = if key == "J" {
                    (at + 1).min(languages.len() - 1)
                } else {
                    at.saturating_sub(1)
                };
                if to != at {
                    let mut order = languages;
                    order.swap(at, to);
                    let result =
                        self.run("language", None, &["--order".to_owned(), order.join(",")]);
                    self.reload_languages(Some(to));
                    result?;
                }
            }
            ("x" | "d", Some(at)) => {
                let result = self.run("language", None, &["-d".to_owned(), languages[at].clone()]);
                self.reload_languages(Some(at));
                result?;
            }
            ("<enter>", Some(at)) => {
                self.core.editor.exit_overlay_mode();
                self.run("language", None, &[languages[at].clone()])?;
            }
            ("<esc>" | "q", _) => self.core.editor.exit_overlay_mode(),
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::cmd::testing::{ex, setup};
    use crate::cmd::{CommandResult, Registry};
    use crate::input::dispatch_key;
    use crate::session::Core;

    fn press(core: &mut Core, registry: &Registry, keys: &str) -> CommandResult {
        for key in keys.split(' ') {
            dispatch_key(core, registry, key)?;
        }
        Ok(())
    }

    /// A document in `languages`, editing the first with the second in
    /// the side column, the popup open on the first row.
    fn open_list(languages: &[&str]) -> (Core, Registry) {
        let (mut core, registry) = setup(1);
        let document = &mut core.documents.active_mut().unwrap().document;
        let view = Arc::new((languages[0].to_owned(), languages[1].to_owned()));
        document.languages = languages.iter().map(|&code| code.to_owned()).collect();
        document.view = Some(Arc::clone(&view));
        let line = document.subs.line_mut(0);
        line.view = Some(view);
        line.text.clear();
        ex(&mut core, &registry, "languages");
        (core, registry)
    }

    fn languages(core: &Core) -> Vec<String> {
        core.documents.active().unwrap().document.languages.clone()
    }

    fn rows(core: &Core) -> Vec<String> {
        core.editor.modal.overlay.as_ref().unwrap().rows.clone()
    }

    #[test]
    fn the_rows_mark_the_language_edited_and_the_side_column() {
        let (core, _) = open_list(&["ja", "en", "pl"]);
        assert_eq!(
            core.editor.modal.overlay.as_ref().unwrap().title,
            "Languages"
        );
        assert_eq!(rows(&core), ["ja  (edited)", "en  (side column)", "pl"]);
    }

    #[test]
    fn shift_j_and_k_move_the_language_selected_in_one_undo_step_each() {
        let (mut core, registry) = open_list(&["ja", "en", "pl"]);
        press(&mut core, &registry, "J").unwrap();
        assert_eq!(languages(&core), ["en", "ja", "pl"]);
        press(&mut core, &registry, "J J").unwrap();
        // the last row stays put
        assert_eq!(languages(&core), ["en", "pl", "ja"]);
        assert_eq!(rows(&core)[2], "ja  (edited)");
        press(&mut core, &registry, "g g K").unwrap();
        assert_eq!(languages(&core), ["en", "pl", "ja"]);
        press(&mut core, &registry, "q").unwrap();
        ex(&mut core, &registry, "undo");
        assert_eq!(languages(&core), ["en", "ja", "pl"]);
    }

    #[test]
    fn d_removes_an_empty_language_and_enter_edits_one() {
        let (mut core, registry) = open_list(&["ja", "en", "pl"]);
        press(&mut core, &registry, "G d").unwrap();
        assert_eq!(languages(&core), ["ja", "en"]);
        assert_eq!(rows(&core).len(), 2);
        press(&mut core, &registry, "j <enter>").unwrap();
        assert!(core.editor.modal.overlay.is_none());
        let view = core.documents.active().unwrap().document.view.clone();
        assert_eq!(view.unwrap().0, "en");
    }
}
