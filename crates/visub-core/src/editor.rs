//! The editor's own state, everything but the documents: port of the
//! state half of bubblesub2/editor.py (`Editor`'s fields and the helpers
//! that touch only them) and `input_dispatch.py`'s `DispatchState`.
//!
//! What changes a document, or runs a command, lives in [`crate::cmd`]
//! and [`crate::session`]; this module never sees a document, so a
//! command's [`Cx`](crate::cmd::Cx) can lend it next to one.
//!
//! Differences from Python: counts are numbers, not digit strings (`0` is
//! still only a count after a first digit; see [`InputState::push_digit`]);
//! the pending keys live in a [`KeyBuffer`] whose slots are reused, so a
//! key press allocates nothing once the buffer has grown; the pending
//! operator holds its registry id. The flash is a field here and
//! [`Editor::flash`] queues [`Topic::FLASH`], as Python's `flash` emits.

use std::cell::RefCell;
use std::rc::Rc;

use crate::autobreak::MeasurerSlot;
use crate::changes::{ChangeBus, Topic};
use crate::clipboard::Clipboard;
use crate::cmd::CommandId;
use crate::command_line::CommandLineState;
use crate::document::LineId;
use crate::field_edit::FieldEdit;
use crate::include_snap::CutSource;
use crate::jobs::Jobs;
use crate::keymap::{Keymap, UserBindings};
use crate::list_popup::ListPopup;
use crate::media::host::Media;
use crate::media::preview::PreviewSync;
use crate::overlay::PopupState;
use crate::problems::Problems;
use crate::settings::SettingsStore;
use crate::spellcheck::SpellState;
use crate::state::{SearchState, ViewportState, VimMode, as_time_selection};

/// Keys typed so far, as tokens. Clearing keeps each slot's string, so
/// pushing the same number of keys again reuses their storage.
#[derive(Debug, Default, Clone)]
pub struct KeyBuffer {
    slots: Vec<String>,
    len: usize,
}

impl KeyBuffer {
    pub fn push(&mut self, key: &str) {
        if let Some(slot) = self.slots.get_mut(self.len) {
            slot.clear();
            slot.push_str(key);
        } else {
            self.slots.push(key.to_owned());
        }
        self.len += 1;
    }

    pub const fn clear(&mut self) {
        self.len = 0;
    }

    /// Drops the last key, keeping its slot for the next push.
    pub const fn pop(&mut self) {
        self.len = self.len.saturating_sub(1);
    }

    pub fn as_slice(&self) -> &[String] {
        &self.slots[..self.len]
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn copy_from(&mut self, keys: &[String]) {
        self.clear();
        for key in keys {
            self.push(key);
        }
    }
}

impl PartialEq<[&str]> for KeyBuffer {
    fn eq(&self, other: &[&str]) -> bool {
        self.as_slice()
            .iter()
            .map(String::as_str)
            .eq(other.iter().copied())
    }
}

/// An operator waiting for its motion (`d` before `j`).
#[derive(Debug, Clone, Default)]
pub struct PendingOperator {
    pub command: Option<CommandId>,
    pub count: Option<u32>,
    pub trigger: KeyBuffer,
}

/// Port of `DispatchState`: what the keys typed so far add up to.
#[derive(Debug, Clone, Default)]
pub struct InputState {
    pub keys: KeyBuffer,
    /// The count typed before an operator or a plain command.
    pub count: Option<u32>,
    /// The count typed after a prefix key, before the rest of the binding
    /// (the 2 in `S2.`), as vim's `d2w`.
    pub mid_count: Option<u32>,
    pub operator: PendingOperator,
}

impl InputState {
    /// Folds a digit key into the count that is being typed, `mid` the one
    /// after an operator. `0` starts no count (it is a key of its own).
    /// Saturates instead of overflowing.
    pub fn push_digit(&mut self, digit: u32, mid: bool) -> bool {
        let slot = if mid {
            &mut self.mid_count
        } else {
            &mut self.count
        };
        match (*slot, digit) {
            (None, 0) => false,
            (None, digit) => {
                *slot = Some(digit);
                true
            }
            (Some(count), digit) => {
                *slot = Some(count.saturating_mul(10).saturating_add(digit));
                true
            }
        }
    }

    /// The count a key's command gets: both counts multiplied, as vim's
    /// `2d3j` deletes six lines.
    pub fn take_count(&mut self) -> Option<u32> {
        match (self.count.take(), self.mid_count.take()) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(1).saturating_mul(b.unwrap_or(1))),
        }
    }

    pub fn clear(&mut self) {
        self.keys.clear();
        self.count = None;
        self.mid_count = None;
        self.operator.command = None;
        self.operator.count = None;
        self.operator.trigger.clear();
    }
}

/// Where the last `cycle_actor` or `cycle_style` press left off, so that
/// pressing it again on the same lines walks on along the same list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CycleMemo {
    /// Which field it cycled (`actor`, `style`).
    pub what: &'static str,
    /// The lines it set.
    pub targets: Vec<usize>,
    pub values: Vec<String>,
    /// Where in `values` it is.
    pub index: usize,
}

/// A list shown over the grid until a key dismisses it (`:set` without
/// arguments). Rows are plain text; the frontend draws them, the
/// visible ones in [`ListPopup::visible`] from `list.viewport_offset`.
#[derive(Debug, Clone, PartialEq)]
pub struct Overlay {
    pub title: String,
    pub rows: Vec<String>,
    /// The selection, scroll position and filter.
    pub list: ListPopup,
    /// The command `<enter>` runs with the last word of the selected row
    /// (`theme`, for the themes): the popup stays open, as Python's does,
    /// so several can be tried in a row.
    pub enter: Option<&'static str>,
    /// The popup this one was opened from, back to which closing it goes.
    pub parent: Option<Box<Overlay>>,
    /// What a popup keeps besides its rows; its keys are `input::popup`'s.
    pub popup: Option<PopupState>,
}

impl Overlay {
    pub const fn new(title: String, rows: Vec<String>) -> Self {
        Self {
            title,
            rows,
            list: ListPopup::default_const(),
            enter: None,
            parent: None,
            popup: None,
        }
    }

    /// Whether a line is being typed into (a rename, a field's text).
    pub fn takes_text(&self) -> bool {
        self.popup
            .as_ref()
            .is_some_and(|popup| popup.entry().is_some())
    }

    /// Runs `command` with the selected row on `<enter>`.
    #[must_use]
    pub const fn on_enter(mut self, command: &'static str) -> Self {
        self.enter = Some(command);
        self
    }

    /// The index in `rows` of the selected row, if the filter leaves one.
    pub fn selected_row(&self) -> Option<usize> {
        self.list.selected_row(&self.rows)
    }
}

#[derive(Debug, Default)]
pub struct Editor {
    pub mode: VimMode,
    pub input: InputState,
    /// Where `finish_operator` returns to (timing mode keeps its own).
    pub operator_return: VimMode,
    /// Where leaving the command line returns to.
    pub command_line_return: VimMode,
    pub command_line: Option<CommandLineState>,
    /// The text being typed into a line's field (Python's `field_edit`).
    pub field_edit: Option<FieldEdit>,
    /// The unnamed yank register.
    pub clipboard: Clipboard,
    pub command_history: Vec<String>,
    pub flash: Option<String>,
    pub overlay: Option<Overlay>,
    /// The installed font families, for the frontend to fill in: the
    /// style edit popup's `<c-a>`/`<c-x>` cycle the font name through them.
    pub installed_fonts: Vec<String>,
    pub viewport: ViewportState,
    pub search: SearchState,
    pub quit_requested: bool,
    /// The karaoke syllable boundary picked (`sl`, `sh`): the line it is
    /// on, by id, and which boundary, 0 being between the first two
    /// syllables. Python keys it by document and line index; an id says
    /// both and survives lines inserted above.
    pub karaoke_boundary: Option<(LineId, usize)>,
    /// The last field cycle, for the next press to carry on from.
    pub cycle_memo: Option<CycleMemo>,
    pub settings: SettingsStore,
    pub changes: ChangeBus,
    /// The key bindings [`dispatch_key`](crate::input::dispatch_key)
    /// reads. Shared with the dispatch running a key, so a command a key
    /// runs (`:bind`) changes a copy ([`Rc::make_mut`]) and the dispatch
    /// keeps reading the bindings it started with.
    pub keymap: Rc<Keymap>,
    /// The user's bindings file, which `:bind` and `:unbind` write to.
    pub user_bindings: Option<UserBindings>,
    /// Background jobs' progress and the work they post back.
    pub jobs: Jobs,
    /// What the process exits with once the frontend has quit (`:cquit`).
    pub exit_code: i32,
    /// While set, every message flashed is also kept here, oldest first:
    /// the headless runner's record of what a command said.
    pub flash_log: Option<Vec<String>>,
    /// Playback and the media backend.
    pub media: Media,
    /// A stretch of audio picked on its own, rather than lines (Python's
    /// `time_selection`); ordered, never empty. Set with
    /// [`select_time`](Self::select_time).
    pub time_selection: Option<(i64, i64)>,
    /// The problem checkers and their caches. Behind a cell because the
    /// grid motions that jump between problems only borrow the editor.
    pub problems: RefCell<Problems>,
    /// The active document's `UndoHistory::content_version` mixed with its
    /// key (so no two documents share one), as of the last command run
    /// (commands don't see the history): what the whole-document problem
    /// checkers' cached answers go stale with.
    pub content_version: u64,
    /// Where the video's scene cuts come from, for `:snap`; set by a
    /// frontend that has a media backend.
    pub cuts: Option<Box<dyn CutSource>>,
    /// How wide text draws, for autobreak when a document is written; set
    /// by a frontend that has a renderer.
    pub measurer: MeasurerSlot,
    /// What the video was last given to show over the frame.
    pub preview: PreviewSync,
    /// The spell checker of the active document's language, made on first
    /// use; a cell for the same reason.
    pub spell: RefCell<SpellState>,
}

impl Editor {
    pub fn new(settings: SettingsStore) -> Self {
        Self {
            settings,
            ..Self::default()
        }
    }

    pub fn flash(&mut self, message: impl Into<String>) {
        let message = message.into();
        if let Some(log) = &mut self.flash_log
            && !message.is_empty()
        {
            log.push(message.clone());
        }
        self.flash = Some(message);
        self.changes.notify(Topic::FLASH);
    }

    pub fn clear_flash(&mut self) {
        if self.flash.take().is_some() {
            self.changes.notify(Topic::FLASH);
        }
    }

    /// Scrolls the grid so that line `top` is its first row.
    pub fn set_viewport_top(&mut self, top: usize) {
        if self.viewport.top != top {
            self.viewport.top = top;
            self.changes.notify(Topic::VIEWPORT);
        }
    }

    /// Sets the time selection, in either order; an empty one clears it.
    pub fn select_time(&mut self, selection: Option<(i64, i64)>) {
        let selection = as_time_selection(selection);
        if selection != self.time_selection {
            self.time_selection = selection;
            self.changes.notify(Topic::CURSOR);
        }
    }

    /// Leaves for the field editor's insert mode as Python's
    /// `enter_text_insert_mode` does: closing the prompt and any popup and
    /// dropping half-typed keys.
    pub fn enter_text_insert_mode(&mut self) {
        self.command_line = None;
        self.overlay = None;
        self.input.clear();
        self.set_mode(VimMode::TextInsert);
    }

    /// Shows `overlay` over the grid, as its own mode.
    pub fn enter_overlay_mode(&mut self, overlay: Overlay) {
        self.input.clear();
        self.overlay = Some(overlay);
        self.set_mode(VimMode::Overlay);
    }

    /// Closes the popup: back to the one it was opened from if there is
    /// one, else to normal mode.
    pub fn exit_overlay_mode(&mut self) {
        self.input.clear();
        match self.overlay.take().and_then(|overlay| overlay.parent) {
            Some(parent) => {
                self.overlay = Some(*parent);
                self.set_mode(VimMode::Overlay);
            }
            None => self.set_mode(VimMode::Normal),
        }
    }

    pub fn set_mode(&mut self, mode: VimMode) {
        if self.mode != mode {
            self.mode = mode;
            self.changes.notify(Topic::MODE | Topic::OVERLAY);
        }
    }

    /// Drops half-typed keys, counts and a pending operator, leaving
    /// operator-pending mode for where the operator started; `false` when
    /// nothing was pending.
    pub fn cancel_pending_input(&mut self) -> bool {
        let input = &self.input;
        let pending = self.mode == VimMode::OpPending
            || input.count.is_some()
            || input.mid_count.is_some()
            || !input.keys.is_empty();
        self.input.clear();
        if self.mode == VimMode::OpPending {
            self.set_mode(self.operator_return);
        }
        pending
    }

    pub fn start_operator(&mut self, command: CommandId, count: Option<u32>, keys: &[String]) {
        self.operator_return = if self.mode == VimMode::Timing {
            VimMode::Timing
        } else {
            VimMode::Normal
        };
        self.input.operator.command = Some(command);
        self.input.operator.count = count;
        self.input.operator.trigger.copy_from(keys);
        self.set_mode(VimMode::OpPending);
    }

    pub fn finish_operator(&mut self) {
        self.input.clear();
        if self.mode == VimMode::OpPending {
            self.set_mode(self.operator_return);
        }
    }

    /// Whether typing goes into text now (a field in insert mode, the
    /// command line): when an input method should be on.
    pub fn takes_text(&self) -> bool {
        match self.mode {
            VimMode::TextInsert | VimMode::CommandLine => true,
            VimMode::Overlay => self.overlay.as_ref().is_some_and(Overlay::takes_text),
            _ => false,
        }
    }

    /// Text typed through an input method, a whole conversion at once
    /// (keys come one character each); dropped unless
    /// [`takes_text`](Self::takes_text).
    pub fn type_text(&mut self, text: &str) {
        if text.is_empty() || !self.takes_text() {
            return;
        }
        if self.mode == VimMode::CommandLine {
            if let Some(line) = self.command_line.as_mut() {
                line.insert_text(text);
            }
        } else if self.mode == VimMode::Overlay {
            let entry = self
                .overlay
                .as_mut()
                .and_then(|o| o.popup.as_mut()?.entry_mut());
            if let Some(line) = entry {
                line.insert_text(text);
            }
        } else if let Some(edit) = self.field_edit.as_mut() {
            edit.insert_text(text);
        }
        self.changes.notify(Topic::OVERLAY);
    }

    pub fn enter_command_line(&mut self) {
        if self.mode != VimMode::CommandLine {
            self.command_line_return = self.mode;
        }
        self.input.clear();
        self.command_line = Some(CommandLineState::default());
        self.set_mode(VimMode::CommandLine);
    }

    /// Closes the prompt and hands back what was typed.
    pub fn leave_command_line(&mut self) -> Option<String> {
        let line = self.command_line.take()?;
        self.set_mode(self.command_line_return);
        Some(line.into_buffer())
    }

    /// Remembers an executed line, dropping an earlier copy of it.
    pub fn remember_command(&mut self, line: &str) {
        if line.trim().is_empty() {
            return;
        }
        self.command_history.retain(|old| old != line);
        self.command_history.push(line.to_owned());
    }

    /// Steps through the history entries that start with what was typed
    /// before stepping (`older` goes back).
    pub fn step_history(&mut self, older: bool) {
        let Some(line) = self.command_line.as_mut() else {
            return;
        };
        if line.history_index.is_none() {
            line.save_for_history();
        }
        let prefix = line.history_saved_buffer.as_str();
        let matches = |entry: &&String| entry.starts_with(prefix);
        let history = &self.command_history;
        let next = match (line.history_index, older) {
            (None, true) => history.iter().rposition(|e| matches(&e)),
            (Some(at), true) => history[..at].iter().rposition(|e| matches(&e)),
            (Some(at), false) => history[at + 1..]
                .iter()
                .position(|e| matches(&e))
                .map(|offset| at + 1 + offset),
            (None, false) => return,
        };
        match next {
            Some(at) => {
                line.history_index = Some(at);
                line.set_buffer(&history[at]);
            }
            None if !older => {
                line.history_index = None;
                let saved = std::mem::take(&mut line.history_saved_buffer);
                line.set_buffer(&saved);
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_fold_digits_and_zero_starts_none() {
        let mut input = InputState::default();
        assert!(!input.push_digit(0, false));
        assert!(input.push_digit(1, false));
        assert!(input.push_digit(0, false));
        assert!(input.push_digit(3, true));
        assert_eq!(input.take_count(), Some(30));
        assert_eq!(input.take_count(), None);
    }

    #[test]
    fn the_key_buffer_reuses_its_slots() {
        let mut keys = KeyBuffer::default();
        keys.push("g");
        keys.push("g");
        keys.clear();
        keys.push("d");
        assert_eq!(keys, *["d"].as_slice());
        assert_eq!(keys.slots.len(), 2);
    }

    #[test]
    fn operators_return_to_where_they_started() {
        let mut editor = Editor::default();
        editor.set_mode(VimMode::Timing);
        editor.start_operator(CommandId::for_tests(3), Some(2), &["d".to_owned()]);
        assert_eq!(editor.mode, VimMode::OpPending);
        assert_eq!(editor.input.operator.trigger, *["d"].as_slice());
        editor.finish_operator();
        assert_eq!(editor.mode, VimMode::Timing);
        assert_eq!(editor.input.operator.command, None);
    }

    #[test]
    fn the_command_line_returns_to_its_mode() {
        let mut editor = Editor::default();
        editor.set_mode(VimMode::Visual);
        editor.enter_command_line();
        editor.command_line.as_mut().unwrap().insert_text("set");
        assert_eq!(editor.leave_command_line().as_deref(), Some("set"));
        assert_eq!(editor.mode, VimMode::Visual);
        assert_eq!(editor.leave_command_line(), None);
    }

    #[test]
    fn history_dedupes_and_steps_by_prefix() {
        let mut editor = Editor::default();
        for line in ["set a", "undo", "set b", "set a", " "] {
            editor.remember_command(line);
        }
        assert_eq!(editor.command_history, ["undo", "set b", "set a"]);
        editor.enter_command_line();
        editor.command_line.as_mut().unwrap().insert_text("set");
        editor.step_history(true);
        assert_eq!(editor.command_line.as_ref().unwrap().buffer(), "set a");
        editor.step_history(true);
        assert_eq!(editor.command_line.as_ref().unwrap().buffer(), "set b");
        editor.step_history(true);
        assert_eq!(editor.command_line.as_ref().unwrap().buffer(), "set b");
        editor.step_history(false);
        editor.step_history(false);
        assert_eq!(editor.command_line.as_ref().unwrap().buffer(), "set");
    }

    #[test]
    fn flash_queues_its_topic() {
        let mut editor = Editor::default();
        editor.flash("hi");
        assert_eq!(editor.changes.take(), Topic::FLASH);
        editor.clear_flash();
        editor.clear_flash();
        assert_eq!(editor.changes.take(), Topic::FLASH);
    }
}
