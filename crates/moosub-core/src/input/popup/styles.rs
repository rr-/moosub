//! The styles popups' keys: ports of `StylesListState.handle_key` and
//! `StyleEditState.handle_key` (`style_commands.py`).

use crate::command_line::CommandLineState;
use crate::editor::Overlay;
use crate::input::{CommandResult, Input};
use crate::overlay::PopupState;
use crate::style_edit::EditPage;
use crate::style_edit::{Channel, Field, StyleEdit};

impl Input<'_> {
    /// The styles' names, as the list's rows.
    fn style_names(&self) -> Vec<String> {
        self.core.documents.active().map_or_else(Vec::new, |open| {
            open.document
                .styles
                .iter()
                .map(|s| s.name.clone())
                .collect()
        })
    }

    /// The style names from the document again, selecting `select`.
    fn reload_rows(&mut self, select: Option<usize>) {
        let names = self.style_names();
        self.set_rows(names, select);
    }

    /// `StylesListState.handle_key`.
    pub(super) fn styles_list_key(&mut self, key: &str) -> CommandResult {
        let scrolloff = usize::try_from(self.core.editor.settings.scrolloff).unwrap_or(0);
        let Some(overlay) = self.core.editor.modal.overlay.as_mut() else {
            return Ok(());
        };
        let count = overlay.rows.len();
        if overlay.list.handle_navigation_key(key, count) {
            overlay.list.scroll_to_selected(count, scrolloff);
            return Ok(());
        }
        let at = self.selected();
        let index = |at: usize| ["--index".to_owned(), at.to_string()];
        match (key, at) {
            ("a", _) => {
                self.run("style_add", None, &[])?;
                self.reload_rows(Some(count));
            }
            ("x" | "d", Some(at)) => {
                self.run("style_delete", None, &index(at))?;
                self.reload_rows(Some(at));
            }
            ("D", Some(at)) => {
                self.run("style_duplicate", None, &index(at))?;
                self.reload_rows(Some(at + 1));
            }
            ("y", Some(at)) => self.run("style_yank", None, &index(at))?,
            ("p" | "P", Some(at)) => self.run("style_paste", None, &index(at))?,
            ("J" | "K", Some(at)) => {
                let delta = if key == "J" { "1" } else { "-1" };
                let [flag, value] = index(at);
                let result = self.run("style_move", None, &[delta.to_owned(), flag, value]);
                self.reload_rows(Some(if key == "J" {
                    at + 1
                } else {
                    at.saturating_sub(1)
                }));
                result?;
            }
            ("r", Some(at)) => self.start_rename(at),
            ("<enter>", Some(at)) => self.open_page(at),
            ("<esc>" | "q", _) => self.core.editor.exit_overlay_mode(),
            _ => {}
        }
        Ok(())
    }

    fn start_rename(&mut self, at: usize) {
        let name = self.style_names().swap_remove(at);
        let mut line = CommandLineState::new("");
        line.set_buffer(&name);
        if let Some(PopupState::StylesList { rename }) = self.popup_mut() {
            *rename = Some(line);
        }
    }

    /// Pushes the edit page for the style at `at` over the list.
    fn open_page(&mut self, at: usize) {
        let Some(style) = self
            .core
            .documents
            .active()
            .and_then(|open| open.document.styles.get(at).cloned())
        else {
            return;
        };
        let editor = &mut self.core.editor;
        let rows = Field::ORDER.iter().map(|f| f.label().to_owned()).collect();
        let mut overlay = Overlay::new(format!("Edit style: {}", style.name), rows);
        let mut edit = StyleEdit::new(style);
        edit.available_fonts.clone_from(&editor.installed_fonts);
        overlay.popup = Some(PopupState::StyleEdit(Box::new(EditPage {
            index: at,
            edit,
            entry: None,
        })));
        overlay.parent = editor.modal.overlay.take().map(Box::new);
        editor.enter_overlay_mode(overlay);
    }

    /// The rename line was committed or cancelled.
    pub(super) fn end_rename(&mut self, commit: bool) -> CommandResult {
        let Some(PopupState::StylesList { rename }) = self.popup_mut() else {
            return Ok(());
        };
        let line = rename.take();
        let (Some(line), true) = (line, commit) else {
            return Ok(());
        };
        let Some(at) = self.selected() else {
            return Ok(());
        };
        let args = [line.into_buffer(), "--index".to_owned(), at.to_string()];
        let result = self.run("style_rename", None, &args);
        self.reload_rows(None);
        result
    }

    /// A field's line was committed or cancelled.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "one of popup_key's end handlers, which share a signature"
    )]
    pub(super) fn end_style_field(&mut self, commit: bool) -> CommandResult {
        if let Some(PopupState::StyleEdit(page)) = self.popup_mut()
            && let Some((field, line)) = page.entry.take()
            && commit
        {
            page.edit.commit_text(field, line.buffer());
        }
        Ok(())
    }

    /// `StyleEditState.handle_key`.
    pub(super) fn style_page_key(&mut self, key: &str) -> CommandResult {
        let scrolloff = usize::try_from(self.core.editor.settings.scrolloff).unwrap_or(0);
        let editor = &mut self.core.editor;
        let Some(overlay) = editor.modal.overlay.as_mut() else {
            return Ok(());
        };
        let count = Field::ORDER.len();
        let list = &mut overlay.list;
        match key {
            "<tab>" => list.selected_index = (list.selected_index + 1) % count,
            "<s-tab>" => list.selected_index = (list.selected_index + count - 1) % count,
            _ if list.handle_navigation_key(key, count) => {}
            _ => return self.page_action(key),
        }
        overlay.list.scroll_to_selected(count, scrolloff);
        Ok(())
    }

    fn page_action(&mut self, key: &str) -> CommandResult {
        match key {
            "w" => {
                self.run("style_set_fields", None, &[])?;
                self.core.editor.exit_overlay_mode();
                self.reload_rows(None);
                return Ok(());
            }
            "<esc>" => {
                self.core.editor.exit_overlay_mode();
                return Ok(());
            }
            _ => {}
        }
        let Some(overlay) = self.core.editor.modal.overlay.as_mut() else {
            return Ok(());
        };
        let step = u32::try_from(overlay.list.take_pending_count()).unwrap_or(u32::MAX);
        let field = Field::ORDER[overlay.list.selected_index.min(Field::ORDER.len() - 1)];
        let Some(PopupState::StyleEdit(page)) = overlay.popup.as_mut() else {
            return Ok(());
        };
        let channel = |letter: char| match letter {
            'h' => Some(Channel::Hue),
            's' => Some(Channel::Saturation),
            'v' => Some(Channel::Value),
            'o' => Some(Channel::Opacity),
            _ => None,
        };
        match key {
            "<enter>" => {
                let mut line = CommandLineState::new("");
                line.set_buffer(&page.edit.field_text(field));
                page.entry = Some((field, line));
            }
            "<c-a>" | "<c-x>" => page.edit.nudge(field, key == "<c-a>", step),
            _ => {
                let mut letters = key.chars();
                if let (Some(letter), None) = (letters.next(), letters.next())
                    && let Some(channel) = channel(letter.to_ascii_lowercase())
                {
                    page.edit
                        .nudge_colour(field, channel, letter.is_ascii_uppercase(), step);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::cmd::testing::{ex, setup};
    use crate::cmd::{CommandResult, Registry};
    use crate::input::dispatch_key;
    use crate::overlay::PopupState;
    use crate::session::Core;
    use crate::state::VimMode;
    use crate::style_edit::EditPage;

    fn press(core: &mut Core, registry: &Registry, keys: &str) -> CommandResult {
        for key in keys.split(' ') {
            dispatch_key(core, registry, key)?;
        }
        Ok(())
    }

    /// `names` styles, the popup open on the first.
    fn open_list(names: &[&str]) -> (Core, Registry) {
        let (mut core, registry) = setup(1);
        let document = &mut core.documents.active_mut().unwrap().document;
        document.styles.clear();
        for name in names {
            ex(&mut core, &registry, "style_add");
            let styles = &mut core.documents.active_mut().unwrap().document.styles;
            styles.last_mut().unwrap().name = (*name).to_owned();
        }
        ex(&mut core, &registry, "styles");
        (core, registry)
    }

    fn names(core: &Core) -> Vec<String> {
        let styles = &core.documents.active().unwrap().document.styles;
        styles.iter().map(|style| style.name.clone()).collect()
    }

    fn page(core: &Core) -> &EditPage {
        match core
            .editor
            .modal
            .overlay
            .as_ref()
            .unwrap()
            .popup
            .as_ref()
            .unwrap()
        {
            PopupState::StyleEdit(page) => page,
            _ => panic!("the edit page is not open"),
        }
    }

    #[test]
    fn the_list_adds_duplicates_moves_and_deletes_by_key() {
        let (mut core, registry) = open_list(&["A", "B", "C"]);
        press(&mut core, &registry, "j J").unwrap();
        assert_eq!(names(&core), ["A", "C", "B"]);
        let overlay = core.editor.modal.overlay.as_ref().unwrap();
        assert_eq!(
            (overlay.rows.clone(), overlay.list.selected_index),
            (names(&core), 2)
        );
        press(&mut core, &registry, "K K").unwrap();
        assert_eq!(names(&core), ["B", "A", "C"]);
        press(&mut core, &registry, "D").unwrap();
        assert_eq!(names(&core), ["B", "B (copy)", "A", "C"]);
        assert_eq!(
            core.editor
                .modal
                .overlay
                .as_ref()
                .unwrap()
                .list
                .selected_index,
            1
        );
        press(&mut core, &registry, "x").unwrap();
        assert_eq!(names(&core), ["B", "A", "C"]);
        press(&mut core, &registry, "a").unwrap();
        assert_eq!(names(&core).len(), 4);
        assert_eq!(
            core.editor
                .modal
                .overlay
                .as_ref()
                .unwrap()
                .list
                .selected_index,
            3
        );
    }

    #[test]
    fn y_and_p_copy_a_style_keeping_the_target_name() {
        let (mut core, registry) = open_list(&["A", "B"]);
        core.documents.active_mut().unwrap().document.styles[0].font_size = 77.0;
        press(&mut core, &registry, "y").unwrap();
        assert_eq!(core.editor.flash.as_deref(), Some("yanked style A"));
        press(&mut core, &registry, "j p").unwrap();
        let styles = &core.documents.active_mut().unwrap().document.styles;
        assert_eq!((styles[1].name.as_str(), styles[1].font_size), ("B", 77.0));
        assert_eq!(core.editor.flash.as_deref(), Some("pasted A onto B"));
        core.editor.registers.set_unnamed("junk", false);
        assert!(press(&mut core, &registry, "P").is_err());
    }

    #[test]
    fn rename_types_into_a_line_and_commits_on_enter() {
        let (mut core, registry) = open_list(&["A", "B"]);
        press(&mut core, &registry, "j r").unwrap();
        assert!(core.editor.takes_text());
        press(&mut core, &registry, "<backspace> Z <left> Y <esc>").unwrap();
        assert_eq!(names(&core), ["A", "B"]);
        assert!(!core.editor.takes_text());
        press(&mut core, &registry, "r <c-u> N e w <enter>").unwrap();
        assert_eq!(names(&core), ["A", "New"]);
        assert_eq!(
            core.editor.modal.overlay.as_ref().unwrap().rows,
            ["A", "New"]
        );
        core.editor.type_text("x");
        assert_eq!(names(&core), ["A", "New"]);
    }

    #[test]
    fn ime_text_goes_into_the_rename_line() {
        let (mut core, registry) = open_list(&["A"]);
        press(&mut core, &registry, "r <c-u>").unwrap();
        core.editor.type_text("字幕");
        press(&mut core, &registry, "<enter>").unwrap();
        assert_eq!(names(&core), ["字幕"]);
    }

    #[test]
    fn enter_opens_the_edit_page_and_w_commits_it_in_one_undo_step() {
        let (mut core, registry) = open_list(&["A", "B"]);
        press(&mut core, &registry, "j <enter>").unwrap();
        assert_eq!(
            core.editor.modal.overlay.as_ref().unwrap().title,
            "Edit style: B"
        );
        // font_size: <c-a> with a count, then typed text on bold's field
        press(&mut core, &registry, "j 5 <c-a> j <c-a>").unwrap();
        assert_eq!(page(&core).edit.working_copy.bold, -1);
        assert_eq!(names(&core), ["A", "B"]);
        let before = core.documents.active().unwrap().document.styles[1].clone();
        assert_eq!(before.bold, 0);
        press(&mut core, &registry, "w").unwrap();
        assert_eq!(core.editor.modal.overlay.as_ref().unwrap().title, "Styles");
        let after = &core.documents.active().unwrap().document.styles[1];
        assert_eq!(after.bold, -1);
        assert!((after.font_size - before.font_size - 5.0).abs() < 1e-9);
        ex(&mut core, &registry, "undo");
        assert_eq!(core.documents.active().unwrap().document.styles[1], before);
    }

    #[test]
    fn esc_discards_the_working_copy_and_a_field_edit_commits_on_enter_only() {
        let (mut core, registry) = open_list(&["A"]);
        press(&mut core, &registry, "<enter> <enter>").unwrap();
        assert!(core.editor.takes_text());
        press(&mut core, &registry, "<c-u> V e r d a n a <esc>").unwrap();
        assert_ne!(page(&core).edit.working_copy.font_name, "Verdana");
        press(&mut core, &registry, "<enter> <c-u> V e r d a n a <enter>").unwrap();
        assert_eq!(page(&core).edit.working_copy.font_name, "Verdana");
        press(&mut core, &registry, "<esc>").unwrap();
        assert_eq!(core.editor.modal.overlay.as_ref().unwrap().title, "Styles");
        assert_ne!(
            core.documents.active().unwrap().document.styles[0].font_name,
            "Verdana"
        );
        press(&mut core, &registry, "<esc>").unwrap();
        assert_eq!(core.editor.modal.mode, VimMode::TextNormal);
    }

    #[test]
    fn tab_wraps_and_the_colour_keys_nudge_the_focused_colour() {
        let (mut core, registry) = open_list(&["A"]);
        press(&mut core, &registry, "<enter> <s-tab>").unwrap();
        assert_eq!(
            core.editor
                .modal
                .overlay
                .as_ref()
                .unwrap()
                .list
                .selected_index,
            20
        );
        press(&mut core, &registry, "<tab> 6 j").unwrap();
        let before = page(&core).edit.working_copy.primary_colour.clone();
        press(&mut core, &registry, "o").unwrap();
        assert_ne!(page(&core).edit.working_copy.primary_colour, before);
        press(&mut core, &registry, "O").unwrap();
        assert_eq!(page(&core).edit.working_copy.primary_colour, before);
    }
}
