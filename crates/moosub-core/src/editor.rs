//! The editor's own state, everything but the documents: the `Editor`'s
//! fields and the helpers that touch only them, and the key loop's
//! `DispatchState`.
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

use std::path::Path;
use std::sync::Arc;

use crate::changes::{ChangeBus, Topic};
use crate::cmd::CommandId;
use crate::command_line::CommandLineState;
use crate::document::LineId;
use crate::field_edit::{FieldEdit, FieldName};
use crate::input::macros::MacroRecorder;
use crate::input::repeat::ChangeRecorder;
use crate::jumps::JumpList;
use crate::key_observer::Chord;
use crate::keymap::{Keymap, UserBindings};
use crate::list_popup::ListPopup;
use crate::marks::{ChangeList, Marks};
use crate::overlay::PopupState;
use crate::registers::{ReadOnly, Register, RegisterName, Registers};
use crate::services::Services;
use crate::settings::SettingsStore;
use crate::state::{SearchState, ViewportState, VimMode};

/// How many files [`Editor::recent_files`] keeps.
pub const MAX_RECENT_FILES: usize = 30;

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
    /// The register typed with `"x`, for the command that comes next
    /// (before or after its count). It outlives the keys and counts that
    /// [`clear`](Self::clear) drops, so the command they ran sees it; the
    /// key loop drops it once the key leaves nothing pending.
    pub register: Option<RegisterName>,
    /// A `"` waits for the register's name.
    pub register_prompt: bool,
    /// The register was typed by the key now being handled, and stays.
    pub register_typed: bool,
    /// A command waits for the next key's character as its argument
    /// (`ma`, `` `a ``), see `await_char`.
    pub char_prompt: Option<CharPrompt>,
}

/// The command `await_char` runs with the next key's character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CharPrompt {
    pub command: CommandId,
    pub count: Option<u32>,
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

    /// Whether anything typed waits on more keys: a count, a prefix, an
    /// operator or a register's name.
    pub fn is_pending(&self) -> bool {
        !self.keys.is_empty()
            || self.count.is_some()
            || self.mid_count.is_some()
            || self.operator.command.is_some()
            || self.register_prompt
            || self.char_prompt.is_some()
    }

    pub fn clear(&mut self) {
        self.register_prompt = false;
        self.char_prompt = None;
        self.keys.clear();
        self.count = None;
        self.mid_count = None;
        self.operator.command = None;
        self.operator.count = None;
        self.operator.trigger.clear();
    }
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
    /// What of the selected row `enter` gets.
    pub enter_arg: EnterArg,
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
            enter_arg: EnterArg::LastWord,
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

    /// Runs `command` with the selected row past its mark column on
    /// `<enter>`, for rows whose names have spaces (sound cards).
    #[must_use]
    pub const fn on_enter_row(mut self, command: &'static str) -> Self {
        self.enter = Some(command);
        self.enter_arg = EnterArg::AfterMark;
        self
    }

    /// Runs `command` with the selected row's first word on `<enter>`,
    /// for rows that start with a name (the command palette).
    #[must_use]
    pub const fn on_enter_first_word(mut self, command: &'static str) -> Self {
        self.enter = Some(command);
        self.enter_arg = EnterArg::FirstWord;
        self
    }

    /// The index in `rows` of the selected row, if the filter leaves one.
    pub fn selected_row(&self) -> Option<usize> {
        self.list.selected_row(&self.rows)
    }

    /// What `<enter>` passes its command for the selected row.
    pub fn enter_arg(&self) -> Option<&str> {
        let row = self.rows[self.selected_row()?].as_str();
        match self.enter_arg {
            EnterArg::LastWord => row.split_whitespace().next_back(),
            EnterArg::FirstWord => row.split_whitespace().next(),
            EnterArg::AfterMark => row.get(2..).filter(|rest| !rest.is_empty()),
        }
    }
}

/// What of the selected row an [`Overlay`]'s `<enter>` command gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnterArg {
    /// Its last word (a theme's name after its `*` mark).
    LastWord,
    /// Its first word (a command's name before its keys).
    FirstWord,
    /// All of it past the two-column mark (`* ` or two spaces).
    AfterMark,
}

/// The modal UI state: where the keys go and what they have typed so far.
#[derive(Debug, Default)]
pub struct Modal {
    pub mode: VimMode,
    pub input: InputState,
    /// The keys typed since the last finished chord, for the
    /// [`KeyObserver`](crate::key_observer::KeyObserver).
    pub chord: Chord,
    /// Where `finish_operator` returns to (timing mode keeps its own).
    pub operator_return: VimMode,
    /// Where leaving the command line returns to.
    pub command_line_return: VimMode,
    pub command_line: Option<CommandLineState>,
    /// The text being typed into a line's field (Python's `field_edit`).
    pub field_edit: Option<FieldEdit>,
    /// The field normal mode edits on the current line (Python's
    /// `Editor.normal_field`), see [`crate::merged_edit`].
    pub normal_field: FieldName,
    pub overlay: Option<Overlay>,
    /// What `<c-t>` keeps aside while its one timing-mode key runs.
    pub timing_once: Option<TimingOnce>,
    /// `normal_once` (vim's insert-mode `<c-o>`): insert mode waits for
    /// one text-normal command to run, then comes back.
    pub normal_once: bool,
    /// Whether `\` turned autoglue off for the next command.
    pub unglued: Unglued,
    /// The keys of the last change, for `repeat_change`.
    pub repeat: ChangeRecorder,
    /// The macros recorded and the one recording, for `record_macro`.
    pub macros: MacroRecorder,
    /// Whether the last visual mode left was the lines' (`V`) rather
    /// than a field's (`v`), so `gv` in the field knows which to bring
    /// back.
    pub lines_visual_last: bool,
}

impl Modal {
    /// Whether the keys work on the timing: in timing mode, or on the
    /// command line or in an operator started from it.
    pub fn is_timing(&self) -> bool {
        let mode = match self.mode {
            VimMode::CommandLine => self.command_line_return,
            VimMode::OpPending => self.operator_return,
            mode => mode,
        };
        mode == VimMode::Timing
    }
}

/// The mode and field edit (cursor and all) `timing_once` goes back to
/// once its key has run (Python's `Editor._timing_once`).
#[derive(Debug)]
pub struct TimingOnce {
    pub mode: VimMode,
    pub field_edit: Option<FieldEdit>,
}

/// Where `unglue_next` (`\`) is: armed by its own key, active for the
/// next command, then off again (Python's `Editor._unglued`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Unglued {
    #[default]
    Off,
    Armed,
    Active,
}

/// The splitter steps `:resize_pane` asked for and the frontend has not
/// taken yet.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PaneResize {
    /// The media row (the video and the spectrogram) over the grid.
    pub media: i64,
    /// The video over the spectrogram.
    pub video: i64,
}

/// The last `:s`, for `:s` and `:&` with no pattern, `~` in a
/// replacement, `&` and `g&`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastSubstitute {
    pub pattern: String,
    /// As typed, with its `~` already replaced.
    pub replacement: String,
    /// Of `g`, `i` and `I`, the ones `&&` keeps.
    pub flags: String,
}

#[derive(Debug, Default)]
pub struct Editor {
    /// What the keyboard is in the middle of: the mode, the pending keys,
    /// the command line, the field being typed into, the popup.
    pub modal: Modal,
    /// Vim's registers, which yanks and deletes fill and pastes read.
    pub registers: Registers,
    /// The spots marks name, see [`crate::marks`].
    pub marks: Marks,
    /// Where the changes were, for `change_older` and `change_newer`.
    pub change_list: ChangeList,
    /// The lines jumps left, for `jump_older` and `jump_newer`.
    pub jumps: JumpList,
    pub command_history: Vec<String>,
    /// What was searched for with `/` and `?`, oldest first.
    pub search_history: Vec<String>,
    /// The files documents were opened from or saved as, oldest first,
    /// at most [`MAX_RECENT_FILES`].
    pub recent_files: Vec<String>,
    /// Bumped whenever a line is added to any history (the recent files
    /// too), so the frontend knows when to save them.
    pub history_generation: u64,
    pub flash: Option<String>,
    /// The installed font families, for the frontend to fill in: the
    /// style edit popup's `<c-a>`/`<c-x>` cycle the font name through them.
    pub installed_fonts: Vec<String>,
    pub viewport: ViewportState,
    pub search: SearchState,
    pub last_substitute: Option<LastSubstitute>,
    pub quit_requested: bool,
    /// `:fit_video` asked the frontend to size the video pane to the
    /// picture; the frontend clears it.
    pub fit_video_requested: bool,
    /// `:resize_pane` asked the frontend to move a splitter: the steps
    /// the media row grows over the grid (`media`) and the video over
    /// the spectrogram (`video`), negative to shrink; the frontend takes
    /// them.
    pub pane_resize_requested: PaneResize,
    /// `:toggle_fullscreen` asked the frontend to switch the window in or
    /// out of fullscreen; the frontend clears it.
    pub fullscreen_toggle_requested: bool,
    /// The karaoke syllable boundary picked (`sl`, `sh`): the line it is
    /// on, by id, and which boundary, 0 being between the first two
    /// syllables. Python keys it by document and line index; an id says
    /// both and survives lines inserted above.
    pub karaoke_boundary: Option<(LineId, usize)>,
    pub settings: SettingsStore,
    pub changes: ChangeBus,
    /// The key bindings [`dispatch_key`](crate::input::dispatch_key)
    /// reads. Shared with the dispatch running a key, so a command a key
    /// runs (`:bind`) changes a copy ([`Arc::make_mut`]) and the dispatch
    /// keeps reading the bindings it started with.
    pub keymap: Arc<Keymap>,
    /// The user's bindings file, which `:bind` and `:unbind` write to.
    pub user_bindings: Option<UserBindings>,
    /// What the process exits with once the frontend has quit (`:cquit`).
    pub exit_code: i32,
    /// While set, every message flashed is also kept here, oldest first:
    /// the headless runner's record of what a command said.
    pub flash_log: Option<Vec<String>>,
    /// The media backend, the checkers, the jobs and the trust list.
    pub services: Services,
    /// The active document's `UndoHistory::content_version` mixed with its
    /// key (so no two documents share one), as of the last command run
    /// (commands don't see the history): what the whole-document problem
    /// checkers' cached answers go stale with.
    pub content_version: u64,
}

impl Editor {
    pub fn new(settings: SettingsStore) -> Self {
        Self {
            settings,
            ..Self::default()
        }
    }

    /// The register the running command is for: the one typed with `"`,
    /// or the unnamed one.
    pub fn register(&self) -> RegisterName {
        self.modal.input.register.unwrap_or_default()
    }

    /// What [`register`](Self::register) holds, for a paste.
    pub fn register_content(&self) -> &Register {
        self.registers.get(self.register())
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

    /// Leaves for normal mode, closing the prompt and any popup and
    /// dropping what was half typed: Python's `enter_normal_mode`. The
    /// field edit is kept (unwritten typing is the caller's to commit); the
    /// next [`Core::sync_merged_edit`](crate::session::Core::sync_merged_edit) reopens it as normal mode's edit of
    /// the current line, or leaves the grid's normal mode when there are
    /// no lines.
    pub fn enter_normal_mode(&mut self) {
        self.modal.command_line = None;
        self.modal.overlay = None;
        self.modal.input.clear();
        self.set_mode(VimMode::Normal);
    }

    /// Leaves for the field editor's insert mode as Python's
    /// `enter_text_insert_mode` does: closing the prompt and any popup and
    /// dropping half-typed keys.
    pub fn enter_text_insert_mode(&mut self) {
        self.modal.command_line = None;
        self.modal.overlay = None;
        self.modal.input.clear();
        self.set_mode(VimMode::TextInsert);
    }

    /// Shows `overlay` over the grid, as its own mode.
    pub fn enter_overlay_mode(&mut self, overlay: Overlay) {
        self.modal.input.clear();
        self.modal.overlay = Some(overlay);
        self.set_mode(VimMode::Overlay);
    }

    /// Closes the popup: back to the one it was opened from if there is
    /// one, else to normal mode.
    pub fn exit_overlay_mode(&mut self) {
        self.modal.input.clear();
        match self.modal.overlay.take().and_then(|overlay| overlay.parent) {
            Some(parent) => {
                self.modal.overlay = Some(*parent);
                self.set_mode(VimMode::Overlay);
            }
            None => self.set_mode(VimMode::Normal),
        }
    }

    /// Whether a boundary move takes a glued neighbour along now: the
    /// `timing_autoglue` setting, unless `unglue_next` turned it off.
    pub fn autoglue(&self) -> bool {
        self.settings.timing_autoglue && self.modal.unglued == Unglued::Off
    }

    pub fn set_mode(&mut self, mode: VimMode) {
        // insert mode entered afresh repeats nothing and overwrites
        // nothing until `enter_insert` says so (`3i`, `R`)
        if mode == VimMode::TextInsert
            && self.modal.mode != mode
            && let Some(edit) = self.modal.field_edit.as_mut()
        {
            edit.insert_repeat = None;
            edit.replaced = None;
        }
        if self.modal.mode != mode {
            if mode == VimMode::TextInsert {
                self.registers.begin_insert();
            } else if self.modal.mode == VimMode::TextInsert {
                self.registers.end_insert();
            }
            match self.modal.mode {
                VimMode::Visual => self.modal.lines_visual_last = true,
                VimMode::TextVisual => self.modal.lines_visual_last = false,
                _ => {}
            }
            self.modal.mode = mode;
            self.changes.notify(Topic::MODE | Topic::OVERLAY);
        }
    }

    /// Drops half-typed keys, counts and a pending operator, leaving
    /// operator-pending mode for where the operator started; `false` when
    /// nothing was pending.
    pub fn cancel_pending_input(&mut self) -> bool {
        if self.modal.unglued != Unglued::Off {
            self.modal.unglued = Unglued::Off;
            self.modal.input.clear();
            return true;
        }
        let input = &self.modal.input;
        let pending = self.modal.mode == VimMode::OpPending
            || input.count.is_some()
            || input.mid_count.is_some()
            || !input.keys.is_empty()
            || input.register.is_some()
            || input.register_prompt
            || input.char_prompt.is_some();
        self.modal.input.clear();
        self.modal.input.register = None;
        if self.modal.mode == VimMode::OpPending {
            self.set_mode(self.modal.operator_return);
        }
        pending
    }

    pub fn start_operator(&mut self, command: CommandId, count: Option<u32>, keys: &[String]) {
        self.modal.operator_return = if self.modal.mode == VimMode::Timing {
            VimMode::Timing
        } else {
            VimMode::Normal
        };
        self.modal.input.operator.command = Some(command);
        self.modal.input.operator.count = count;
        self.modal.input.operator.trigger.copy_from(keys);
        self.set_mode(VimMode::OpPending);
    }

    pub fn finish_operator(&mut self) {
        self.modal.input.clear();
        if self.modal.mode == VimMode::OpPending {
            self.set_mode(self.modal.operator_return);
        }
    }

    /// Whether typing goes into text now (a field in insert mode, the
    /// command line): when an input method should be on.
    pub fn takes_text(&self) -> bool {
        match self.modal.mode {
            VimMode::TextInsert | VimMode::CommandLine => true,
            VimMode::Overlay => self.modal.overlay.as_ref().is_some_and(Overlay::takes_text),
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
        self.modal.repeat.push_text(text);
        self.modal.macros.push_text(text);
        if self.modal.mode == VimMode::TextInsert {
            self.registers.type_insert(text);
        }
        if self.modal.mode == VimMode::CommandLine {
            if let Some(line) = self.modal.command_line.as_mut() {
                line.insert_text(text);
            }
        } else if self.modal.mode == VimMode::Overlay {
            let entry = self
                .modal
                .overlay
                .as_mut()
                .and_then(|o| o.popup.as_mut()?.entry_mut());
            if let Some(line) = entry {
                line.insert_text(text);
            }
        } else if let Some(edit) = self.modal.field_edit.as_mut() {
            edit.insert_text(text);
        }
        self.changes.notify(Topic::OVERLAY);
    }

    pub fn enter_command_line(&mut self) {
        if self.modal.mode != VimMode::CommandLine {
            self.modal.command_line_return = self.modal.mode;
        }
        self.modal.input.clear();
        self.modal.command_line = Some(CommandLineState::default());
        self.set_mode(VimMode::CommandLine);
    }

    /// Opens the `/` (or, `backward`, `?`) prompt to search for what is
    /// typed. Python's `enter_search_mode`: the field edit closes (the
    /// caller writes it back first) and the search returns to normal mode.
    /// From text normal mode the edit stays open, so the search starts
    /// from the text cursor and comes back to it. `count` goes to that
    /// match (`3/foo`).
    pub fn enter_search(&mut self, backward: bool, count: Option<u32>) {
        if self.modal.mode == VimMode::TextNormal {
            self.modal.command_line_return = VimMode::TextNormal;
        } else {
            self.modal.command_line_return = VimMode::Normal;
            self.modal.field_edit = None;
        }
        self.modal.overlay = None;
        self.modal.input.clear();
        let mut line = CommandLineState::new(if backward { "?" } else { "/" });
        line.count = count;
        self.modal.command_line = Some(line);
        self.set_mode(VimMode::CommandLine);
    }

    /// Closes the prompt and hands back what was typed.
    pub fn leave_command_line(&mut self) -> Option<String> {
        let line = self.modal.command_line.take()?;
        self.set_mode(self.modal.command_line_return);
        Some(line.into_buffer())
    }

    /// Remembers an executed line, dropping an earlier copy of it.
    pub fn remember_command(&mut self, line: &str) {
        self.registers.set_read_only(ReadOnly::Ex, line);
        if remember(&mut self.command_history, line) {
            self.history_generation += 1;
        }
    }

    /// Remembers a search, dropping an earlier copy of it.
    pub fn remember_search(&mut self, query: &str) {
        self.registers.set_read_only(ReadOnly::Search, query);
        if remember(&mut self.search_history, query) {
            self.history_generation += 1;
        }
    }

    /// Puts `path` last in the recent files, as an absolute path; one
    /// that is not UTF-8 is left out (the history file is JSON text).
    pub fn remember_file(&mut self, path: &Path) {
        let Some(path) = std::path::absolute(path)
            .ok()
            .and_then(|path| path.to_str().map(str::to_owned))
        else {
            return;
        };
        if remember(&mut self.recent_files, &path) {
            let excess = self.recent_files.len().saturating_sub(MAX_RECENT_FILES);
            self.recent_files.drain(..excess);
            self.history_generation += 1;
        }
    }

    /// Steps through the history entries that start with what was typed
    /// before stepping (`older` goes back).
    pub fn step_history(&mut self, older: bool) {
        self.step_history_by(older, true);
    }

    /// [`step_history`](Self::step_history), or with `filtered` false
    /// through every entry, typed prefix or not (`<c-p>`, `<c-n>`).
    pub fn step_history_by(&mut self, older: bool, filtered: bool) {
        let Some(line) = self.modal.command_line.as_mut() else {
            return;
        };
        if line.history_index.is_none() {
            line.save_for_history();
        }
        let prefix = line.history_saved_buffer.as_str();
        let matches = |entry: &&String| !filtered || entry.starts_with(prefix);
        let history = if line.is_search() {
            &self.search_history
        } else {
            &self.command_history
        };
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

/// Appends `line` to `history`, dropping an earlier copy; a blank line
/// is not kept.
/// Whether `history` changed: not for a blank line or the last one again.
fn remember(history: &mut Vec<String>, line: &str) -> bool {
    if line.trim().is_empty() || history.last().is_some_and(|last| last == line) {
        return false;
    }
    history.retain(|old| old != line);
    history.push(line.to_owned());
    true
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
        assert_eq!(editor.modal.mode, VimMode::OpPending);
        assert_eq!(editor.modal.input.operator.trigger, *["d"].as_slice());
        editor.finish_operator();
        assert_eq!(editor.modal.mode, VimMode::Timing);
        assert_eq!(editor.modal.input.operator.command, None);
    }

    #[test]
    fn the_command_line_returns_to_its_mode() {
        let mut editor = Editor::default();
        editor.set_mode(VimMode::Visual);
        editor.enter_command_line();
        editor
            .modal
            .command_line
            .as_mut()
            .unwrap()
            .insert_text("set");
        assert_eq!(editor.leave_command_line().as_deref(), Some("set"));
        assert_eq!(editor.modal.mode, VimMode::Visual);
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
        editor
            .modal
            .command_line
            .as_mut()
            .unwrap()
            .insert_text("set");
        editor.step_history(true);
        assert_eq!(
            editor.modal.command_line.as_ref().unwrap().buffer(),
            "set a"
        );
        editor.step_history(true);
        assert_eq!(
            editor.modal.command_line.as_ref().unwrap().buffer(),
            "set b"
        );
        editor.step_history(true);
        assert_eq!(
            editor.modal.command_line.as_ref().unwrap().buffer(),
            "set b"
        );
        editor.step_history(false);
        editor.step_history(false);
        assert_eq!(editor.modal.command_line.as_ref().unwrap().buffer(), "set");
    }

    #[test]
    fn unfiltered_history_steps_through_every_entry() {
        let mut editor = Editor::default();
        for line in ["undo", "set b", "set a"] {
            editor.remember_command(line);
        }
        editor.enter_command_line();
        editor
            .modal
            .command_line
            .as_mut()
            .unwrap()
            .insert_text("set");
        let buffer = |editor: &Editor| {
            editor
                .modal
                .command_line
                .as_ref()
                .unwrap()
                .buffer()
                .to_owned()
        };
        for expected in ["set a", "set b", "undo"] {
            editor.step_history_by(true, false);
            assert_eq!(buffer(&editor), expected);
        }
        for _ in 0..3 {
            editor.step_history_by(false, false);
        }
        assert_eq!(buffer(&editor), "set");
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

    #[test]
    fn remember_file_moves_a_file_last_and_keeps_the_newest() {
        let mut editor = Editor::default();
        editor.remember_file(Path::new("/subs/a.moo"));
        editor.remember_file(Path::new("/subs/b.moo"));
        editor.remember_file(Path::new("/subs/a.moo"));
        assert_eq!(editor.recent_files, ["/subs/b.moo", "/subs/a.moo"]);
        let generation = editor.history_generation;
        editor.remember_file(Path::new("/subs/a.moo"));
        assert_eq!(editor.history_generation, generation);
        for n in 0..MAX_RECENT_FILES {
            editor.remember_file(Path::new(&format!("/subs/{n}.moo")));
        }
        assert_eq!(editor.recent_files.len(), MAX_RECENT_FILES);
        assert_eq!(editor.recent_files[0], "/subs/0.moo");
    }

    #[test]
    fn remember_file_makes_a_relative_path_absolute() {
        let mut editor = Editor::default();
        editor.remember_file(Path::new("ep.moo"));
        assert!(Path::new(&editor.recent_files[0]).is_absolute());
        assert!(editor.recent_files[0].ends_with("ep.moo"));
    }
}
