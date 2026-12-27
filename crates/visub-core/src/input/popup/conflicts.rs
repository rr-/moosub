//! The conflicts popup's keys: port of `ConflictListState.handle_key`
//! (`disk_sync.py`). Its rows are the active document's
//! [`DiskSync::conflict_rows`](crate::disk_sync::DiskSync::conflict_rows).

use crate::changes::Topic;
use crate::disk_sync::{Place, Taken};
use crate::input::{CommandResult, Input};
use crate::overlay::conflicts_title;

impl Input<'_> {
    /// `<enter>` goes to the selected conflict's line, `t` takes the
    /// file's version of it, `<esc>` and `q` close the list.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "every popup's key handler has this type"
    )]
    pub(super) fn conflicts_key(&mut self, key: &str) -> CommandResult {
        let scrolloff = usize::try_from(self.core.editor.settings.scrolloff).unwrap_or(0);
        let Some(open) = self.core.documents.active_mut() else {
            self.core.editor.exit_overlay_mode();
            return Ok(());
        };
        let entries = open.sync.conflict_count();
        let editor = &mut self.core.editor;
        let Some(overlay) = editor.modal.overlay.as_mut() else {
            return Ok(());
        };
        if overlay.list.handle_navigation_key(key, entries) {
            overlay.list.scroll_to_selected(entries, scrolloff);
            return Ok(());
        }
        let selected = overlay.list.selected_index.min(entries.saturating_sub(1));
        match key {
            "<enter>" if entries > 0 => {
                let place = open.sync.conflict_place(&open.history, selected);
                let conflict = open.sync.conflicts().nth(selected);
                let message = conflict.map(|conflict| match place {
                    Some(Place::At(_)) => format!(
                        "{}: yours {}  disk {}",
                        conflict.label, conflict.ours, conflict.theirs
                    ),
                    _ => format!("{}: not on a line", conflict.label),
                });
                editor.exit_overlay_mode();
                if let Some(Place::At(index)) = place {
                    open.document.subs.set_current(Some(index));
                }
                if let Some(message) = message {
                    editor.flash(message);
                }
            }
            "t" if entries > 0 => {
                match open
                    .sync
                    .take_conflict(&mut open.document, &mut open.history, selected)
                {
                    Taken::Took { label } => {
                        let left = open.sync.conflict_count();
                        if left > 0 {
                            overlay.title = conflicts_title(left);
                            overlay.rows = open.sync.conflict_rows(&open.history);
                            overlay.list.selected_index = selected.min(left - 1);
                            overlay.list.scroll_to_selected(left, scrolloff);
                        }
                        editor.changes.notify(Topic::DOCUMENT);
                        editor.flash(format!("Took the disk version: {label}"));
                        if left == 0 {
                            editor.exit_overlay_mode();
                        }
                    }
                    Taken::LineGone => editor.flash("That line is gone"),
                    Taken::NoSuchConflict => {}
                }
            }
            "<esc>" | "q" => editor.exit_overlay_mode(),
            _ => {}
        }
        Ok(())
    }
}
