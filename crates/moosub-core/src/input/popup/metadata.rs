//! The metadata popup's keys: port of `MetadataEditState.handle_key`
//! (`metadata_commands.py`).

use crate::command_line::CommandLineState;
use crate::input::{CommandResult, Input};
use crate::metadata_page::{FIELD_ORDER, MetadataPage};
use crate::overlay::PopupState;

impl Input<'_> {
    fn metadata_page(&mut self) -> Option<&mut MetadataPage> {
        match self.popup_mut()? {
            PopupState::MetadataEdit(page) => Some(page),
            _ => None,
        }
    }

    /// The field names as the rows again, selecting `select`.
    fn reload_fields(&mut self, select: Option<usize>) {
        let Some(page) = self.metadata_page() else {
            return;
        };
        let names = page.field_names().into_iter().map(str::to_owned).collect();
        self.set_rows(names, select);
    }

    /// `MetadataEditState.handle_key`, when nothing is being typed.
    pub(super) fn metadata_key(&mut self, key: &str) -> CommandResult {
        let scrolloff = usize::try_from(self.core.editor.settings.scrolloff).unwrap_or(0);
        let Some(overlay) = self.core.editor.modal.overlay.as_mut() else {
            return Ok(());
        };
        let count = overlay.rows.len().max(1);
        let list = &mut overlay.list;
        match key {
            "<tab>" => list.selected_index = (list.selected_index + 1) % count,
            "<s-tab>" => list.selected_index = (list.selected_index + count - 1) % count,
            _ if list.handle_navigation_key(key, count) => {}
            _ => return self.metadata_action(key),
        }
        overlay.list.scroll_to_selected(count, scrolloff);
        Ok(())
    }

    fn metadata_action(&mut self, key: &str) -> CommandResult {
        let at = self.selected();
        let editor = &mut self.core.editor;
        let Some(PopupState::MetadataEdit(page)) =
            editor.modal.overlay.as_mut().and_then(|o| o.popup.as_mut())
        else {
            return Ok(());
        };
        match (key, at) {
            ("<enter>", Some(at)) => {
                let name = page.field_names()[at].to_owned();
                page.start_entry(&name);
            }
            ("a", _) => page.adding = Some(CommandLineState::new("")),
            ("x" | "d", Some(at)) => {
                let name = page.field_names()[at];
                if FIELD_ORDER.contains(&name) {
                    let message = format!("\"{name}\" is a built-in field");
                    editor.flash(message);
                    return Ok(());
                }
                let name = name.to_owned();
                page.working_copy.remove(&name);
                self.reload_fields(Some(at));
            }
            ("w", _) => {
                let document = page.document;
                if self.core.documents.active().map(|open| open.key) != Some(document) {
                    self.core.editor.flash("Document changed, edit discarded");
                    self.core.editor.exit_overlay_mode();
                    return Ok(());
                }
                self.run("metadata_set_fields", None, &[])?;
            }
            ("<esc>", _) => editor.exit_overlay_mode(),
            _ => {}
        }
        Ok(())
    }

    /// The line being typed was committed or cancelled: the new field's
    /// name, which then has its value typed, or a field's value.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "one of popup_key's end handlers, which share a signature"
    )]
    pub(super) fn end_metadata_line(&mut self, commit: bool) -> CommandResult {
        let Some(page) = self.metadata_page() else {
            return Ok(());
        };
        if let Some(line) = page.adding.take() {
            let name = line.buffer().trim();
            if !commit || name.is_empty() {
                return Ok(());
            }
            if page.working_copy.get(name).is_some() {
                let message = format!("\"{name}\" already exists");
                self.core.editor.flash(message);
                return Ok(());
            }
            page.working_copy.insert(name, String::new());
            let at = page.field_names().iter().position(|field| *field == name);
            page.start_entry(name);
            self.reload_fields(at);
        } else if let Some((name, line)) = page.entry.take()
            && commit
        {
            page.working_copy.insert(&name, line.into_buffer());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::cmd::testing::{ex, setup};
    use crate::cmd::{CommandResult, Registry};
    use crate::document::Document;
    use crate::input::dispatch_key;
    use crate::metadata_page::{FIELD_ORDER, MetadataPage};
    use crate::overlay::PopupState;
    use crate::session::{Core, OpenDocument};
    use crate::state::VimMode;

    fn press(core: &mut Core, registry: &Registry, keys: &[&str]) -> CommandResult {
        for key in keys {
            dispatch_key(core, registry, key)?;
        }
        Ok(())
    }

    fn type_chars(core: &mut Core, registry: &Registry, text: &str) {
        for char in text.chars() {
            dispatch_key(core, registry, &char.to_string()).unwrap();
        }
    }

    fn page(core: &Core) -> &MetadataPage {
        match core.editor.modal.overlay.as_ref().unwrap().popup.as_ref() {
            Some(PopupState::MetadataEdit(page)) => page,
            _ => panic!("no metadata popup"),
        }
    }

    fn active(core: &mut Core) -> &mut OpenDocument {
        core.documents.active_mut().unwrap()
    }

    /// The popup open on a document whose Script Info is `info`.
    fn open(info: &[(&str, &str)]) -> (Core, Registry) {
        let (mut core, registry) = setup(0);
        let script_info = &mut active(&mut core).document.script_info;
        for (key, value) in info {
            script_info.insert(key, (*value).to_owned());
        }
        ex(&mut core, &registry, "metadata");
        (core, registry)
    }

    fn info(core: &mut Core) -> Vec<(String, String)> {
        let info = &active(core).document.script_info;
        info.iter()
            .map(|(key, value)| (key.to_owned(), value.clone()))
            .collect()
    }

    fn pair(key: &str, value: &str) -> (String, String) {
        (key.to_owned(), value.to_owned())
    }

    #[test]
    fn esc_closes_without_changing_the_document() {
        let (mut core, registry) = open(&[("Title", "Example")]);
        press(&mut core, &registry, &["<enter>", "x", "<enter>", "<esc>"]).unwrap();
        assert_eq!(core.editor.modal.mode, VimMode::Normal);
        assert_eq!(info(&mut core), [pair("Title", "Example")]);
    }

    #[test]
    fn w_commits_a_typed_field_as_one_undo_step() {
        let (mut core, registry) = open(&[("Title", "Old title")]);
        press(&mut core, &registry, &["<enter>", "<c-u>"]).unwrap();
        type_chars(&mut core, &registry, "New title");
        press(&mut core, &registry, &["<enter>", "w"]).unwrap();
        assert_eq!(core.editor.modal.mode, VimMode::Normal);
        assert_eq!(info(&mut core), [pair("Title", "New title")]);
        ex(&mut core, &registry, "undo");
        assert_eq!(info(&mut core), [pair("Title", "Old title")]);
        ex(&mut core, &registry, "redo");
        assert_eq!(info(&mut core), [pair("Title", "New title")]);
    }

    #[test]
    fn a_adds_a_field_and_goes_on_to_type_its_value() {
        let (mut core, registry) = open(&[]);
        press(&mut core, &registry, &["a"]).unwrap();
        type_chars(&mut core, &registry, "Custom Key");
        press(&mut core, &registry, &["<enter>"]).unwrap();
        let (name, line) = page(&core).entry.as_ref().unwrap();
        assert_eq!((name.as_str(), line.buffer()), ("Custom Key", ""));
        assert_eq!(page(&core).value("Custom Key"), "");
        let overlay = core.editor.modal.overlay.as_ref().unwrap();
        assert_eq!(overlay.rows.last().unwrap(), "Custom Key");
        assert_eq!(overlay.list.selected_index, FIELD_ORDER.len());
        type_chars(&mut core, &registry, "value");
        press(&mut core, &registry, &["<enter>", "w"]).unwrap();
        assert_eq!(info(&mut core), [pair("Custom Key", "value")]);
    }

    #[test]
    fn adding_an_existing_or_blank_name_adds_nothing() {
        let (mut core, registry) = open(&[("Video File", "01.mp4")]);
        press(&mut core, &registry, &["a"]).unwrap();
        type_chars(&mut core, &registry, "Video File");
        press(&mut core, &registry, &["<enter>"]).unwrap();
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("\"Video File\" already exists")
        );
        press(&mut core, &registry, &["a", " ", "<enter>"]).unwrap();
        assert_eq!(page(&core).line(), None);
        assert_eq!(page(&core).working_copy.len(), 1);
    }

    #[test]
    fn a_custom_field_is_removed_but_a_built_in_one_is_refused() {
        let (mut core, registry) = open(&[("Title", "Example"), ("Video File", "01.mp4")]);
        press(&mut core, &registry, &["x"]).unwrap();
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("\"Title\" is a built-in field")
        );
        assert_eq!(page(&core).value("Title"), "Example");
        press(&mut core, &registry, &["G", "d"]).unwrap();
        assert_eq!(page(&core).working_copy.get("Video File"), None);
        let overlay = core.editor.modal.overlay.as_ref().unwrap();
        assert_eq!(overlay.rows, FIELD_ORDER);
        assert_eq!(overlay.list.selected_index, FIELD_ORDER.len() - 1);
    }

    #[test]
    fn an_absent_known_field_is_typed_from_empty() {
        let (mut core, registry) = open(&[]);
        press(&mut core, &registry, &["<enter>"]).unwrap();
        let (name, line) = page(&core).entry.as_ref().unwrap();
        assert_eq!(
            (name.as_str(), line.buffer(), line.cursor()),
            ("Title", "", 0)
        );
    }

    #[test]
    fn esc_while_typing_keeps_the_old_value() {
        let (mut core, registry) = open(&[("Title", "Example")]);
        press(&mut core, &registry, &["<enter>", "<c-u>", "z", "<esc>"]).unwrap();
        assert_eq!(page(&core).entry, None);
        assert_eq!(page(&core).value("Title"), "Example");
        assert_eq!(core.editor.modal.mode, VimMode::Overlay);
    }

    #[test]
    fn tab_wraps_and_j_k_move() {
        let (mut core, registry) = open(&[]);
        let selected = |core: &Core| {
            core.editor
                .modal
                .overlay
                .as_ref()
                .unwrap()
                .list
                .selected_index
        };
        press(&mut core, &registry, &["<s-tab>"]).unwrap();
        assert_eq!(selected(&core), FIELD_ORDER.len() - 1);
        press(&mut core, &registry, &["<tab>", "j", "j", "k"]).unwrap();
        assert_eq!(selected(&core), 1);
    }

    #[test]
    fn ime_text_goes_into_the_line_being_typed() {
        let (mut core, registry) = open(&[]);
        assert!(!core.editor.takes_text());
        press(&mut core, &registry, &["<enter>"]).unwrap();
        assert!(core.editor.takes_text());
        core.editor.type_text("日本");
        press(&mut core, &registry, &["<enter>"]).unwrap();
        assert_eq!(page(&core).value("Title"), "日本");
    }

    #[test]
    fn w_discards_the_edit_when_the_active_document_changed() {
        let (mut core, registry) = open(&[]);
        press(&mut core, &registry, &["<enter>", "x", "<enter>"]).unwrap();
        let other = core.open(Document::new());
        core.documents.set_active(Some(other)).unwrap();
        press(&mut core, &registry, &["w"]).unwrap();
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Document changed, edit discarded")
        );
        assert_eq!(core.editor.modal.mode, VimMode::Normal);
        core.documents.set_active(Some(0)).unwrap();
        assert!(info(&mut core).is_empty());
    }
}
