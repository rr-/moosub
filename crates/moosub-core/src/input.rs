//! Turning key presses into commands.
//!
//! [`dispatch_key`] takes one key token (as [`crate::keymap`] spells
//! them: `j`, `<esc>`, `<c-r>`) and looks it up in the keymap's trie for
//! the editor's mode, together with the keys typed before it, which wait
//! in [`InputState`] while they are a prefix of
//! a longer binding. Counts are typed before a binding (`3j`), after an
//! operator (`d3j`, multiplied with the operator's) or after a prefix key
//! (`S2.`). A binding of mode `any` answers a single key in every mode
//! that does not bind that key itself.
//!
//! - normal, timing and visual mode run what the keys are bound to: a
//!   command runs, a motion moves the cursor (in visual mode it extends
//!   the selection), an operator waits in operator-pending mode;
//! - operator-pending mode takes a normal-mode motion and runs the
//!   operator up to where it goes, or the operator's own keys again for
//!   the doubled form (`dd`); `<esc>` drops it;
//! - command-line mode runs its bindings and types any other single
//!   character into the prompt.
//!
//! Everything runs through [`cmd::run`] and [`cmd::run_operator`], so a
//! key is at most one undo step, and a key that resolves to a motion
//! allocates nothing once the key buffer has grown (measured in
//! `tests/memory/cmd.rs`).
//!
//! Differences from Python: the dispatch state lives in the editor
//! ([`Modal::input`](crate::editor::Modal::input)), the keymap is the
//! editor's ([`Editor::keymap`](crate::editor::Editor::keymap)) and the
//! registry is passed in, so there is no `KeyDispatcher` object; the
//! glue commands `move`, `move_visual`, `start_operator` and
//! `apply_operator` are calls here instead of registered commands. A
//! failing command's error comes back to the caller to flash; a bound
//! sequence stops at its first failing step. Not ported yet: overlay
//! popups' own keys (an overlay only closes on `<esc>` or `q`) and the
//! usage log.

use std::sync::Arc;

use crate::changes::{Snapshot, Topic};
use crate::cmd::field_base::replace_pending;
use crate::cmd::{self, Argv, CommandError, CommandId, CommandResult, Registry, Span};
use crate::command_line::CURSOR_WORD;
use crate::document::subs_query::ensure_visual_selection;
use crate::editor::{CharPrompt, InputState};
use crate::field_edit::FieldEdit;
use crate::key_observer::KeyPress;
use crate::keymap::{Binding, CommandKind, Keymap, Mode, literal_key, unwrap_move};
use crate::marks;
use crate::registers::RegisterName;
use crate::session::Core;
use crate::state::VimMode;

/// Feeds one key press to the editor.
pub fn dispatch_key(core: &mut Core, registry: &Registry, key: &str) -> CommandResult {
    // the keymap holds `<` itself, the frontend may send it as `<lt>`
    let key = literal_key(key);
    // a second handle, not a borrow of the editor: the command a key runs
    // may change the keymap (`:bind`)
    let keymap = Arc::clone(&core.editor.keymap);
    // the current line may have changed outside a key (a click, a plugin):
    // the key goes to the edit on the line that is current
    core.sync_merged_edit();
    if let Some(edit) = core.editor.modal.field_edit.as_mut() {
        edit.sync_search(&core.editor.search);
    }
    repeat::before_key(core, key);
    core.editor.modal.macros.push_key(key);
    let before = Snapshot::take(core);
    let marks_before = marks::before_key(core);
    let mode = core.editor.modal.mode.keymap_mode();
    let ran = core.editor.modal.chord.ran_count();
    let mut input = Input {
        core,
        registry,
        keymap: &keymap,
    };
    let result = if input.core.editor.modal.timing_once.is_some() && key == "<esc>" {
        once::cancel(input.core);
        Ok(())
    } else if input.core.editor.modal.normal_once && key == "<esc>" {
        once::settle_normal_once(&mut input.core.editor, key);
        Ok(())
    } else {
        let normal_once = input.core.editor.modal.normal_once;
        let once = input.core.editor.modal.timing_once.is_some();
        let result = input.key(key);
        settle_register(&mut input.core.editor.modal.input);
        once::settle_unglued(&mut input.core.editor);
        if once && !once::pending(&input.core.editor) {
            once::leave(input.core);
        }
        if normal_once {
            once::settle_normal_once(&mut input.core.editor, key);
        }
        result
    };
    input.core.sync_merged_edit();
    marks::after_key(input.core, &marks_before);
    repeat::after_key(input.core);
    macros::after_key(input.core);
    before.announce(input.core);
    // only gathered while someone listens: a key allocates nothing
    if let Some(observer) = input.core.editor.services.key_observer.clone() {
        let bound = input.core.editor.modal.chord.ran_count() > ran;
        input.core.editor.modal.chord.push_key(mode, key, bound);
        if let Some(press) = finished_chord(input.core) {
            observer.pressed(&press);
        }
    }
    result
}

/// The chord the keys typed so far add up to, once they leave nothing
/// waiting for more keys.
fn finished_chord(core: &mut Core) -> Option<KeyPress> {
    if waiting(core) {
        return None;
    }
    // absolute, so a file opened from another directory is still the
    // same document to the log
    let document = core
        .documents
        .active()
        .and_then(|open| open.document.source_path.as_deref())
        .map(|path| std::path::absolute(path).unwrap_or_else(|_| path.to_owned()));
    core.editor.modal.chord.finish(document)
}

/// Whether the keys typed so far wait for more: a count, a register, a
/// prefix, an operator, or a find or replace for its character.
fn waiting(core: &Core) -> bool {
    let modal = &core.editor.modal;
    modal.input.is_pending()
        || modal.input.register.is_some()
        || modal
            .field_edit
            .as_ref()
            .is_some_and(|edit| edit.has_pending_find() || edit.has_pending_replace())
}

pub mod macros;
mod once;
mod popup;
pub mod repeat;

struct Input<'a> {
    core: &'a mut Core,
    registry: &'a Registry,
    keymap: &'a Keymap,
}

/// The digit a key types, if it is one.
fn digit(key: &str) -> Option<u32> {
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => c.to_digit(10),
        _ => None,
    }
}

fn is_char(key: &str) -> bool {
    single_char(key).is_some()
}

/// The character a key types, if it is one.
fn single_char(key: &str) -> Option<char> {
    let mut chars = key.chars();
    chars.next().filter(|_| chars.next().is_none())
}

/// The character a named key stands for, for a command waiting for one
/// (`<c-v><tab>` types a tab, `m<lt>` sets mark `<`).
fn named_char(key: &str) -> Option<char> {
    match key {
        "<tab>" => Some('\t'),
        "<enter>" => Some('\n'),
        "<space>" => Some(' '),
        "<lt>" => Some('<'),
        "<gt>" => Some('>'),
        "<bar>" => Some('|'),
        _ => None,
    }
}

/// Whether `mode` edits a field.
const fn is_text(mode: VimMode) -> bool {
    matches!(
        mode,
        VimMode::TextNormal | VimMode::TextInsert | VimMode::TextVisual
    )
}

/// Whether a binding runs `await_char` for a motion on the lines
/// (`` `{a-z} ``), which may follow an operator.
fn awaits_motion(registry: &Registry, target: &str, args: &[String]) -> bool {
    target == "await_char"
        && args
            .first()
            .and_then(|motion| registry.resolve(motion))
            .is_some_and(|id| {
                let handler = &registry.entry(id).handler;
                handler.kind() == CommandKind::Motion && !handler.is_field_motion()
            })
}

/// Two counts typed around an operator multiply (`2d3w`).
fn resolve_count(operator: Option<u32>, motion: Option<u32>) -> Option<u32> {
    match (operator, motion) {
        (None, count) | (count, None) => count,
        (Some(a), Some(b)) => Some(a.saturating_mul(b)),
    }
}

/// A register typed with `"` is for the one command that runs next: once
/// a key leaves nothing waiting (the command ran, or the keys were
/// dropped) it is forgotten. The key that typed it keeps it.
fn settle_register(input: &mut InputState) {
    let typed = std::mem::take(&mut input.register_typed);
    if !typed && !input.is_pending() {
        input.register = None;
    }
}

/// Drops the keys and counts typed so far, but not a waiting operator.
fn clear_partial(input: &mut InputState) {
    input.register_prompt = false;
    input.keys.clear();
    input.count = None;
    input.mid_count = None;
}

/// The field motions that fail (beep, in vim) when they leave the cursor
/// where it was: they stop a macro.
const FAILS_STANDING_STILL: [&str; 5] = ["char", "word", "big_word", "word_end", "big_word_end"];

impl Input<'_> {
    /// The subtitle and the offset of the text cursor.
    fn text_place(&self) -> Option<(usize, usize)> {
        let edit = self.core.editor.modal.field_edit.as_ref()?;
        Some((edit.subtitle_index, edit.cursor()))
    }

    fn key(&mut self, key: &str) -> CommandResult {
        let mode = self.core.editor.modal.mode;
        match mode {
            VimMode::CommandLine => return self.command_line(key),
            VimMode::Overlay => return self.overlay(key),
            VimMode::TextInsert => return self.text_insert(key),
            VimMode::TextNormal | VimMode::TextVisual => {}
            VimMode::Normal | VimMode::Timing | VimMode::Visual | VimMode::OpPending => {
                // like vim's <esc>: a half-typed count, prefix or operator
                // is dropped first, and only a bare <esc> leaves the mode
                if key == "<esc>" && self.core.editor.cancel_pending_input() {
                    return Ok(());
                }
            }
        }
        if let Some(result) = self.global(key) {
            return result;
        }
        if is_text(mode) {
            let result = self.text_normal(key);
            // whatever the key did, normal mode's cursor ends on a
            // character, never past the last one (vim's `$ daw`, `e`),
            // but for insert mode's <c-o> (`<c-o>$`)
            let editor = &mut self.core.editor;
            if editor.modal.mode == VimMode::TextNormal
                && !editor.modal.normal_once
                && let Some(edit) = editor.modal.field_edit.as_mut()
            {
                edit.clamp_cursor_for_normal_mode();
            }
            result
        } else {
            self.normal_like(key)
        }
    }

    /// Records that the chord ran `binding`, for the key observer.
    fn ran(&mut self, binding: &Binding) {
        let editor = &mut self.core.editor;
        if editor.services.key_observer.is_some() {
            editor.modal.chord.ran(binding);
        }
    }

    fn resolve(&self, name: &str) -> Result<CommandId, CommandError> {
        self.registry
            .resolve(name)
            .ok_or_else(|| CommandError::Unknown(name.to_owned()))
    }

    /// Runs a binding's command as a plain command.
    fn run(&mut self, target: &str, count: Option<u32>, args: &[String]) -> CommandResult {
        // `move <motion>`: a motion run as a command moves the cursor
        let (target, args) = unwrap_move(target, args).unwrap_or((target, args));
        let id = self.resolve(target)?;
        cmd::run(self.core, self.registry, id, count, Argv::Words(args))
    }

    /// A binding of mode `any` for this single key, unless the mode binds
    /// the key itself. The command line and text insert look `any` up only
    /// here, so its sequences, which would hold the typed text back, are
    /// not theirs; the other modes take them with their own sequences.
    fn global(&mut self, key: &str) -> Option<CommandResult> {
        let mode = self.core.editor.modal.mode.keymap_mode();
        let keymap = self.keymap;
        let binding = keymap.get(mode, &[key])?;
        let Binding::Command {
            mode: Mode::Any,
            target,
            args,
            ..
        } = binding
        else {
            return None;
        };
        self.ran(binding);
        let input = &mut self.core.editor.modal.input;
        let count = input.take_count();
        input.keys.clear();
        Some(self.run(target, count, args))
    }

    fn command_line(&mut self, key: &str) -> CommandResult {
        // `<c-r><c-w>`: the register prompt takes the key as a character
        let key = if key == "<c-w>" && self.core.editor.modal.input.char_prompt.is_some() {
            CURSOR_WORD
        } else {
            key
        };
        if let Some(result) = self.char_prompt_key(key) {
            return result;
        }
        let keymap = self.keymap;
        if let Some(binding @ Binding::Command { target, args, .. }) =
            keymap.get_exact(Mode::CommandLine, &[key])
        {
            self.ran(binding);
            let input = &mut self.core.editor.modal.input;
            let count = input.take_count();
            input.keys.clear();
            return self.run(target, count, args);
        }
        if is_char(key) {
            if let Some(line) = self.core.editor.modal.command_line.as_mut() {
                line.insert_text(key);
            }
            return Ok(());
        }
        self.global(key).unwrap_or(Ok(()))
    }

    fn overlay(&mut self, key: &str) -> CommandResult {
        // any key may move the list or change a popup's state, which
        // nothing else announces: the popups follow the overlay topic
        self.core.editor.changes.notify(Topic::OVERLAY);
        if let Some(result) = self.popup_key(key) {
            return result;
        }
        let keymap = self.keymap;
        if let Some(binding @ Binding::Command { target, args, .. }) =
            keymap.get_exact(Mode::Overlay, &[key])
        {
            self.ran(binding);
            let count = self.core.editor.modal.input.take_count();
            self.core.editor.modal.input.keys.clear();
            return self.run(target, count, args);
        }
        let editor = &mut self.core.editor;
        let scrolloff = usize::try_from(editor.settings.scrolloff).unwrap_or(0);
        let Some(overlay) = editor.modal.overlay.as_mut() else {
            return Ok(());
        };
        // `<enter>` on a filter being typed keeps it and, where the popup
        // has a command for it, picks the row at once (the palette)
        let picks = key == "<enter>" && overlay.list.filtering && overlay.enter.is_some();
        if overlay.list.handle_filter_key(key) && !picks {
            return Ok(());
        }
        let rows = overlay.list.visible_count(&overlay.rows);
        if overlay.list.handle_navigation_key(key, rows) {
            overlay.list.scroll_to_selected(rows, scrolloff);
            return Ok(());
        }
        match key {
            "<enter>" => {
                let command = overlay.enter;
                if let (Some(command), Some(word)) = (command, overlay.enter_arg()) {
                    let args = [word.to_owned()];
                    return self.run(command, None, &args);
                }
            }
            "<esc>" | "q" => editor.exit_overlay_mode(),
            _ => {}
        }
        Ok(())
    }

    /// Text insert mode: a pending `<c-r>` takes the key first, then its
    /// own bindings, else the key is typed into the field.
    fn text_insert(&mut self, key: &str) -> CommandResult {
        if let Some(result) = self.char_prompt_key(key) {
            return result;
        }
        let keymap = self.keymap;
        if let Some(binding) = keymap.get_exact(Mode::TextInsert, &[key]) {
            if key == "<backspace>" {
                self.core.editor.registers.backspace_insert();
            }
            return self.binding(binding);
        }
        let editor = &mut self.core.editor;
        let Some(edit) = editor.modal.field_edit.as_mut() else {
            return self.global(key).unwrap_or(Ok(()));
        };
        if key == "<enter>" {
            edit.insert_newline();
            editor.registers.type_insert("\n");
        } else if is_char(key) {
            edit.insert_text(key);
            editor.registers.type_insert(key);
        } else {
            return self.global(key).unwrap_or(Ok(()));
        }
        editor.changes.notify(Topic::OVERLAY);
        Ok(())
    }

    /// Text normal and text visual mode: a pending `r` or find takes the
    /// key first, then the keys run their binding, an operator waiting
    /// for a field motion (`dw`, `d3w`, `dfx`) or its own keys (`dd`,
    /// `guu`).
    fn text_normal(&mut self, key: &str) -> CommandResult {
        let editor = &mut self.core.editor;
        editor.changes.notify(Topic::OVERLAY);
        if editor.modal.field_edit.is_none() {
            return Ok(());
        }
        if let Some(result) = self.char_prompt_key(key) {
            return result;
        }
        let editor = &mut self.core.editor;
        let Some(edit) = editor.modal.field_edit.as_mut() else {
            return Ok(());
        };
        if key == "<esc>" && edit.cancel_pending() {
            editor.modal.input.clear();
            return Ok(());
        }
        // a named key (`r<cr>`, `f<tab>`) is a character only for a command waiting for one
        let waiting = edit.has_pending_find() || edit.has_pending_replace();
        if let Some(character) = single_char(key).or_else(|| named_char(key).filter(|_| waiting)) {
            if edit.has_pending_replace() && replace_pending(self.core, character) {
                return Ok(());
            }
            if self.find_for_operator(character)? {
                return Ok(());
            }
            if let Some(edit) = self.core.editor.modal.field_edit.as_mut()
                && edit.handle_find(character)
            {
                return Ok(());
            }
        }
        if self.register_key(key) || self.count(key) {
            return Ok(());
        }
        let keymap = self.keymap;
        let input = &mut self.core.editor.modal.input;
        input.keys.push(key);
        let mode = self.core.editor.modal.mode.keymap_mode();
        if input.operator.command.is_some() {
            return self.text_operator(mode);
        }
        let keys = input.keys.as_slice();
        // an `any` sequence (`<c-w>+`) where the mode binds none; its
        // single keys ran in `global`
        if let Some(binding) = keymap
            .get_exact(mode, keys)
            .or_else(|| keymap.get_any(keys))
        {
            return self.binding(binding);
        }
        if !keymap.is_prefix(mode, keys) {
            clear_partial(input);
        }
        Ok(())
    }

    /// The character a find waits for, after an operator (`dfx`): the
    /// operator runs up to it. `false` when no operator waits on a find.
    fn find_for_operator(&mut self, character: char) -> Result<bool, CommandError> {
        let editor = &mut self.core.editor;
        let Some(operator) = editor.modal.input.operator.command else {
            return Ok(false);
        };
        let Some((motion, find_count, direction)) = editor
            .modal
            .field_edit
            .as_mut()
            .and_then(FieldEdit::take_pending_find)
        else {
            return Ok(false);
        };
        let count = resolve_count(editor.modal.input.operator.count, Some(find_count));
        editor.modal.input.clear();
        let motion = self.resolve(motion)?;
        let mut buffer = [0; 4];
        let words = [direction, &*character.encode_utf8(&mut buffer)];
        cmd::apply_field_operator(
            self.core,
            self.registry,
            operator,
            motion,
            count,
            Argv::Strs(&words),
        )?;
        Ok(true)
    }

    /// The keys after a field operator: its own keys again, a field
    /// motion to run it on, or a prefix of one.
    fn text_operator(&mut self, mode: Mode) -> CommandResult {
        let keymap = self.keymap;
        let input = &mut self.core.editor.modal.input;
        let Some(operator) = input.operator.command else {
            return Ok(());
        };
        let keys = input.keys.as_slice();
        let trigger = input.operator.trigger.as_slice();
        // the doubled form: `dd`, and for a two-key operator both `gugu`
        // and vim's short `guu`
        if keys == trigger || (trigger.len() > 1 && keys == &trigger[trigger.len() - 1..]) {
            let doubled: Vec<String> = trigger.iter().chain(keys).cloned().collect();
            let count = resolve_count(input.operator.count, input.take_count());
            input.clear();
            let Some(binding) = keymap.get_exact(mode, &doubled) else {
                return Ok(());
            };
            // `3dd`, `d3d`, `2d3d`: both counts, multiplied, go to the
            // doubled key's command
            input.count = count;
            return self.binding(binding);
        }
        // `text_operator` overrides keys only after an operator: plain `T`
        // opens timing mode, but `dT` is still vim's till-backward
        let binding = keymap
            .get_exact(Mode::TextOperator, keys)
            .or_else(|| keymap.get_exact(mode, keys));
        // a mark (`` d`a ``): the operator waits on with the motion's
        // character
        if let Some(binding @ Binding::Command { target, args, .. }) = binding
            && awaits_motion(self.registry, target, args)
        {
            return self.binding(binding);
        }
        let Some(
            motion @ Binding::Command {
                kind: CommandKind::Motion,
                target,
                args,
                ..
            },
        ) = binding
        else {
            if !keymap.is_prefix(mode, keys) {
                input.clear();
            }
            return Ok(());
        };
        self.ran(motion);
        let input = &mut self.core.editor.modal.input;
        let count = resolve_count(input.operator.count, input.take_count());
        // the trigger stays, for a find that waits for its character
        clear_partial(input);
        input.operator.command = None;
        input.operator.count = None;
        let motion = self.resolve(target)?;
        let argv = Argv::Words(args);
        if cmd::apply_field_operator(self.core, self.registry, operator, motion, count, argv)? {
            return Ok(());
        }
        // a linewise motion that spans nothing failed (`dj` on the last
        // line) and stays put
        if self
            .registry
            .entry(motion)
            .handler
            .field_motion_fails_when_empty()
        {
            self.core.editor.modal.input.operator.trigger.clear();
            return Ok(());
        }
        // a motion that spans nothing still moves, and a find with no
        // character yet waits for it with the operator
        cmd::navigate(self.core, self.registry, motion, count, argv)?;
        let editor = &mut self.core.editor;
        if editor
            .modal
            .field_edit
            .as_ref()
            .is_some_and(FieldEdit::has_pending_find)
        {
            editor.modal.input.operator.command = Some(operator);
        } else {
            editor.modal.input.operator.trigger.clear();
        }
        Ok(())
    }

    /// Normal, timing, visual and operator-pending mode.
    fn normal_like(&mut self, key: &str) -> CommandResult {
        if let Some(result) = self.char_prompt_key(key) {
            return result;
        }
        if self.register_key(key) || self.mid_count(key) || self.count(key) {
            return Ok(());
        }
        let keymap = self.keymap;
        let editor = &mut self.core.editor;
        editor.modal.input.keys.push(key);
        let keys = editor.modal.input.keys.as_slice();
        if editor.modal.mode == VimMode::OpPending {
            if editor.modal.input.operator.trigger.as_slice() == keys {
                return self.doubled_operator();
            }
            // only timing mode's line operators wait for a motion here
            match keymap.get(Mode::Timing, keys) {
                Some(
                    motion @ Binding::Command {
                        kind: CommandKind::Motion,
                        target,
                        args,
                        ..
                    },
                ) => {
                    self.ran(motion);
                    return self.apply_operator(target, args);
                }
                Some(binding @ Binding::Command { target, args, .. })
                    if awaits_motion(self.registry, target, args) =>
                {
                    return self.binding(binding);
                }
                _ if keymap.is_prefix(Mode::Timing, keys) => return Ok(()),
                // like vim, a key that is no motion cancels the operator
                _ => {
                    self.core.editor.finish_operator();
                    return Ok(());
                }
            }
        }
        let mode = editor.modal.mode.keymap_mode();
        if let Some(binding) = keymap.get(mode, keys) {
            return self.binding(binding);
        }
        if keymap.is_prefix(mode, keys) {
            return Ok(());
        }
        clear_partial(&mut self.core.editor.modal.input);
        self.count(key);
        Ok(())
    }

    /// `"x`: the register the next command uses, typed before or after
    /// its count (`"a3yy`, `3"ayy`). Only where a binding could begin:
    /// after a prefix or an operator the key is the binding's own (`i"`).
    /// A name that is no register drops the `"` and says so.
    fn register_key(&mut self, key: &str) -> bool {
        let input = &mut self.core.editor.modal.input;
        if input.register_prompt {
            input.register_prompt = false;
            if let Some(name) = single_char(key).and_then(RegisterName::from_char) {
                input.register = Some(name);
                input.register_typed = true;
            } else {
                input.clear();
                input.register = None;
                if key != "<esc>" {
                    self.core.editor.flash(format!("no register '{key}'"));
                }
            }
            return true;
        }
        if key == "\"" && input.keys.is_empty() && input.operator.command.is_none() {
            input.register_prompt = true;
            return true;
        }
        false
    }

    /// The key `await_char` waits for: a character runs its command with
    /// it, any other key just drops the wait. `None` while nothing waits.
    /// After an operator, the motion it waits for (`` d`a ``) runs it.
    fn char_prompt_key(&mut self, key: &str) -> Option<CommandResult> {
        let input = &mut self.core.editor.modal.input;
        let prompt = input.char_prompt.take()?;
        let operator = input.operator.command;
        let character = single_char(key).or_else(|| named_char(key));
        let Some(character) = character.filter(|_| operator.is_none()) else {
            if let (Some(operator), Some(character)) = (operator, character) {
                return Some(self.operator_to_awaited(operator, prompt, character));
            }
            self.core.editor.finish_operator();
            return Some(Ok(()));
        };
        input.clear();
        let word = [character.to_string()];
        Some(cmd::run(
            self.core,
            self.registry,
            prompt.command,
            prompt.count,
            Argv::Words(&word),
        ))
    }

    /// Runs `operator` up to where the awaited motion goes with
    /// `character` (`` d`a ``, `y'a`): a line operator on the lines, a
    /// field operator on what [`cmd::apply_field_operator_to_motion`]
    /// spans.
    fn operator_to_awaited(
        &mut self,
        operator: CommandId,
        prompt: CharPrompt,
        character: char,
    ) -> CommandResult {
        let word = [character.to_string()];
        let motion = self.registry.entry(prompt.command).spec.name.to_string();
        let input = &mut self.core.editor.modal.input;
        if self.core.editor.modal.mode == VimMode::OpPending {
            input.count = prompt.count;
            return self.apply_operator(&motion, &word);
        }
        let count = resolve_count(input.operator.count, prompt.count);
        input.clear();
        cmd::apply_field_operator_to_motion(
            self.core,
            self.registry,
            operator,
            prompt.command,
            count,
            Argv::Words(&word),
        )
        .map(drop)
    }

    /// A count typed before any key of a binding.
    fn count(&mut self, key: &str) -> bool {
        let modal = &mut self.core.editor.modal;
        let counted = match digit(key) {
            Some(digit) if modal.input.keys.is_empty() => modal.input.push_digit(digit, false),
            _ => false,
        };
        if counted {
            modal.repeat.mark_count();
        }
        counted
    }

    /// A digit after a prefix key is a count (`S2.`) unless some binding
    /// goes on with that digit.
    fn mid_count(&mut self, key: &str) -> bool {
        let editor = &mut self.core.editor;
        let Some(digit) = digit(key) else {
            return false;
        };
        let input = &mut editor.modal.input;
        if input.keys.is_empty() || (digit == 0 && input.mid_count.is_none()) {
            return false;
        }
        let mode = editor.modal.mode.keymap_mode();
        input.keys.push(key);
        let keys = input.keys.as_slice();
        let bound = self.keymap.get(mode, keys).is_some() || self.keymap.is_prefix(mode, keys);
        input.keys.pop();
        let counted = !bound && input.push_digit(digit, true);
        if counted {
            editor.modal.repeat.mark_count();
        }
        counted
    }

    fn binding(&mut self, binding: &Binding) -> CommandResult {
        self.ran(binding);
        let input = &mut self.core.editor.modal.input;
        let count = input.take_count();
        input.keys.clear();
        match binding {
            Binding::Command {
                kind: CommandKind::Command,
                target,
                args,
                ..
            } => self.run(target, count, args),
            Binding::Command {
                kind: CommandKind::Motion,
                target,
                args,
                ..
            } => {
                let mode = self.core.editor.modal.mode;
                if mode == VimMode::Visual {
                    return self.move_visual(target, count, args);
                }
                let id = self.resolve(target)?;
                if is_text(mode) && self.registry.entry(id).handler.is_field_motion() {
                    let before = self.text_place();
                    let moved =
                        cmd::navigate(self.core, self.registry, id, count, Argv::Words(args))?;
                    // `h` and `l`, `w`, `b` and `e` that stay put beep in vim, which
                    // stops a macro
                    let name = &*self.registry.entry(id).spec.name;
                    let beeps = moved
                        && before == self.text_place()
                        && FAILS_STANDING_STILL.contains(&name);
                    if !moved || beeps {
                        self.core.editor.modal.macros.note_failure();
                    }
                    Ok(())
                } else {
                    cmd::run(self.core, self.registry, id, count, Argv::Words(args))
                }
            }
            Binding::Command {
                kind: CommandKind::Operator,
                target,
                keys,
                ..
            } => {
                let id = self.resolve(target)?;
                let editor = &mut self.core.editor;
                if !is_text(editor.modal.mode) {
                    editor.start_operator(id, count, keys);
                } else if self.registry.entry(id).handler.is_field_operator() {
                    // the field's modes stay while the operator waits
                    if let Some(edit) = editor.modal.field_edit.as_mut() {
                        edit.clear_pending_for_operator();
                    }
                    let operator = &mut editor.modal.input.operator;
                    operator.command = Some(id);
                    operator.count = count;
                    operator.trigger.copy_from(keys);
                }
                Ok(())
            }
            Binding::Sequence { steps, .. } => steps
                .iter()
                .try_for_each(|step| self.run(&step.target, None, &step.args)),
        }
    }

    /// A motion in visual mode moves the selection's active end.
    fn move_visual(&mut self, target: &str, count: Option<u32>, args: &[String]) -> CommandResult {
        let id = self.resolve(target)?;
        let to = cmd::motion_target(self.core, self.registry, id, count, Argv::Words(args))?;
        let Some(open) = self.core.documents.active_mut() else {
            return Ok(());
        };
        let subs = &mut open.document.subs;
        ensure_visual_selection(subs);
        if let Some(to) = to {
            subs.set_visual_active(to);
            subs.goto(to);
        }
        Ok(())
    }

    /// The operator's own keys again (`dd`): it runs on the current lines,
    /// with the count typed before it.
    fn doubled_operator(&mut self) -> CommandResult {
        // d3d as 3dd, and 2d3d as six lines
        let input = &mut self.core.editor.modal.input;
        let motion_count = input.take_count();
        let operator = &input.operator;
        let count = resolve_count(operator.count, motion_count);
        let Some(id) = operator.command else {
            self.core.editor.finish_operator();
            return Ok(());
        };
        cmd::run_operator(
            self.core,
            self.registry,
            id,
            Span::Doubled,
            count,
            Argv::NONE,
        )
    }

    /// The pending operator up to where the motion `target` goes.
    fn apply_operator(&mut self, target: &str, args: &[String]) -> CommandResult {
        let input = &mut self.core.editor.modal.input;
        let motion_count = input.take_count();
        let (operator, operator_count) = (input.operator.command, input.operator.count);
        let count = resolve_count(operator_count, motion_count);
        let to = self.resolve(target).and_then(|motion| {
            cmd::motion_target(self.core, self.registry, motion, count, Argv::Words(args))
        });
        match (operator, to) {
            (Some(id), Ok(Some(to))) => cmd::run_operator(
                self.core,
                self.registry,
                id,
                Span::To(to),
                count,
                Argv::NONE,
            ),
            (_, result) => {
                self.core.editor.finish_operator();
                result.map(drop)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::fs;
    use std::ops::Range;
    use std::rc::Rc;

    use crate::autobreak::TextMeasurer;
    use crate::cmd::testing::register_stand_ins;
    use crate::cmd::{
        ArgError, AsEdit, Command, CommandResult, Cx, Edge, Edit, FieldMotion, Handler, ParseArgs,
        Spec, StaticSpec, builtin, enter_timing_once, set_boundary,
    };
    use crate::document::{AssStyle, Document, SubsNamespace, SubtitleLine};
    use crate::field_edit::{CursorAt, FieldName};
    use crate::key_observer::KeyObserver;
    use crate::keymap::{BUNDLED_BINDINGS, parse_binding_fields};
    use crate::media::host::fakes::hub_with_tracks;
    use crate::session::SessionEvent;
    use crate::test_support::TempDir;

    /// Keeps every chord it is told about.
    #[derive(Debug, Default)]
    struct Heard(RefCell<Vec<KeyPress>>);

    impl KeyObserver for Heard {
        fn pressed(&self, press: &KeyPress) {
            self.0.borrow_mut().push(press.clone());
        }
    }

    impl Heard {
        /// Each chord's mode, keys, commands and characters typed.
        fn chords(&self) -> Vec<(&'static str, String, Vec<String>, usize)> {
            self.0
                .borrow()
                .iter()
                .map(|press| {
                    let commands = press.bindings.iter().map(|b| b.command.clone());
                    (
                        press.mode,
                        press.keys.clone(),
                        commands.collect(),
                        press.typed,
                    )
                })
                .collect()
        }
    }

    #[test]
    fn a_key_sent_by_its_name_runs_its_binding() {
        let mut m = Machine::timing(6);
        let keymap = Arc::get_mut(&mut m.core.editor.keymap).unwrap();
        keymap.add(Binding::Command {
            mode: Mode::Timing,
            keys: vec!["<".to_owned()],
            kind: CommandKind::Command,
            target: "relative".to_owned(),
            args: vec!["2".to_owned()],
        });
        m.press("<lt>");
        assert_eq!(m.subs().current_sub(), Some(2));
    }

    #[test]
    fn the_key_observer_hears_each_finished_chord() {
        let mut m = Machine::timing(6);
        let heard = Rc::new(Heard::default());
        m.core.editor.services.key_observer = Some(Rc::clone(&heard) as Rc<dyn KeyObserver>);
        let open = m.core.documents.active_mut().unwrap();
        open.document.source_path = Some("ep01.moo".into());
        m.press("3 d d j");
        let document = heard.0.borrow()[0].document.clone().unwrap();
        assert!(document.is_absolute() && document.ends_with("ep01.moo"));
        let one =
            |keys: &str, command: &str| ("timing", keys.to_owned(), vec![command.to_owned()], 0);
        assert_eq!(
            heard.chords(),
            [one("3dd", "sub_delete"), one("j", "relative 1")]
        );
    }

    #[test]
    fn the_key_observer_counts_typed_text_without_it() {
        let mut m = Machine::new(2);
        let heard = Rc::new(Heard::default());
        m.core.editor.services.key_observer = Some(Rc::clone(&heard) as Rc<dyn KeyObserver>);
        m.press("i a b <esc>");
        let chords = heard.chords();
        assert_eq!(chords[0].1, "i");
        assert_eq!(chords[1], ("text_insert", String::new(), vec![], 1));
        assert_eq!(chords[2], ("text_insert", String::new(), vec![], 1));
        assert_eq!(chords[3].1, "<esc>");
        assert_eq!(chords.len(), 4);
    }

    struct Machine {
        core: Core,
        registry: Registry,
    }

    impl Machine {
        /// `new` in timing mode, where `d`, `y` and `_` are the line
        /// operators that wait for a motion.
        fn timing(lines: usize) -> Self {
            let mut m = Self::new(lines);
            m.core.editor.modal.field_edit = None;
            m.core.editor.modal.mode = VimMode::Timing;
            m
        }

        /// `lines` lines, `line 0` .. `line N`, on the bundled bindings
        /// of the commands ported so far, in merged normal mode.
        fn new(lines: usize) -> Self {
            let mut registry = Registry::new();
            builtin::register(&mut registry).unwrap();
            register_stand_ins(&mut registry);
            let mut keymap = Keymap::new();
            for line in BUNDLED_BINDINGS.lines() {
                let words: Vec<&str> = line.split_whitespace().collect();
                if let [mode, keys, rest @ ..] = words.as_slice()
                    && !mode.starts_with('#')
                    && let Ok(binding) = parse_binding_fields(&registry, mode, keys, rest)
                {
                    keymap.add(binding);
                }
            }
            let mut document = Document::new();
            document.subs = SubsNamespace::new(
                (0..lines)
                    .map(|i| SubtitleLine::with_text(&format!("line {i}")))
                    .collect(),
            );
            let mut core = Core::default();
            core.editor.keymap = Arc::new(keymap);
            core.open(document);
            core.sync_merged_edit();
            Self { core, registry }
        }

        /// Types `keys`, one token per space-separated word (`<space>` for
        /// a space).
        fn press(&mut self, keys: &str) {
            for key in keys.split(' ') {
                let key = if key == "<space>" { " " } else { key };
                dispatch_key(&mut self.core, &self.registry, key).unwrap();
            }
        }

        fn subs(&self) -> &SubsNamespace {
            &self.core.documents.active().unwrap().document.subs
        }

        fn current(&self) -> Option<usize> {
            self.subs().current_sub()
        }

        fn texts(&self) -> Vec<&str> {
            self.subs().iter().map(|line| line.text.as_str()).collect()
        }

        fn mode(&self) -> VimMode {
            self.core.editor.modal.mode
        }

        fn prompt(&self) -> String {
            self.core
                .editor
                .modal
                .command_line
                .as_ref()
                .unwrap()
                .buffer()
                .to_owned()
        }
    }

    fn register(m: &Machine, name: char) -> (String, usize) {
        let name = RegisterName::from_char(name).unwrap();
        let register = m.core.editor.registers.get(name);
        (
            register.text().to_owned(),
            register.lines().map_or(0, <[_]>::len),
        )
    }

    #[test]
    fn a_register_prefixes_a_grid_command_before_or_after_the_count() {
        let cases = [
            ("\" a y y", 1),
            ("\" a 3 y y", 3),
            ("3 \" a y y", 3),
            ("\" a y 2 j", 3),
            ("2 \" a y y", 2),
        ];
        for (keys, yanked) in cases {
            let mut m = Machine::timing(6);
            m.press(keys);
            let (text, lines) = register(&m, 'a');
            assert_eq!(lines, yanked, "{keys}");
            assert!(text.starts_with("line 0"), "{keys}");
            assert_eq!(register(&m, '"').1, yanked, "{keys}");
            assert_eq!(register(&m, '0').1, 0, "{keys}");
            assert_eq!(m.core.editor.modal.input.register, None, "{keys}");
        }
    }

    #[test]
    fn the_register_lasts_one_command() {
        let mut m = Machine::timing(4);
        m.press("\" a y y j y y");
        assert_eq!(register(&m, 'a').0, "line 0");
        assert_eq!(register(&m, '"').0, "line 1");
    }

    #[test]
    fn an_uppercase_register_appends_and_the_black_hole_keeps_nothing() {
        let mut m = Machine::timing(4);
        m.press("\" a y y j \" A y y \" _ y y");
        assert_eq!(register(&m, 'a'), ("line 0\nline 1".to_owned(), 2));
        assert_eq!(register(&m, '_'), (String::new(), 0));
    }

    #[test]
    fn a_register_names_where_a_grid_delete_puts_the_lines() {
        let mut m = Machine::timing(4);
        m.press("\" b 2 d d");
        assert_eq!(m.texts(), ["line 2", "line 3"]);
        assert_eq!(register(&m, 'b'), ("line 0\nline 1".to_owned(), 2));
        m.press("d d");
        assert_eq!(register(&m, 'b').1, 2);
    }

    #[test]
    fn line_deletes_fill_the_numbered_registers_and_text_ones_minus() {
        let mut m = Machine::timing(4);
        m.press("\" a d d \" b d d");
        assert_eq!(register(&m, '1'), ("line 1".to_owned(), 1));
        assert_eq!(register(&m, '2'), ("line 0".to_owned(), 1));
        let mut m = with_texts(&["baka", "aho"]);
        m.press("x");
        assert_eq!(register(&m, '-'), ("b".to_owned(), 0));
        assert_eq!(register(&m, '1'), (String::new(), 0));
        m.press("j \" - P");
        assert_eq!(edit(&m).0, "baho");
    }

    #[test]
    fn an_unknown_register_flashes_and_drops_the_prefix() {
        let mut m = Machine::timing(3);
        m.press("\" !");
        assert_eq!(m.core.editor.flash.as_deref(), Some("no register '!'"));
        assert!(!m.core.editor.modal.input.is_pending());
        m.press("j");
        assert_eq!(m.current(), Some(1));
    }

    #[test]
    fn escape_drops_a_pending_register() {
        let mut m = Machine::timing(3);
        m.press("\" <esc> j");
        assert_eq!(m.current(), Some(1));
        m.press("\" a <esc> y y");
        assert_eq!(register(&m, 'a'), (String::new(), 0));
        assert_eq!(register(&m, '"').1, 1);
    }

    #[test]
    fn the_clipboard_registers_are_the_unnamed_one() {
        let mut m = Machine::editing("abc def", 0);
        m.press("\" + y w w \" * P");
        assert_eq!(register(&m, '"').0, "abc ");
        assert_eq!(edit(&m).0, "abc abc def");
    }

    #[test]
    fn the_dot_register_is_the_last_insert() {
        let mut m = Machine::editing("abc", 0);
        m.press("i x y z <backspace> <esc> \" . P");
        assert_eq!(register(&m, '.').0, "xy");
        assert_eq!(edit(&m).0, "xxyyabc");
    }

    #[test]
    fn the_colon_and_slash_registers_are_the_last_ex_line_and_search() {
        let mut m = Machine::editing("abc", 0);
        m.core.editor.remember_command("set scrolloff 3");
        m.core.editor.remember_search("ab");
        assert_eq!(register(&m, ':').0, "set scrolloff 3");
        assert_eq!(register(&m, '/').0, "ab");
        m.press("\" : P");
        assert_eq!(edit(&m).0, "set scrolloff 3abc");
    }

    #[test]
    fn a_read_only_register_takes_no_write() {
        let mut m = Machine::editing("abc", 0);
        m.core.editor.remember_search("ab");
        m.press("\" / y y");
        assert_eq!(register(&m, '/').0, "ab");
    }

    #[test]
    fn a_register_prefixes_the_field_editors_commands() {
        let cases = [
            ("\" a y y", "abc def"),
            ("\" a 2 x", "ab"),
            ("2 \" a x", "ab"),
            ("\" a d w", "abc "),
            ("\" a y w", "abc "),
            ("\" a y 2 l", "ab"),
        ];
        for (keys, expected) in cases {
            let mut m = Machine::editing("abc def", 0);
            m.press(keys);
            assert_eq!(register(&m, 'a').0, expected, "{keys}");
            assert_eq!(m.core.editor.modal.input.register, None, "{keys}");
        }
    }

    #[test]
    fn a_register_pastes_in_the_field_editor_and_on_a_visual_selection() {
        let mut m = Machine::editing("abc", 0);
        m.press("\" a y l");
        assert_eq!(register(&m, 'a').0, "a");
        m.press("l \" a p");
        assert_eq!(m.field().0, "abac");
        m.press("l v \" a p");
        assert_eq!(m.field().0, "abaa");
    }

    #[test]
    fn j_and_k_move_the_current_sub() {
        let mut m = Machine::new(6);
        m.press("j");
        assert_eq!(m.current(), Some(1));
        m.press("j j k");
        assert_eq!(m.current(), Some(2));
    }

    #[test]
    fn counted_vertical_motions() {
        let mut m = Machine::new(6);
        m.press("3 j");
        assert_eq!(m.current(), Some(3));
        m.press("2 k");
        assert_eq!(m.current(), Some(1));
        m.press("1 0 j");
        assert_eq!(m.current(), Some(5));
    }

    #[test]
    fn dd_deletes_count_lines_from_the_current_one() {
        let mut m = Machine::timing(6);
        m.press("j 2 d d");
        assert_eq!(m.texts(), ["line 0", "line 3", "line 4", "line 5"]);
        assert_eq!(m.mode(), VimMode::Timing);
        m.press("u");
        assert_eq!(m.texts().len(), 6);
    }

    #[test]
    fn a_doubled_operator_takes_both_counts() {
        for (keys, deleted) in [("3 d d", 3), ("d 3 d", 3), ("2 d 2 d", 4)] {
            let mut m = Machine::new(6);
            m.press(keys);
            assert_eq!(m.texts().len(), 6 - deleted, "{keys}");
            assert_eq!(m.texts()[0], format!("line {deleted}"), "{keys}");
        }
    }

    #[test]
    fn an_operator_takes_a_motion_and_both_counts() {
        let mut m = Machine::timing(8);
        m.press("d j");
        assert_eq!(m.texts()[..2], ["line 2", "line 3"]);
        // 2d2j: four lines further, five lines gone
        m.press("2 d 2 j");
        assert_eq!(m.texts(), ["line 7"]);
        assert_eq!(m.mode(), VimMode::Timing);
    }

    #[test]
    fn a_count_inside_a_doubled_operator_counts_lines() {
        let mut m = Machine::timing(8);
        m.press("d 3 d");
        assert_eq!(m.texts()[0], "line 3");
        m.press("2 d 2 d");
        assert_eq!(m.texts()[0], "line 7");
    }

    #[test]
    fn a_key_that_is_no_motion_cancels_the_operator() {
        let mut m = Machine::timing(4);
        m.press("d Z Z");
        assert_eq!(m.mode(), VimMode::Timing);
        m.press("d x");
        assert_eq!(m.mode(), VimMode::Timing);
        m.press("j");
        assert_eq!((m.current(), m.texts().len()), (Some(1), 4));
    }

    #[test]
    fn an_operator_whose_motion_fails_does_nothing() {
        let mut m = Machine::timing(4);
        m.press("d k");
        assert_eq!((m.mode(), m.texts().len()), (VimMode::Timing, 4));
        m.press("G d j");
        assert_eq!(m.texts().len(), 4);
    }

    #[test]
    fn escape_drops_a_pending_operator_then_leaves_visual_mode() {
        let mut m = Machine::timing(4);
        m.press("d");
        assert_eq!(m.mode(), VimMode::OpPending);
        m.press("<esc>");
        assert_eq!(m.mode(), VimMode::Timing);
        m.press("j");
        assert_eq!((m.current(), m.texts().len()), (Some(1), 4));
        let mut m = Machine::new(4);
        m.press("V 2 <esc>");
        // the first <esc> drops the count, the second leaves the mode
        assert_eq!(m.mode(), VimMode::Visual);
        m.press("<esc>");
        assert_eq!(m.mode(), VimMode::TextNormal);
    }

    #[test]
    fn visual_motions_extend_the_active_end() {
        let mut m = Machine::timing(6);
        m.press("j v j j");
        let selection = m.subs().selection.clone().unwrap();
        assert_eq!((selection.anchor, selection.active), (1, 3));
        assert_eq!(m.current(), Some(3));
        m.press("k");
        assert_eq!(m.subs().selection.as_ref().unwrap().active, 2);
    }

    #[test]
    fn a_digit_after_a_failed_prefix_starts_a_count() {
        let mut m = Machine::new(6);
        // `g` waits for more; `x` is no binding after it, and the `2`
        // that follows counts (straight after `g` it would be a mid count)
        m.press("g x 2 j");
        assert_eq!(m.current(), Some(2));
    }

    // the edit follows the current subtitle

    #[test]
    fn the_editor_starts_editing_the_current_subtitles_text() {
        let m = Machine::new(6);
        assert_eq!(m.mode(), VimMode::TextNormal);
        assert_eq!((edit(&m).0, edit(&m).2), ("line 0", 0));
        assert_eq!(
            m.core.editor.modal.field_edit.as_ref().unwrap().field,
            FieldName::Text
        );
    }

    #[test]
    fn an_empty_document_stays_in_plain_normal_mode() {
        let mut m = Machine::new(0);
        m.press("j");
        assert_eq!(m.mode(), VimMode::Normal);
        assert!(m.core.editor.modal.field_edit.is_none());
    }

    #[test]
    fn the_edit_follows_a_current_sub_changed_outside_a_key() {
        let mut m = Machine::new(6);
        let open = m.core.documents.active_mut().unwrap();
        open.document.subs.set_current(Some(3));
        m.core.sync_merged_edit();
        assert_eq!(edit(&m).2, 3);
    }

    #[test]
    fn the_next_key_edits_the_sub_made_current_outside_a_key() {
        let mut m = Machine::new(6);
        let open = m.core.documents.active_mut().unwrap();
        open.document.subs.set_current(Some(3));
        m.press("$ x");
        assert_eq!(m.texts()[3], "line ");
        assert_eq!(m.texts()[0], "line 0");
    }

    #[test]
    fn each_normal_mode_change_is_one_undo_step() {
        let mut m = Machine::new(1);
        m.press("$ x x");
        assert_eq!(m.texts(), ["line"]);
        m.press("u");
        assert_eq!(m.texts(), ["line "]);
        m.press("u");
        assert_eq!(m.texts(), ["line 0"]);
    }

    #[test]
    fn an_undo_shows_in_the_edit_so_the_next_change_keeps_it() {
        let mut m = Machine::new(1);
        m.press("$ x x u");
        let buffer = |m: &Machine| {
            m.core
                .editor
                .modal
                .field_edit
                .as_ref()
                .unwrap()
                .buffer()
                .to_owned()
        };
        assert_eq!((m.texts(), buffer(&m)), (vec!["line "], "line ".to_owned()));
        m.press("x");
        assert_eq!(m.texts(), ["lin "]);
        m.press("<c-r>");
        assert_eq!(buffer(&m), m.texts()[0]);
    }

    #[test]
    fn gj_and_gk_go_by_row_on_into_the_neighbouring_subs() {
        let mut m = Machine::new(3);
        let subs = &mut m.core.documents.active_mut().unwrap().document.subs;
        subs.line_mut(0).text = "abc\ndef".to_owned();
        m.core.sync_merged_edit();
        m.press("l g j");
        assert_eq!((m.current(), edit(&m).1), (Some(0), 5));
        m.press("g j");
        assert_eq!((m.current(), edit(&m).1), (Some(1), 1));
        m.press("g k");
        assert_eq!((m.current(), edit(&m).1), (Some(0), 5));
        // dgj takes characters, never past the subtitle's last row
        m.press("d g j");
        assert_eq!(m.texts()[..2], ["abc\ndef", "line 1"]);
        m.press("g k d g j");
        assert_eq!(m.texts()[0], "aef");
        assert_eq!(register(&m, '"'), ("bc\nd".to_owned(), 0));
    }

    #[test]
    fn j_goes_to_the_next_sub_from_any_of_its_rows() {
        let mut m = Machine::new(3);
        m.core
            .documents
            .active_mut()
            .unwrap()
            .document
            .subs
            .line_mut(0)
            .text = "abc\ndef".to_owned();
        m.core.sync_merged_edit();
        m.press("j");
        assert_eq!((m.current(), edit(&m).1), (Some(1), 0));
        m.press("k");
        assert_eq!((m.current(), edit(&m).1), (Some(0), 0));
    }

    #[test]
    fn tab_switches_to_the_note_and_it_sticks_across_subs() {
        let mut m = Machine::new(3);
        m.press("<tab>");
        let note = m.core.editor.modal.field_edit.as_ref().unwrap().field;
        assert_eq!(note, FieldName::Note);
        m.press("j");
        assert_eq!(m.current(), Some(1));
        assert_eq!(
            m.core.editor.modal.field_edit.as_ref().unwrap().field,
            FieldName::Note
        );
        m.press("<tab>");
        assert_eq!(
            m.core.editor.modal.field_edit.as_ref().unwrap().field,
            FieldName::Text
        );
    }

    #[test]
    fn v_d_deletes_the_selected_subs_and_returns_to_merged_normal() {
        let mut m = Machine::new(6);
        m.press("j V 2 j d");
        assert_eq!(m.texts(), ["line 0", "line 4", "line 5"]);
        assert_eq!((m.current(), m.mode()), (Some(1), VimMode::TextNormal));
        assert_eq!(edit(&m).0, "line 4");
    }

    // an input method's text
    #[test]
    fn input_method_text_goes_in_whole_while_inserting() {
        let mut m = Machine::new(2);
        let subs = &mut m.core.documents.active_mut().unwrap().document.subs;
        let edit = FieldEdit::start(subs, FieldName::Text, false, CursorAt::End).unwrap();
        m.core.editor.modal.field_edit = Some(edit);
        m.core.editor.modal.mode = VimMode::TextInsert;
        assert!(m.core.editor.takes_text());
        m.core.editor.type_text("魔法の");
        let edit = m.core.editor.modal.field_edit.as_ref().unwrap();
        assert_eq!(edit.buffer(), "line 0魔法の");
        m.press("<esc>");
        assert!(!m.core.editor.takes_text());
    }

    #[test]
    fn input_method_text_is_dropped_outside_insert_mode() {
        let mut m = Machine::new(2);
        m.core.editor.type_text("じ");
        assert_eq!(m.texts()[0], "line 0");
    }

    #[test]
    fn input_method_text_goes_to_the_command_line() {
        let mut m = Machine::new(2);
        m.press(":");
        m.core.editor.type_text("魔法");
        assert_eq!(m.prompt(), "魔法");
    }

    #[test]
    fn colon_opens_the_command_line_and_escape_cancels() {
        let mut m = Machine::new(3);
        m.press(":");
        assert_eq!(m.mode(), VimMode::CommandLine);
        m.press("u n <esc>");
        assert_eq!(m.mode(), VimMode::TextNormal);
        assert!(m.core.editor.modal.command_line.is_none());
    }

    #[test]
    fn command_line_editing_keys_work() {
        let mut m = Machine::new(3);
        m.press(": a b c <left> <backspace> X <home> Y <end> Z");
        assert_eq!(m.prompt(), "YaXcZ");
        m.press("<left> <c-u>");
        assert_eq!(m.prompt(), "Z");
        m.press("a b <c-a> <c-d>");
        assert_eq!(m.prompt(), "bZ");
    }

    #[test]
    fn ctrl_r_types_a_register_or_the_word_under_the_cursor() {
        let mut m = Machine::new(3);
        m.core.editor.registers.set_unnamed("clip", false);
        m.press(": e <space> <c-r> \"");
        assert_eq!(m.prompt(), "e clip");
        m.press("<esc>");
        m.core.editor.registers.set_unnamed("two\n", true);
        m.press(": <c-r> \"");
        assert_eq!(m.prompt(), "two");
        m.press("<esc>");
        m.press("i");
        m.core.editor.type_text("hello world");
        m.press("<esc> 0 :");
        m.press("<c-r> <c-w>");
        assert_eq!(m.prompt(), "hello");
    }

    #[test]
    fn colon_runs_the_line_and_its_history_comes_back() {
        let mut m = Machine::new(5);
        m.press(": 2 d <enter>");
        assert_eq!(m.texts().len(), 4);
        assert_eq!(m.mode(), VimMode::TextNormal);
        m.press(": s e t <space> s c r o l l o f f = 3 <enter>");
        assert_eq!(m.core.editor.settings.scrolloff, 3);
        m.press(": <up>");
        assert_eq!(m.prompt(), "set scrolloff=3");
        m.press("<up>");
        assert_eq!(m.prompt(), "2d");
        m.press("<down>");
        assert_eq!(m.prompt(), "set scrolloff=3");
    }

    #[test]
    fn any_mode_bindings_answer_where_the_mode_does_not_bind_the_key() {
        let mut m = Machine::new(3);
        m.press("V");
        assert_eq!(m.mode(), VimMode::Visual);
        // `any <esc> enter_mode normal`
        m.press("<esc>");
        assert_eq!(m.mode(), VimMode::TextNormal);
        // command_line binds <esc> itself (cmdline_cancel)
        m.press(": x <esc>");
        assert_eq!(m.mode(), VimMode::TextNormal);
    }

    #[test]
    fn an_unknown_command_comes_back_as_an_error() {
        let mut m = Machine::new(3);
        m.press(": n o p e");
        let result = dispatch_key(&mut m.core, &m.registry, "<enter>");
        assert_eq!(result, Err(CommandError::Unknown("nope".to_owned())));
    }

    // test_vim_text.py and test_vim_text_visual.py, with `L`, a field
    // motion of a character forward per count, standing in for the
    // field_motion module's

    struct Step;

    impl ParseArgs for Step {
        type Args<'a> = ();

        fn parse(&self, _: Argv<'_>) -> Result<(), ArgError> {
            Ok(())
        }
    }

    impl FieldMotion for Step {
        fn range(
            &self,
            edit: &FieldEdit,
            _: Option<&str>,
            count: Option<u32>,
            (): (),
        ) -> Option<Range<usize>> {
            let count = usize::try_from(count.unwrap_or(1)).unwrap();
            let end = edit.forward(edit.cursor(), count);
            (end > edit.cursor()).then(|| edit.cursor()..end)
        }

        fn navigate(&self, edit: &mut FieldEdit, _: VimMode, count: Option<u32>, (): ()) -> bool {
            let count = usize::try_from(count.unwrap_or(1)).unwrap();
            edit.set_cursor(edit.forward(edit.cursor(), count));
            true
        }
    }

    impl Machine {
        /// One line of text `text`, edited in text normal mode with the
        /// cursor at byte `cursor`; `L` steps forward.
        fn editing(text: &str, cursor: usize) -> Self {
            let mut m = Self::new(1);
            m.registry
                .register(Spec::new("step").hidden(), Handler::field_motion(Step))
                .unwrap();
            let keymap = Arc::get_mut(&mut m.core.editor.keymap).unwrap();
            for mode in ["text_normal", "text_visual"] {
                let binding = parse_binding_fields(&m.registry, mode, "L", &["step"]).unwrap();
                keymap.add(binding);
            }
            let subs = &mut m.core.documents.active_mut().unwrap().document.subs;
            subs.line_mut(0).text = text.to_owned();
            m.core.editor.modal.field_edit =
                Some(FieldEdit::new(FieldName::Text, 0, text.to_owned(), cursor));
            m.core.editor.modal.mode = VimMode::TextNormal;
            m
        }

        fn field(&self) -> (&str, usize) {
            let edit = self.core.editor.modal.field_edit.as_ref().unwrap();
            (edit.buffer(), edit.cursor())
        }

        /// Binds `keys` in `mode` to `target`, as a bindings.txt line
        /// `mode keys target...` would.
        fn bind(&mut self, mode: &str, keys: &str, target: &[&str]) {
            let binding = parse_binding_fields(&self.registry, mode, keys, target).unwrap();
            Arc::get_mut(&mut self.core.editor.keymap)
                .unwrap()
                .add(binding);
        }
    }

    #[test]
    fn a_bound_underscore_takes_whole_subtitles_as_dd_does() {
        let mut m = Machine::new(4);
        m.bind("text_normal", "_", &["line"]);
        m.press("d _");
        assert_eq!(m.texts(), ["line 1", "line 2", "line 3"]);
        assert_eq!(register(&m, '"'), ("line 0".to_owned(), 1));
        m.press("d 2 _");
        assert_eq!(m.texts(), ["line 3"]);
        let mut m = Machine::editing("ab\n  cd\nef\ngh", 0);
        m.bind("text_normal", "_", &["line"]);
        m.press("2 _");
        assert_eq!(m.field().1, 5);
    }

    #[test]
    fn replace_mode_types_over_the_text_and_backspace_restores_it() {
        let mut m = Machine::editing("abcd", 1);
        m.press("R x y <esc>");
        assert_eq!(m.field(), ("axyd", 2));
        m.press("$ R 1 2 3 <backspace> <backspace> <backspace> <backspace> <esc>");
        assert_eq!(m.field(), ("axyd", 1));
        m.press("i q <esc>");
        assert_eq!(m.field().0, "aqxyd");
    }

    #[test]
    fn gv_selects_the_field_s_last_visual_area_again() {
        let mut m = Machine::editing("foo bar baz", 0);
        m.press("g v");
        assert_eq!(m.mode(), VimMode::TextNormal);
        m.press("v e <esc> $ g v");
        assert_eq!(m.mode(), VimMode::TextVisual);
        assert_eq!(m.field().1, 2);
        m.press("d");
        assert_eq!(m.field().0, " bar baz");
    }

    #[test]
    fn gv_selects_the_last_lines_again() {
        let mut m = Machine::timing(5);
        m.press("j v j j <esc> T g g");
        assert_eq!(m.mode(), VimMode::Timing);
        m.press("g v");
        assert_eq!(m.mode(), VimMode::Visual);
        assert_eq!(m.current(), Some(3));
        let selection = m.subs().selection.as_ref().unwrap();
        assert_eq!((selection.anchor, selection.active), (1, 3));
    }

    #[test]
    fn esc_ends_the_lines_visual_mode_and_clears_its_selection() {
        for (timing, keys) in [
            (false, "V j <esc>"),
            (false, "V j V"),
            (true, "v j <esc>"),
            (true, "v j v"),
        ] {
            let mut m = if timing {
                Machine::timing(4)
            } else {
                Machine::new(4)
            };
            m.press(keys);
            assert_ne!(m.mode(), VimMode::Visual, "{keys}");
            assert!(m.subs().selection.is_none(), "{keys}");
            assert_eq!(
                m.subs().last_visual.as_ref().map(|s| (s.anchor, s.active)),
                Some((0, 1)),
                "{keys}"
            );
        }
    }

    #[test]
    fn gv_in_the_field_brings_back_the_last_visual_of_either_kind() {
        let mut m = Machine::new(4);
        m.press("V j <esc> g g g v");
        assert_eq!(m.mode(), VimMode::Visual);
        let selection = m.subs().selection.as_ref().unwrap();
        assert_eq!((selection.anchor, selection.active), (0, 1));
        assert_eq!(m.current(), Some(1));
        m.press("<esc> v e <esc> g v");
        assert_eq!(m.mode(), VimMode::TextVisual);
    }

    #[test]
    fn esc_ends_the_field_s_visual_mode_and_clears_its_selection() {
        let mut m = Machine::editing("foo bar baz", 0);
        m.press("v e <esc>");
        let edit = m.core.editor.modal.field_edit.as_ref().unwrap();
        assert_eq!((m.mode(), edit.selection()), (VimMode::TextNormal, None));
    }

    #[test]
    fn a_visual_operator_still_acts_on_the_selection_gv_brings_back() {
        let mut m = Machine::new(4);
        m.press("j V j <esc>");
        assert_eq!(m.texts().len(), 4);
        m.press("g g g v J");
        assert_eq!(m.texts(), ["line 0", "line 1 line 2", "line 3"]);
    }

    #[test]
    fn a_bound_gj_joins_rows_and_subtitles_without_a_space() {
        let mut m = Machine::new(2);
        m.bind("text_normal", "gJ", &["join_lines", "--no-space"]);
        m.press("g J");
        assert_eq!(m.texts(), ["line 0line 1"]);
        let mut m = Machine::editing("ab\n  cd", 0);
        m.bind("text_normal", "gJ", &["join_lines", "--no-space"]);
        m.press("g J");
        assert_eq!(m.field(), ("ab  cd", 2));
    }

    #[test]
    fn bound_ctrl_a_and_ctrl_x_add_to_the_number_under_or_after_the_cursor() {
        let mut m = Machine::editing("x 9 y -2 007", 0);
        m.bind("text_normal", "<c-a>", &["add_to_number", "1"]);
        m.bind("text_normal", "<c-x>", &["add_to_number", "-1"]);
        m.press("<c-a>");
        assert_eq!(m.field(), ("x 10 y -2 007", 3));
        m.press("w w 5 <c-a>");
        assert_eq!(m.field(), ("x 10 y 3 007", 7));
        m.press("4 <c-x>");
        assert_eq!(m.field(), ("x 10 y -1 007", 8));
        m.press("w w <c-x> <c-x> <c-x> <c-x> <c-x> <c-x> <c-x> <c-x>");
        assert_eq!(m.field().0, "x 10 y -1 -001");
        m.press("$ <c-a>");
        assert_eq!(m.field().0, "x 10 y -1 000");
        m.press("$ a <space> z <esc> <c-a>");
        assert_eq!(m.field().0, "x 10 y -1 000 z");
    }

    #[test]
    fn a_bound_visual_j_joins_the_selected_rows() {
        let mut m = Machine::editing("ab\n  cd\nef\ngh", 0);
        m.bind("text_visual", "J", &["join_selection"]);
        m.bind("text_visual", "gJ", &["join_selection", "--no-space"]);
        m.press("v j j J");
        assert_eq!(m.field().0, "ab cd ef\ngh");
        assert_eq!(m.mode(), VimMode::TextNormal);
        m.press("0 v g J");
        assert_eq!(m.field().0, "ab cd efgh");
    }

    #[test]
    fn a_i_o_and_shift_o_work_on_the_whole_subtitle() {
        let text = "  one two\nthree four";
        let mut m = Machine::editing(text, 3);
        m.press("A x <esc>");
        assert_eq!(m.field().0, "  one two\nthree fourx");
        let mut m = Machine::editing(text, 14);
        m.press("I x <esc>");
        assert_eq!(m.field().0, "  xone two\nthree four");
        let mut m = Machine::new(3);
        m.press("j o x <esc>");
        assert_eq!(m.texts(), ["line 0", "line 1", "x", "line 2"]);
        assert_eq!(m.current(), Some(2));
        m.press("O y <esc>");
        assert_eq!(m.texts(), ["line 0", "line 1", "y", "x", "line 2"]);
        assert_eq!(m.current(), Some(2));
    }

    #[test]
    fn line_visual_j_joins_the_selected_subtitles() {
        let mut m = Machine::new(4);
        m.core
            .documents
            .active_mut()
            .unwrap()
            .document
            .subs
            .line_mut(2)
            .text = "  line 2".to_owned();
        for (index, start) in [(1, 1000), (2, 2000)] {
            let line = m
                .core
                .documents
                .active_mut()
                .unwrap()
                .document
                .subs
                .line_mut(index);
            (line.start_time_ms, line.end_time_ms) = (start, start + 1000);
        }
        m.core.sync_merged_edit();
        m.press("j V j J");
        assert_eq!(m.texts(), ["line 0", "line 1 line 2", "line 3"]);
        let subs = m.subs();
        assert!(subs.selection.is_none());
        let joined = subs.line(1);
        assert_eq!((joined.start_time_ms, joined.end_time_ms), (1000, 3000));
        assert_eq!(m.current(), Some(1));
        m.press("V j g J");
        assert_eq!(m.texts(), ["line 0", "line 1 line 2line 3"]);
        assert!(m.subs().selection.is_none());
    }

    #[test]
    fn normal_j_joins_a_subtitles_rows_and_gj_without_a_space() {
        let mut m = Machine::editing("Kaoru\nno baka!", 0);
        m.press("J");
        assert_eq!(m.field().0, "Kaoru no baka!");
        let mut m = Machine::editing("Kaoru\nno baka!", 0);
        m.press("g J");
        assert_eq!(m.field().0, "Kaoruno baka!");
    }

    #[test]
    fn a_repeated_word_object_grows_the_visual_selection() {
        let mut m = Machine::editing("foo bar baz qux", 5);
        m.press("v i w i w d");
        assert_eq!(m.field().0, "foo baz qux");
        m.press("v a w a w d");
        assert_eq!(m.field().0, "foo ");
        let mut m = Machine::editing("foo bar", 5);
        m.press("v i w i w d");
        assert_eq!(m.field().0, "foo ");
    }

    #[test]
    fn a_bound_ctrl_o_runs_one_normal_command_from_insert_mode() {
        let mut m = Machine::editing("foo bar baz", 0);
        m.bind("text_insert", "<c-o>", &["normal_once"]);
        m.press("i x <c-o> $");
        assert_eq!(m.mode(), VimMode::TextInsert);
        m.press("y <c-o> 0 <c-o> d w z");
        assert_eq!(m.field().0, "zbar bazy");
        assert_eq!(m.mode(), VimMode::TextInsert);
        m.press("<c-o> f a q <c-o> <esc> w");
        assert_eq!(m.field().0, "zbqwar bazy");
        assert_eq!(m.mode(), VimMode::TextInsert);
    }

    #[test]
    fn bound_ctrl_e_and_ctrl_y_scroll_the_view_keeping_the_cursor_in_it() {
        let mut m = Machine::new(20);
        m.bind("timing", "<c-e>", &["scroll_line_down"]);
        m.bind("timing", "<c-y>", &["scroll_line_up"]);
        m.core.editor.viewport.height = 5;
        m.core
            .editor
            .settings
            .edit(|settings| settings.scrolloff = 0);
        m.press("T g g 2 j <c-e>");
        assert_eq!((m.core.editor.viewport.top, m.current()), (1, Some(2)));
        m.press("3 <c-e>");
        assert_eq!((m.core.editor.viewport.top, m.current()), (4, Some(4)));
        m.press("9 9 <c-e>");
        assert_eq!((m.core.editor.viewport.top, m.current()), (15, Some(15)));
        // the view follows the cursor only when drawn, not here
        m.press("<c-y> G");
        assert_eq!((m.core.editor.viewport.top, m.current()), (14, Some(19)));
        m.press("2 <c-y>");
        assert_eq!((m.core.editor.viewport.top, m.current()), (12, Some(16)));
    }

    #[test]
    fn a_bound_star_in_the_grid_searches_the_current_subtitle_s_first_word() {
        let mut m = Machine::new(4);
        let subs = &mut m.core.documents.active_mut().unwrap().document.subs;
        for (index, text) in [r"{\i1}- \Nfoo bar", "foobar", "foo, a", "a foo"]
            .into_iter()
            .enumerate()
        {
            subs.line_mut(index).text = text.to_owned();
        }
        m.bind("timing", "*", &["search_word"]);
        m.press("T g g *");
        assert_eq!(m.current(), Some(2));
        m.press("*");
        assert_eq!(m.current(), Some(3));
    }

    #[test]
    fn a_bound_ctrl_v_types_the_next_key_as_it_is() {
        let mut m = Machine::editing("ab", 0);
        m.bind("text_insert", "<c-v>", &["await_char", "insert_literal"]);
        m.press("i <c-v> <tab> <c-v> <esc> <c-v> <lt> x <esc>");
        assert_eq!(m.field().0, "\t<xab");
        assert_eq!(m.mode(), VimMode::TextNormal);
    }

    #[test]
    fn a_mark_goes_back_to_its_line_where_it_moved() {
        let mut m = Machine::timing(5);
        m.press("j j m a g g ` a");
        assert_eq!(m.current(), Some(2));
        m.press("g g d d ` a");
        assert_eq!(m.current(), Some(1));
        assert_eq!(m.texts()[1], "line 2");
        m.press("` b");
        assert_eq!(m.current(), Some(1));
        assert_eq!(m.core.editor.flash.as_deref(), Some("mark not set: b"));
    }

    #[test]
    fn ctrl_o_and_ctrl_i_walk_the_lines_jumps_left() {
        let mut m = Machine::timing(6);
        m.press("j j G j j k m a g g");
        assert_eq!(m.current(), Some(0));
        // j and k are no jumps: G left line 2 and gg line 4
        m.press("<c-o>");
        assert_eq!(m.current(), Some(4));
        m.press("<c-o>");
        assert_eq!(m.current(), Some(2));
        m.press("<c-i> <c-i>");
        assert_eq!(m.current(), Some(0));
        m.press("<c-i>");
        assert_eq!(m.core.editor.flash.as_deref(), Some("At the newest jump"));
        m.press("2 <c-o>");
        assert_eq!(m.current(), Some(2));
        m.press("` a");
        m.press("<c-o>");
        assert_eq!(m.current(), Some(2));
        // a line number on the command line jumps too
        m.press(": 5 <enter>");
        m.press("<c-o>");
        assert_eq!(m.current(), Some(2));
    }

    #[test]
    fn a_key_that_is_no_character_drops_the_wait_for_a_mark() {
        let mut m = Machine::timing(3);
        m.press("j m <esc>");
        assert_eq!(m.mode(), VimMode::Timing);
        assert!(m.core.editor.marks.is_empty());
        m.press("j");
        assert_eq!(m.current(), Some(2));
    }

    #[test]
    fn a_yank_leaves_the_cursor_on_the_start_of_what_it_took() {
        for (keys, current) in [("v j j y", 0), ("j y g g", 0), ("j j y k", 1), ("y j", 0)] {
            let mut m = Machine::timing(5);
            m.press(keys);
            assert_eq!(m.current(), Some(current), "{keys}");
        }
        let mut m = Machine::editing("foo bar", 0);
        m.press("w v e y P");
        assert_eq!(m.field().0, "foo barbar");
        let mut m = Machine::editing("foo bar", 0);
        m.press("$ y 0");
        assert_eq!(m.field().1, 0);
    }

    #[test]
    fn dge_takes_the_character_under_the_cursor_too() {
        let mut m = Machine::editing("foo bar baz", 8);
        m.press("d g e");
        assert_eq!(m.field(), ("foo baaz", 6));
    }

    #[test]
    fn dw_stops_at_the_end_of_its_row() {
        for (cursor, keys, left) in [
            (6, "d w", "one tw\nthree"),
            (4, "d w", "one \nthree"),
            (0, "2 d w", "\nthree"),
            (0, "3 d w", ""),
        ] {
            let mut m = Machine::editing("one two\nthree", cursor);
            m.press(keys);
            assert_eq!(m.field().0, left, "{keys} at {cursor}");
        }
        let mut m = Machine::editing("one\n\ntwo", 4);
        m.press("d w");
        assert_eq!(m.field().0, "one\ntwo");
    }

    #[test]
    fn j_and_k_under_an_operator_take_whole_subtitles_and_stop_at_the_edge() {
        let rows = |current| {
            let mut m = Machine::new(5);
            let subs = &mut m.core.documents.active_mut().unwrap().document.subs;
            subs.line_mut(1).text = "one two\nthree four".to_owned();
            subs.set_current(Some(current));
            m.core.sync_merged_edit();
            m
        };
        let mut m = rows(1);
        m.press("d d");
        assert_eq!(m.texts(), ["line 0", "line 2", "line 3", "line 4"]);
        assert_eq!(register(&m, '"'), ("one two\nthree four".to_owned(), 1));
        assert_eq!((m.current(), m.mode()), (Some(1), VimMode::TextNormal));
        let mut m = rows(1);
        m.press("y y");
        assert_eq!(register(&m, '"'), ("one two\nthree four".to_owned(), 1));
        assert_eq!(m.texts().len(), 5);
        let mut m = rows(0);
        m.press("d 3 j");
        assert_eq!(m.texts(), ["line 4"]);
        assert_eq!(register(&m, '"').1, 4);
        let mut m = rows(1);
        m.press("y j");
        assert_eq!(
            register(&m, '"'),
            ("one two\nthree four\nline 2".to_owned(), 2)
        );
        assert_eq!(m.current(), Some(1));
        let mut m = rows(2);
        m.press("y k");
        assert_eq!((register(&m, '"').1, m.current()), (2, Some(1)));
        let mut m = rows(2);
        m.press("d k");
        assert_eq!(m.texts(), ["line 0", "line 3", "line 4"]);
        let mut m = rows(1);
        m.press("c c x <esc>");
        assert_eq!(m.texts(), ["line 0", "x", "line 2", "line 3", "line 4"]);
        assert_eq!(register(&m, '"'), ("one two\nthree four".to_owned(), 1));
        let mut m = rows(1);
        m.press("c j x <esc>");
        assert_eq!(m.texts(), ["line 0", "x", "line 3", "line 4"]);
        assert_eq!(
            m.subs().line(1).start_time_ms,
            rows(1).subs().line(1).start_time_ms
        );
        let mut m = rows(1);
        m.press("g U j");
        assert_eq!(m.texts()[1..3], ["ONE TWO\nTHREE FOUR", "LINE 2"]);
        // nothing from the first down or the last up
        for (current, keys) in [(0, "d k"), (4, "d j"), (4, "y j"), (0, "c k")] {
            let mut m = rows(current);
            m.press(keys);
            assert_eq!(m.texts().len(), 5, "{keys}");
            assert_eq!(m.current(), Some(current), "{keys}");
            assert_eq!(m.mode(), VimMode::TextNormal, "{keys}");
            assert_eq!(register(&m, '"'), (String::new(), 0), "{keys}");
        }
    }

    #[test]
    fn charwise_motions_stay_in_the_subtitle() {
        let mut m = Machine::new(3);
        let subs = &mut m.core.documents.active_mut().unwrap().document.subs;
        subs.line_mut(0).text = "one two\nthree four".to_owned();
        m.core.sync_merged_edit();
        m.press("w d g $");
        assert_eq!(m.texts()[..2], ["one \nthree four", "line 1"]);
        assert_eq!(register(&m, '"'), ("two".to_owned(), 0));
        m.press("j 0 d i w");
        assert_eq!(m.texts()[1], " 1");
    }

    #[test]
    fn a_counted_insert_types_its_text_that_many_times() {
        for (keys, text) in [
            ("3 i x y <esc>", "xyxyxyab\ncd"),
            ("2 a x <esc>", "axxb\ncd"),
            ("3 A x <esc>", "ab\ncdxxx"),
            ("3 i x <backspace> <backspace> <esc>", "ab\ncd"),
            ("2 i x <esc> i y <esc>", "xyxab\ncd"),
        ] {
            let mut m = Machine::editing("ab\ncd", 0);
            m.press(keys);
            assert_eq!(m.field().0, text, "{keys}");
        }
    }

    #[test]
    fn g_caret_goes_by_row_and_g_underscore_by_subtitle() {
        let mut m = Machine::editing("ab\n  foo bar  \ncd  ", 9);
        m.press("g ^");
        assert_eq!(m.field().1, 5);
        m.press("g _");
        assert_eq!(m.field().1, 16);
        m.press("0 d g _");
        assert_eq!(m.field().0, "  ");
        let mut m = Machine::editing("ab\n  foo bar  \ncd", 9);
        m.press("d g ^");
        assert_eq!(m.field().0, "ab\n  bar  \ncd");
    }

    #[test]
    fn r_enter_breaks_the_row() {
        let mut m = Machine::editing("abcd", 1);
        m.press("r <enter>");
        assert_eq!(m.field().0, "a\ncd");
        let mut m = Machine::editing("abcd", 0);
        m.press("3 r <enter>");
        assert_eq!(m.field().0, "\nd");
    }

    #[test]
    fn parens_move_by_sentence() {
        let text = "One two. Three four! Five";
        for (cursor, keys, at) in [
            (0, ")", 9),
            (0, "2 )", 21),
            (0, "5 )", 24),
            (15, "(", 9),
            (9, "(", 0),
            (23, "2 (", 9),
        ] {
            let mut m = Machine::editing(text, cursor);
            m.press(keys);
            assert_eq!(m.field().1, at, "{keys}");
        }
        let mut m = Machine::editing(text, 0);
        m.press("d )");
        assert_eq!(m.field().0, "Three four! Five");
        let mut m = Machine::editing(text, 12);
        m.press("d )");
        assert_eq!(m.field().0, format!("One two. {}Five", &text[9..12]));
    }

    #[test]
    fn sentence_objects_take_the_sentence_with_its_blanks() {
        let text = "One two. Three four! Five";
        for (cursor, keys, left) in [
            (0, "d i s", " Three four! Five"),
            (0, "d a s", "Three four! Five"),
            (12, "d a s", "One two. Five"),
            (22, "d a s", "One two. Three four!"),
            (22, "d i s", "One two. Three four! "),
            (8, "d i s", "One two.Three four! Five"),
            (8, "d a s", "One two. Five"),
            (0, "d 2 a s", "Five"),
        ] {
            let mut m = Machine::editing(text, cursor);
            m.press(keys);
            assert_eq!(m.field().0, left, "{cursor} {keys}");
        }
    }

    #[test]
    fn gp_and_gp_capital_put_and_land_after_the_text() {
        let mut m = Machine::editing("abcd", 1);
        m.press("y l");
        m.press("g p");
        assert_eq!(m.field().0, "abbcd");
        assert_eq!(m.field().1, 3);
        m.press("g P");
        assert_eq!(m.field().0, "abbbcd");
        assert_eq!(m.field().1, 4);
    }

    #[test]
    fn gp_on_subtitles_lands_on_the_one_after_them() {
        let mut m = Machine::new(3);
        m.press("y y g p");
        assert_eq!(m.texts().len(), 4);
        assert_eq!(m.current(), Some(2));
        m.press("g g g P");
        assert_eq!(m.texts().len(), 5);
        assert_eq!(m.current(), Some(1));
    }

    /// 10 per character, whatever the style.
    struct Tenfold;

    impl TextMeasurer for Tenfold {
        fn width(&mut self, _: &Document, _: &[AssStyle], _: &str, text: &str) -> i64 {
            10 * i64::try_from(text.chars().count()).unwrap()
        }
    }

    const LONG: &str = "Przypłynęłam taki kawał, a tu wcale nie jest ciekawie. Wracam do domu.";

    /// Texts in a document with the default style, no measurer yet.
    fn with_style(texts: &[&str]) -> Machine {
        let mut m = with_texts(texts);
        let document = &mut m.core.documents.active_mut().unwrap().document;
        document.styles.push(AssStyle::default());
        m
    }

    #[test]
    fn gq_and_gw_rebreak_the_subtitle_and_differ_in_the_cursor() {
        for (keys, cursor) in [("g q q", true), ("g q g q", true), ("g w w", false)] {
            let mut m = with_style(&[LONG, "short"]);
            m.core.editor.services.measurer.set(Some(Box::new(Tenfold)));
            m.press("w w");
            let before = m.field().1;
            m.press(keys);
            let text = m.texts()[0].to_owned();
            assert!(text.contains('\n'), "{keys}");
            assert_eq!(text.replace('\n', " "), LONG, "{keys}");
            assert_eq!(m.current(), Some(0), "{keys}");
            if cursor {
                assert_eq!(m.field().1, text.rfind('\n').unwrap() + 1, "{keys}");
            } else {
                assert_eq!(m.field().1, before, "{keys}");
            }
        }
    }

    #[test]
    fn gq_over_several_subtitles_and_without_a_measurer() {
        let mut m = with_style(&[LONG, LONG, "short"]);
        m.press("g q j");
        assert_eq!(m.texts()[0], LONG);
        m.core.editor.services.measurer.set(Some(Box::new(Tenfold)));
        m.press("g q j");
        assert!(m.texts()[0].contains('\n') && m.texts()[1].contains('\n'));
        assert_eq!(m.texts()[2], "short");
        assert_eq!(m.current(), Some(1));
    }

    #[test]
    fn a_count_takes_dollar_d_and_c_down_that_many_rows() {
        let text = "ab\ncd\nef";
        for (keys, left, at) in [("2 $", "ab\ncd\nef", 4), ("9 $", "ab\ncd\nef", 7)] {
            let mut m = Machine::editing(text, 0);
            m.press(keys);
            assert_eq!(m.field().0, left, "{keys}");
            assert_eq!(m.field().1, at, "{keys}");
        }
        for (keys, left, yanked) in [
            ("2 D", "\nef", "ab\ncd"),
            ("2 d $", "\nef", "ab\ncd"),
            ("2 C x <esc>", "x\nef", "ab\ncd"),
            ("D", "", "ab\ncd\nef"),
        ] {
            let mut m = Machine::editing(text, 0);
            m.press(keys);
            assert_eq!(m.field().0, left, "{keys}");
            assert_eq!(register(&m, '"'), (yanked.to_owned(), 0), "{keys}");
        }
    }

    #[test]
    fn zero_dollar_and_caret_go_by_subtitle_and_their_g_forms_by_row() {
        let text = "  ab\n  cd ef";
        for (cursor, keys, at) in [
            (9, "0", 0),
            (9, "^", 2),
            (2, "$", 11),
            (9, "g 0", 5),
            (9, "g ^", 7),
            (2, "g $", 3),
            (9, "<home>", 0),
            (2, "<end>", 11),
        ] {
            let mut m = Machine::editing(text, cursor);
            m.press(keys);
            assert_eq!(m.field().1, at, "{keys}");
        }
        for (cursor, keys, left, yanked) in [
            (3, "d $", "  a", "b\n  cd ef"),
            (9, "d 0", " ef", "  ab\n  cd"),
            (9, "d ^", "   ef", "ab\n  cd"),
            (3, "d g $", "  a\n  cd ef", "b"),
            (9, "d g 0", "  ab\n ef", "  cd"),
            (3, "D", "  a", "b\n  cd ef"),
        ] {
            let mut m = Machine::editing(text, cursor);
            m.press(keys);
            assert_eq!(m.field().0, left, "{keys}");
            assert_eq!(register(&m, '"'), (yanked.to_owned(), 0), "{keys}");
        }
        // neovim's Y is y$: charwise, to the end of the subtitle
        let mut m = Machine::editing(text, 3);
        m.press("Y");
        assert_eq!(m.field().0, text);
        assert_eq!(register(&m, '"'), ("b\n  cd ef".to_owned(), 0));
        m.press("C x <esc>");
        assert_eq!(m.field().0, "  ax");
        assert_eq!(m.mode(), VimMode::TextNormal);
    }

    #[test]
    fn a_semicolon_after_a_comma_goes_the_finds_way_again() {
        let mut m = Machine::editing("axbxcxdxe", 0);
        // as nvim: f x ; ; , ; ends one x further on than f x ;
        m.press("f x ; ; , ;");
        assert_eq!(m.field().1, 5);
        m.press("d ;");
        assert_eq!(m.field(), ("axbxce", 5));
    }

    #[test]
    fn find_and_till_search_the_whole_subtitle_across_its_rows() {
        let text = "Kaoru!\nBaka musume!";
        for (cursor, keys, at) in [
            (0, "f B", 7),
            // before the B is the row break, where the cursor cannot rest
            (0, "t B", 5),
            (14, "F K", 0),
            (0, "2 f a", 8),
        ] {
            let mut m = Machine::editing(text, cursor);
            m.press(keys);
            assert_eq!(m.field().1, at, "{keys}");
        }
        let mut m = Machine::editing(text, 0);
        m.press("d f B");
        assert_eq!(m.field().0, "aka musume!");
        // normal mode's T is timing mode; T is till only after an operator
        let mut m = Machine::editing(text, 7);
        m.press("y T K");
        assert!(register(&m, '"').0.starts_with("aoru!\n"));
    }

    #[test]
    fn zero_y_dollar_then_p_puts_the_text_rows_and_all_into_the_field() {
        let mut m = Machine::new(2);
        let subs = &mut m.core.documents.active_mut().unwrap().document.subs;
        subs.line_mut(1).text = "Kaoru!\nBaka musume!".to_owned();
        m.core.sync_merged_edit();
        m.press("j 0 y $");
        assert_eq!(register(&m, '"'), ("Kaoru!\nBaka musume!".to_owned(), 0));
        m.press("k $ p");
        assert_eq!(
            m.texts(),
            ["line 0Kaoru!\nBaka musume!", "Kaoru!\nBaka musume!"]
        );
    }

    #[test]
    fn cc_and_s_empty_the_subtitle_keeping_its_timing_and_languages() {
        for keys in ["c c x <esc>", "S x <esc>"] {
            let mut m = Machine::new(3);
            let subs = &mut m.core.documents.active_mut().unwrap().document.subs;
            let line = subs.line_mut(1);
            line.text = "one\ntwo".to_owned();
            line.texts = vec![("ja".to_owned(), "ichi".to_owned())];
            (line.start_time_ms, line.end_time_ms) = (1500, 2500);
            m.core.sync_merged_edit();
            m.press("j");
            m.press(keys);
            assert_eq!(m.texts(), ["line 0", "x", "line 2"], "{keys}");
            let line = m.subs().line(1);
            assert_eq!((line.start_time_ms, line.end_time_ms), (1500, 2500));
            assert_eq!(line.texts, [("ja".to_owned(), "ichi".to_owned())]);
            assert_eq!(register(&m, '"'), ("one\ntwo".to_owned(), 1), "{keys}");
            m.press("p");
            assert_eq!(m.texts(), ["line 0", "x", "one\ntwo", "line 2"], "{keys}");
        }
        // 3cc keeps the first subtitle, empties it, deletes the other two
        let mut m = Machine::new(5);
        m.press("j 3 c c x <esc>");
        assert_eq!(m.texts(), ["line 0", "x", "line 4"]);
        assert_eq!(register(&m, '"').1, 3);
    }

    #[test]
    fn gg_and_g_after_an_operator_take_whole_subtitles() {
        for (current, keys, left) in [
            (2, "d G", vec!["line 0", "line 1"]),
            (2, "d g g", vec!["line 3"]),
            (0, "d 2 G", vec!["line 2", "line 3"]),
            (3, "2 d g g", vec!["line 0"]),
        ] {
            let mut m = Machine::new(4);
            m.core
                .documents
                .active_mut()
                .unwrap()
                .document
                .subs
                .set_current(Some(current));
            m.core.sync_merged_edit();
            m.press(keys);
            assert_eq!(m.texts(), left, "{keys}");
        }
        let mut m = Machine::new(3);
        m.press("j y G");
        assert_eq!(register(&m, '"'), ("line 1\nline 2".to_owned(), 2));
        assert_eq!(m.current(), Some(1));
    }

    #[test]
    fn a_linewise_register_puts_subtitles_and_a_charwise_one_text() {
        let multi_row = || {
            let mut m = Machine::new(3);
            let subs = &mut m.core.documents.active_mut().unwrap().document.subs;
            subs.line_mut(0).text = "one two\nthree".to_owned();
            m.core.sync_merged_edit();
            m
        };
        // ddp swaps a subtitle with the one below, ddP puts it back
        let mut m = multi_row();
        m.press("d d p");
        assert_eq!(m.texts(), ["line 1", "one two\nthree", "line 2"]);
        assert_eq!(m.current(), Some(1));
        let mut m = multi_row();
        m.press("d d P");
        assert_eq!(m.texts(), ["one two\nthree", "line 1", "line 2"]);
        let mut m = multi_row();
        m.press("y y p");
        assert_eq!(
            m.texts(),
            ["one two\nthree", "one two\nthree", "line 1", "line 2"]
        );
        // charwise: text into the field at the cursor, no new subtitle
        for (keys, text) in [
            ("w D p", "one two\nthree"),
            ("w d $ P", "onetwo\nthree "),
            ("d g j p", "tone two\nhree"),
            ("2 l x p", "on etwo\nthree"),
        ] {
            let mut m = multi_row();
            m.press(keys);
            assert_eq!(m.texts().len(), 3, "{keys}");
            assert_eq!(m.texts()[0], text, "{keys}");
            assert_eq!(register(&m, '"').1, 0, "{keys}");
        }
        let mut m = multi_row();
        m.press("j \" a p");
        assert_eq!(
            m.core.editor.flash.as_deref(),
            Some("register \"a is empty")
        );
        assert_eq!(m.texts().len(), 3);
    }

    #[test]
    fn visual_u_and_shift_u_change_the_selection_s_case() {
        for (keys, text) in [
            ("w v e U", "Foo BAR baz"),
            ("v $ u", "foo bar baz"),
            ("w v e g U", "Foo BAR baz"),
            ("w v e g ~", "Foo bAR baz"),
            ("v e g u", "foo Bar baz"),
        ] {
            let mut m = Machine::editing("Foo Bar baz", 0);
            m.press(keys);
            assert_eq!(m.field().0, text, "{keys}");
            assert_eq!(m.mode(), VimMode::TextNormal, "{keys}");
        }
        let mut m = Machine::editing("Foo Bar baz", 0);
        m.press("w v e U");
        assert_eq!(m.field().1, 4);
    }

    #[test]
    fn a_count_and_percent_go_that_far_through_the_document() {
        for (keys, current) in [("5 0 %", 4), ("1 0 0 %", 9), ("1 %", 0), ("j j %", 2)] {
            let mut m = Machine::timing(10);
            m.press(keys);
            assert_eq!(m.current(), Some(current), "{keys}");
        }
        let mut m = Machine::timing(10);
        m.press("d 5 0 %");
        assert_eq!(
            m.texts(),
            ["line 5", "line 6", "line 7", "line 8", "line 9"]
        );
    }

    #[test]
    fn ctrl_r_in_insert_types_a_register_s_text() {
        let mut m = Machine::editing("foo bar", 0);
        m.press("\" a y e w y w A <space> <c-r> \" - <c-r> a <c-r> z !");
        assert_eq!(m.field(), ("foo bar bar-foo!", 16));
        assert_eq!(m.mode(), VimMode::TextInsert);
    }

    #[test]
    fn w_and_cw_on_a_blank_take_just_the_blanks() {
        let mut m = Machine::editing("foo bar baz qux", 3);
        m.press("c w Z <esc>");
        assert_eq!(m.field().0, "fooZbar baz qux");
        let mut m = Machine::editing("foo  bar baz", 3);
        m.press("w");
        assert_eq!(m.field().1, 5);
    }

    #[test]
    fn text_visual_capitals_take_whole_subtitles() {
        let mut m = Machine::new(3);
        m.press("v l D");
        assert_eq!(m.texts(), ["line 1", "line 2"]);
        assert_ne!(m.mode(), VimMode::TextVisual);
        let mut m = Machine::new(3);
        m.press("v l Y");
        assert_eq!(register(&m, '"'), ("line 0".to_owned(), 1));
        assert_eq!(m.texts(), ["line 0", "line 1", "line 2"]);
        let mut m = Machine::new(3);
        m.press("l v l C X <esc>");
        assert_eq!(m.texts(), ["X", "line 1", "line 2"]);
    }

    #[test]
    fn text_visual_i_and_a_type_at_the_start_and_after_the_selection() {
        let mut m = Machine::editing("abc def ghi", 4);
        m.press("v l A X <esc>");
        assert_eq!(m.field().0, "abc deXf ghi");
        let mut m = Machine::editing("abc def ghi", 5);
        m.press("v h A X <esc>");
        assert_eq!(m.field().0, "abc deXf ghi");
        let mut m = Machine::editing("abc def ghi", 4);
        m.press("v l I X <esc>");
        assert_eq!(m.field().0, "Xabc def ghi");
    }

    #[test]
    fn word_objects_take_blanks_and_counts_as_vims() {
        // the expected texts are nvim's
        let cases = [
            ("foo   bar baz", 4, "d a w", "foo baz"),
            ("foo bar\nbaz", 5, "d a w", "foo\nbaz"),
            ("foo   \nbar x", 4, "d a w", "foo x"),
            ("a b c d", 0, "d 2 a w", "c d"),
            ("a b c d", 1, "d 2 a w", "a d"),
            ("a b c d", 1, "d 3 i w", "ac d"),
            ("foo bar.", 5, "d a w", "foo."),
            ("a b c", 4, "d 2 a w", "a b c"),
            ("a b\nc d", 2, "d 2 a w", "a d"),
            ("a b\nc d", 2, "d 2 i w", "a  d"),
            ("  foo bar", 2, "d a w", "  bar"),
            ("x\n  foo", 4, "d a w", "x\n  "),
            ("foo bar   ", 5, "d a w", "foo "),
            ("foo bar   ", 8, "d a w", "foo bar   "),
            ("foo bar baz qux", 0, "v 3 i w d", " baz qux"),
            ("foo bar baz qux", 0, "d 2 a W", "baz qux"),
        ];
        for (text, cursor, keys, expected) in cases {
            let mut m = Machine::editing(text, cursor);
            m.press(keys);
            assert_eq!(m.field().0, expected, "{text:?} {keys}");
        }
    }

    #[test]
    fn pair_objects_take_a_count() {
        // the expected texts are nvim's
        let cases = [
            ("a (b (c) d) e", 6, "d 2 i (", "a () e"),
            ("a (b (c) d) e", 6, "d 2 a (", "a  e"),
            ("a (b (c) d) e", 6, "d 3 i (", "a (b (c) d) e"),
            ("x \"ab\" y", 3, "d 2 i \"", "x  y"),
            ("x \"ab\" y", 3, "d 2 a \"", "x y"),
        ];
        for (text, cursor, keys, expected) in cases {
            let mut m = Machine::editing(text, cursor);
            m.press(keys);
            assert_eq!(m.field().0, expected, "{text:?} {keys}");
        }
    }

    #[test]
    fn the_field_cursor_never_ends_past_the_last_character() {
        let mut m = Machine::editing("foo bar baz", 0);
        m.press("$ d a w");
        assert_eq!(m.field(), ("foo bar", 6));
        let mut m = Machine::editing("one two\nthree four", 0);
        m.press("e e e e e");
        assert_eq!(m.field().1, 17);
    }

    #[test]
    fn marks_work_in_the_field_editor_and_are_no_change() {
        let mut m = Machine::editing("abc", 0);
        m.press("x m z <c-.>");
        assert_eq!(m.field(), ("c", 0));
        assert!(m.core.editor.marks.get('z').is_some());
        m.press("m <esc>");
        assert_eq!(m.mode(), VimMode::TextNormal);
    }

    /// Where the cursor is: the current line, and the text cursor's byte.
    fn spot(m: &Machine) -> (Option<usize>, usize) {
        (m.current(), edit(m).1)
    }

    #[test]
    fn backtick_goes_to_the_marks_column_and_quote_to_its_first_non_blank() {
        let mut m = with_texts(&["  ab cd", "xyz"]);
        m.press("w l m a j");
        assert_eq!(spot(&m), (Some(1), 2));
        m.press("` a");
        assert_eq!(spot(&m), (Some(0), 3));
        m.press("j ' a");
        assert_eq!(spot(&m), (Some(0), 2));
        m.press("' b");
        assert_eq!(m.core.editor.flash.as_deref(), Some("mark not set: b"));
    }

    #[test]
    fn two_quotes_or_backticks_go_back_to_before_the_last_jump() {
        let mut m = with_texts(&["a", "bcd", "e", "f"]);
        m.press("j l l m a G");
        assert_eq!(spot(&m), (Some(3), 0));
        m.press("` `");
        assert_eq!(spot(&m), (Some(1), 2));
        m.press("' '");
        assert_eq!(spot(&m), (Some(3), 0));
        // a jump within the line is one too
        m.press("` a 0 ` a ` `");
        assert_eq!(spot(&m), (Some(1), 0));
    }

    #[test]
    fn operators_span_up_to_a_mark() {
        let cases = [
            ("j m a j j d ' a", vec!["a"], (Some(0), 0)),
            (
                "j j j m a k k y ' a p",
                vec!["a", "bcdef", "bcdef", "e", "f", "e", "f"],
                (Some(2), 0),
            ),
            (
                "j l m a l l l d ` a",
                vec!["a", "bf", "e", "f"],
                (Some(1), 1),
            ),
            (
                "j l l l l m a 0 l c ` a X <esc>",
                vec!["a", "bXf", "e", "f"],
                (Some(1), 1),
            ),
            ("m a j d ` a", vec!["e", "f"], (Some(0), 0)),
            ("j d ` z", vec!["a", "bcdef", "e", "f"], (Some(1), 0)),
        ];
        for (keys, texts, at) in cases {
            let mut m = with_texts(&["a", "bcdef", "e", "f"]);
            m.press(keys);
            assert_eq!(m.texts(), texts, "{keys}");
            assert_eq!(spot(&m), at, "{keys}");
            assert_eq!(m.mode(), VimMode::TextNormal, "{keys}");
        }
    }

    #[test]
    fn timing_modes_line_operators_go_up_to_a_mark() {
        let mut m = Machine::timing(4);
        m.press("m a j j d ` a");
        assert_eq!(m.texts(), ["line 3"]);
        assert_eq!(m.mode(), VimMode::Timing);
    }

    #[test]
    fn the_special_marks_are_set_as_vims() {
        let cases = [
            // the last change
            ("j l l x k ` .", (Some(1), 2)),
            // where insert mode was left, before <esc> stepped back
            ("j A X Y <esc> k ` ^", (Some(1), 6)),
            // the last visual selection's ends
            ("j l v l l <esc> 0 ` <lt>", (Some(1), 1)),
            ("j l v l l <esc> 0 ` <gt>", (Some(1), 3)),
            ("j V j <esc> ` <lt>", (Some(1), 0)),
            ("j V j <esc> ` <gt>", (Some(2), 0)),
            // what an operator took
            ("j l y e 0 ` [", (Some(1), 1)),
            ("j l y e 0 ` ]", (Some(1), 4)),
            ("j y j G ' ]", (Some(2), 0)),
            // a delete leaves them where the text was
            ("j l d l 0 ` [", (Some(1), 1)),
            ("j l d l 0 ` ]", (Some(1), 1)),
            ("j d d ` [", (Some(1), 0)),
            ("j d d ` ]", (Some(1), 0)),
            // what was typed
            ("j l c e X Y <esc> 0 ` [", (Some(1), 1)),
            ("j l c e X Y <esc> 0 ` ]", (Some(1), 2)),
            // m sets them too
            ("j l m [ 0 ` [", (Some(1), 1)),
        ];
        for (keys, at) in cases {
            let mut m = with_texts(&["a", "bcdef", "e", "f"]);
            m.press(keys);
            assert_eq!(spot(&m), at, "{keys}");
        }
    }

    #[test]
    fn dash_a_and_dash_s_focus_the_actor_and_the_style() {
        let mut m = Machine::new(2);
        m.press("- a");
        assert_eq!(m.core.editor.modal.normal_field, FieldName::Actor);
        m.press("- s");
        assert_eq!(m.core.editor.modal.normal_field, FieldName::Style);
    }

    #[test]
    fn block_visual_works_on_a_column_of_rows() {
        let cases = [
            // keys, the text after
            ("l <c-v> j l d", "ad\neh\nijkl"),
            ("l <c-v> j l x", "ad\neh\nijkl"),
            ("l <c-v> j l y", "abcd\nefgh\nijkl"),
            ("<c-v> j I X <esc>", "Xabcd\nXefgh\nijkl"),
            ("l <c-v> j l A X <esc>", "abcXd\nefgXh\nijkl"),
            ("l <c-v> j l c Z <esc>", "aZd\neZh\nijkl"),
            ("l <c-v> j l ~", "aBCd\neFGh\nijkl"),
            // O goes to the block's other corner, the same block
            ("l <c-v> j l O d", "ad\neh\nijkl"),
            // <c-v> again leaves, v turns it charwise
            ("<c-v> j <c-v> l", "abcd\nefgh\nijkl"),
        ];
        for (keys, after) in cases {
            let mut m = with_texts(&["abcd\nefgh\nijkl"]);
            m.press(keys);
            assert_eq!(m.texts()[0], after, "{keys}");
        }
        // short rows are skipped, but A pads them
        let mut m = with_texts(&["ab\nc\nabcd"]);
        m.press("l <c-v> j j l d");
        assert_eq!(m.texts()[0], "a\nc\nad");
        let mut m = with_texts(&["ab\nc\nabcd"]);
        m.press("l <c-v> j j A X <esc>");
        assert_eq!(m.texts()[0], "abX\nc X\nabXcd");
        // the block yanks as rows
        let mut m = with_texts(&["abcd\nefgh"]);
        m.press("l <c-v> j l y");
        assert_eq!(m.mode(), VimMode::TextNormal);
        assert_eq!(
            m.core.editor.registers.get(RegisterName::Unnamed).text(),
            "bc\nfg"
        );
    }

    #[test]
    fn backtick_quotes_are_text_objects() {
        let mut m = with_texts(&["a `bc` d", "a `bc` d"]);
        m.press("f b d i `");
        assert_eq!(m.texts()[0], "a `` d");
        m.press("j 0 f b d a `");
        assert_eq!(m.texts()[1], "a d");
    }

    #[test]
    fn paragraph_objects_take_whole_rows() {
        let mut m = with_texts(&["a\nb\n\nc\nd", "a\nb\n\nc\nd", "a\nb\n\nc"]);
        m.press("d i p");
        assert_eq!(m.texts()[0], "\nc\nd");
        m.press("j 0 d a p");
        assert_eq!(m.texts()[1], "c\nd");
        m.press("j 0 f c d a p");
        assert_eq!(m.texts()[2], "a\nb");
    }

    #[test]
    fn tag_objects_take_the_block_around_the_cursor() {
        let mut m = with_texts(&["a <i>b <b>c</b> d</i> e", "a <i>b <b>c</b> d</i> e"]);
        m.press("f c d i t");
        assert_eq!(m.texts()[0], "a <i>b <b></b> d</i> e");
        m.press("j 0 f c d 2 a t");
        assert_eq!(m.texts()[1], "a  e");
    }

    #[test]
    fn g_semicolon_and_g_comma_walk_the_change_list() {
        let mut m = with_texts(&["a", "bcd", "e", "f"]);
        m.press("j l x G k x g g g ;");
        assert_eq!(spot(&m), (Some(2), 0));
        m.press("g ;");
        assert_eq!(spot(&m), (Some(1), 1));
        m.press("g ;");
        assert_eq!(spot(&m), (Some(1), 1));
        assert_eq!(m.core.editor.flash.as_deref(), Some("At the oldest change"));
        m.press("g ,");
        assert_eq!(spot(&m), (Some(2), 0));
        // a count past the end goes as far as the list does
        m.press("x g g 9 g ;");
        assert_eq!(spot(&m), (Some(1), 1));
        m.press("2 g ,");
        assert_eq!(spot(&m), (Some(2), 0));
    }

    #[test]
    fn zq_quits_discarding_and_zz_refuses_without_a_file() {
        for start in [VimMode::TextNormal, VimMode::Timing] {
            let mut m = Machine::new(2);
            m.core.editor.set_mode(start);
            m.press("d d Z Q");
            assert!(m.core.editor.quit_requested, "{start:?}");
        }
        // :x saves first, and a document with no file can't be
        let mut m = Machine::new(2);
        m.press("d d Z");
        assert!(dispatch_key(&mut m.core, &m.registry, "Z").is_err());
        assert!(!m.core.editor.quit_requested);
    }

    #[test]
    fn repeat_change_plays_the_last_edit_again() {
        let cases = [
            ("x .", ("cdef gh", 0)),
            ("x 2 .", ("def gh", 0)),
            ("2 x .", ("ef gh", 0)),
            ("2 x 1 .", ("def gh", 0)),
            ("d w .", ("", 0)),
            ("x l l .", ("bcef gh", 2)),
            ("x u .", ("bcdef gh", 0)),
            ("c w X Y <esc> w .", ("XY XY", 4)),
            ("x . u .", ("cdef gh", 0)),
        ];
        for (keys, expected) in cases {
            let mut m = Machine::editing("abcdef gh", 0);
            m.press(keys);
            assert_eq!(m.field(), expected, "{keys}");
        }
    }

    #[test]
    fn a_count_on_repeat_change_replaces_the_changes_count() {
        // as nvim: 3dw then 2. deletes five words, not nine
        let cases = [
            ("3 d w 2 .", "f g h i"),
            ("2 d 2 w 3 .", "h i"),
            ("d 2 w .", "e f g h i"),
            ("\" a 2 d w 3 .", "f g h i"),
        ];
        for (keys, expected) in cases {
            let mut m = Machine::editing("a b c d e f g h i", 0);
            m.press(keys);
            assert_eq!(m.field().0, expected, "{keys}");
        }
    }

    #[test]
    fn repeat_change_skips_ex_lines_and_at_colon_repeats_them() {
        let mut m = Machine::editing("abcabc", 0);
        m.press("x : s / c / X / g <enter>");
        assert_eq!(m.field().0, "bXabX");
        // the . is the x's, not the :s's
        m.press(".");
        assert_eq!(m.field().0, "XabX");
        let mut m = Machine::new(3);
        m.press(": s / l / L / <enter> j @ : j @ @");
        assert_eq!(m.texts(), ["Line 0", "Line 1", "Line 2"]);
        m.press("u @ :");
        assert_eq!(m.texts(), ["Line 0", "Line 1", "Line 2"]);
    }

    #[test]
    fn repeat_change_does_nothing_in_visual_mode() {
        let mut m = Machine::editing("abcdef gh", 0);
        m.press("x l v .");
        assert_eq!(m.field(), ("bcdef gh", 1));
        assert_eq!(m.mode(), VimMode::TextVisual);
    }

    #[test]
    fn repeat_change_types_an_input_methods_text_again() {
        let mut m = Machine::editing("ab", 0);
        m.press("i");
        m.core.editor.type_text("日本");
        m.press("<esc> .");
        assert_eq!(m.texts(), ["日日本本ab"]);
    }

    #[test]
    fn repeat_change_repeats_a_grid_edit_in_timing_mode() {
        let mut m = Machine::timing(4);
        m.press("d d <c-.>");
        assert_eq!(m.texts(), ["line 2", "line 3"]);
    }

    #[test]
    fn macros_record_with_q_and_play_with_at() {
        let cases = [
            ("q a x l q @ a", ("bdef gh", 2)),
            ("q a x q 2 @ a", ("def gh", 0)),
            ("q a x q @ a @ @", ("def gh", 0)),
            ("q a c w X <esc> q w @ a", ("X X", 2)),
            ("q a x q q A l q @ a", ("bdef gh", 2)),
        ];
        for (keys, expected) in cases {
            let mut m = Machine::editing("abcdef gh", 0);
            m.press(keys);
            assert_eq!(m.field(), expected, "{keys}");
        }
    }

    #[test]
    fn macros_live_in_the_registers() {
        let mut m = Machine::editing("abcdef", 0);
        m.press("q a x l q");
        let held = |m: &Machine, name| m.core.editor.registers.get(name).text().to_owned();
        assert_eq!(held(&m, RegisterName::Named(0)), "xl");
        // recording is no yank: `"` still holds what `x` deleted
        assert_eq!(held(&m, RegisterName::Unnamed), "a");
        // a register written another way plays, too
        m.core.editor.registers.set_text(
            RegisterName::Named(1),
            crate::registers::WriteKind::Yank,
            "x<esc>",
            false,
        );
        m.press("@ b");
        assert_eq!(m.field(), ("bdef", 1));
        m.press("\" a p");
        assert_eq!(m.texts(), ["bdxlef"]);
    }

    #[test]
    fn dot_steps_a_numbered_register_on() {
        let mut m = Machine::timing(4);
        m.press("\" a d d \" a d d \" a d d");
        let [one, two, three] = ['1', '2', '3'].map(|name| register(&m, name).0);
        assert_ne!(one, two);
        m.press("\" 1 P");
        assert_eq!(m.texts()[0], one);
        m.press("u .");
        assert_eq!(m.texts()[0], two);
        m.press("u .");
        assert_eq!(m.texts()[0], three);
        // a named register is no sequence
        m.press("u \" a P u .");
        assert_eq!(m.texts()[0], one);
    }

    #[test]
    fn a_macro_records_another_macros_key_not_its_keys() {
        let mut m = Machine::editing("abcdef", 0);
        m.press("q b x q q a @ b q");
        m.press("q b l q @ a");
        assert_eq!(m.field(), ("cdef", 2));
        assert_eq!(m.core.editor.modal.macros.recording(), None);
    }

    #[test]
    fn a_macro_that_plays_itself_stops() {
        let mut m = Machine::timing(3);
        m.core.editor.registers.set_text(
            RegisterName::Named(0),
            crate::registers::WriteKind::Yank,
            "@a",
            false,
        );
        let result = dispatch_key(&mut m.core, &m.registry, "@")
            .and_then(|()| dispatch_key(&mut m.core, &m.registry, "a"));
        assert!(matches!(result, Err(CommandError::TooDeep)), "{result:?}");
        assert_eq!(m.core.editor.modal.macros.recording(), None);
    }

    #[test]
    fn a_failing_motion_stops_a_recursive_macro() {
        let mut m = Machine::timing(3);
        m.press("q a j q q A @ a q");
        m.press("g g @ a");
        // the last line's `j` fails: no TooDeep, no keys left to run
        assert_eq!(m.current(), Some(2));
        // and with a count, the rest of the plays are dropped, too
        m.press("g g 5 @ a");
        assert_eq!(m.current(), Some(2));
        // the failure ends with the macro: the next one plays
        m.press("g g @ a");
        assert_eq!(m.current(), Some(2));
    }

    #[test]
    fn a_failing_motion_in_text_mode_stops_a_macro() {
        let mut m = Machine::editing("a", 0);
        m.core.editor.registers.set_text(
            RegisterName::Named(0),
            crate::registers::WriteKind::Yank,
            "lx",
            false,
        );
        // `l` at the end of the text fails, so `x` never runs
        m.press("@ a");
        assert_eq!(m.texts(), ["a"]);
        m.press("x");
        assert_eq!(m.texts(), [""]);
    }

    #[test]
    fn playing_an_empty_register_says_so() {
        let mut m = Machine::timing(3);
        m.press("@ @");
        assert_eq!(m.core.editor.flash.as_deref(), Some("no macro played yet"));
        m.press("@ z");
        assert_eq!(
            m.core.editor.flash.as_deref(),
            Some("macro not recorded: z")
        );
    }

    #[test]
    fn insert_mode_types_and_esc_writes_it_back() {
        // test_text_insert_typing_and_escape
        let mut m = Machine::editing("ab", 0);
        m.press("i x <space> <backspace> y <esc>");
        assert_eq!(m.mode(), VimMode::TextNormal);
        assert_eq!(m.field(), ("xyab", 1));
        assert_eq!(m.texts(), ["xyab"]);
        m.press("A <enter> c <esc>");
        assert_eq!(m.field(), ("xyab\nc", 5));
    }

    #[test]
    fn counts_go_to_the_text_commands() {
        // test_x_deletes_character_and_p_pastes_it_back
        let mut m = Machine::editing("abcdef", 1);
        m.press("2 x");
        assert_eq!(m.field(), ("adef", 1));
        m.press("3 L");
        assert_eq!(m.field(), ("adef", 3));
        m.press("~");
        assert_eq!(m.texts(), ["adeF"]);
    }

    #[test]
    fn r_takes_the_next_key_and_esc_drops_it() {
        // test_r_replaces_character_under_cursor
        let mut m = Machine::editing("abc", 0);
        m.press("2 r x");
        // the cursor ends after the replacement, as replace_range leaves it
        assert_eq!(m.field(), ("xxc", 2));
        assert_eq!(m.texts(), ["xxc"]);
        m.press("r <esc> x");
        assert_eq!(m.field(), ("xx", 1));
    }

    #[test]
    fn an_operator_runs_on_a_field_motion_with_both_counts() {
        // test_operator_counts_multiply
        let mut m = Machine::editing("abcdefgh", 0);
        m.press("d L");
        assert_eq!(m.field(), ("bcdefgh", 0));
        m.press("2 d 3 L");
        assert_eq!(m.field(), ("h", 0));
        assert_eq!(m.mode(), VimMode::TextNormal);
        assert_eq!(m.core.editor.registers.unnamed().text(), "bcdefg");
        assert_eq!(m.texts(), ["h"]);
    }

    #[test]
    fn an_operator_doubled_runs_on_the_line() {
        // test_cc_and_guu_gugu
        let mut m = Machine::editing("abc", 1);
        m.press("g U U");
        assert_eq!(m.field(), ("ABC", 0));
        m.press("g u g u");
        assert_eq!(m.field(), ("abc", 0));
        m.press("c c x <esc>");
        assert_eq!(m.texts(), ["x"]);
    }

    #[test]
    fn an_operator_with_an_unbound_key_is_dropped() {
        let mut m = Machine::editing("abc", 0);
        m.press("d <f12> L");
        assert_eq!(m.field(), ("abc", 1));
        assert_eq!(m.core.editor.modal.input.operator.command, None);
    }

    #[test]
    fn esc_in_text_normal_mode_stays_in_merged_normal_mode() {
        let mut m = Machine::editing("abc", 0);
        m.press("x <esc>");
        assert_eq!(m.mode(), VimMode::TextNormal);
        assert_eq!(m.field(), ("bc", 0));
        assert_eq!(m.texts(), ["bc"]);
    }

    #[test]
    fn visual_mode_selects_with_field_motions() {
        // test_text_visual_delete_removes_selection_inclusive
        let mut m = Machine::editing("abcdef", 1);
        m.press("v 2 L d");
        assert_eq!(m.field(), ("aef", 1));
        assert_eq!(m.mode(), VimMode::TextNormal);
        m.press("v L r z");
        assert_eq!(m.field(), ("azz", 1));
        assert_eq!(m.mode(), VimMode::TextNormal);
    }

    fn open_popup(m: &mut Machine, name: &str) {
        cmd::ex::execute(&mut m.core, &m.registry, name).unwrap();
        assert_eq!(m.mode(), VimMode::Overlay, "{name}");
    }

    fn selected(m: &Machine) -> String {
        let overlay = m.core.editor.modal.overlay.as_ref().unwrap();
        overlay.rows[overlay.selected_row().unwrap()].clone()
    }

    #[test]
    fn a_popup_moves_its_selection_with_counts_and_scrolls_after_it() {
        let mut m = Machine::new(1);
        open_popup(&mut m, "themes");
        let rows = m.core.editor.modal.overlay.as_ref().unwrap().rows.len();
        assert!(rows > 1, "the bundled themes");
        m.core
            .editor
            .modal
            .overlay
            .as_mut()
            .unwrap()
            .list
            .visible_rows = 1;
        m.press("j");
        assert_eq!(
            m.core
                .editor
                .modal
                .overlay
                .as_ref()
                .unwrap()
                .list
                .selected_index,
            1
        );
        assert_eq!(
            m.core
                .editor
                .modal
                .overlay
                .as_ref()
                .unwrap()
                .list
                .viewport_offset,
            1
        );
        m.press("G");
        assert_eq!(
            m.core
                .editor
                .modal
                .overlay
                .as_ref()
                .unwrap()
                .list
                .selected_index,
            rows - 1
        );
        m.press("g g");
        assert_eq!(
            m.core
                .editor
                .modal
                .overlay
                .as_ref()
                .unwrap()
                .list
                .selected_index,
            0
        );
    }

    #[test]
    fn slash_filters_a_popup_and_escape_clears_it_before_closing_it() {
        let mut m = Machine::new(1);
        open_popup(&mut m, "themes");
        let all = m.core.editor.modal.overlay.as_ref().unwrap().rows.clone();
        let wanted = all
            .last()
            .unwrap()
            .trim_start_matches(['*', ' '])
            .to_owned();
        let typed: Vec<String> = wanted.chars().map(String::from).collect();
        m.press("/");
        for key in &typed {
            m.press(key);
        }
        assert!(selected(&m).ends_with(&wanted));
        m.press("<enter>");
        m.press("q");
        assert_eq!(
            m.mode(),
            VimMode::TextNormal,
            "q closes once the filter is typed"
        );

        open_popup(&mut m, "themes");
        m.press("/ q");
        assert_eq!(m.mode(), VimMode::Overlay, "q is text while filtering");
        m.press("<esc>");
        assert_eq!(m.mode(), VimMode::Overlay, "escape cleared the filter");
        assert!(
            m.core
                .editor
                .modal
                .overlay
                .as_ref()
                .unwrap()
                .list
                .filter_text
                .is_empty()
        );
        m.press("<esc>");
        assert_eq!(m.mode(), VimMode::TextNormal);
        assert!(m.core.editor.modal.overlay.is_none());
    }

    #[test]
    fn enter_applies_selected_theme_and_stays_open() {
        let mut m = Machine::new(1);
        open_popup(&mut m, "themes");
        let other = {
            let overlay = m.core.editor.modal.overlay.as_ref().unwrap();
            overlay
                .rows
                .iter()
                .map(|row| row.trim_start_matches(['*', ' ']).to_owned())
                .find(|name| *name != m.core.editor.settings.theme)
                .unwrap()
        };
        m.press("/");
        for key in other.chars() {
            m.press(&key.to_string());
        }
        m.press("<enter> <enter>");
        assert_eq!(m.mode(), VimMode::Overlay);
        assert_eq!(m.core.editor.settings.theme, other);
        let marked: Vec<&str> = m
            .core
            .editor
            .modal
            .overlay
            .as_ref()
            .unwrap()
            .rows
            .iter()
            .filter(|row| row.starts_with('*'))
            .map(|row| &row[2..])
            .collect();
        assert_eq!(marked, [other.as_str()]);
        // the first `<esc>` clears the filter, the second is the popup's
        m.press("<esc> <esc>");
        assert_eq!(m.mode(), VimMode::TextNormal);
    }

    #[test]
    fn enter_in_a_popup_with_no_action_does_nothing() {
        let mut m = Machine::new(1);
        open_popup(&mut m, "set all");
        m.press("<enter>");
        assert_eq!(m.mode(), VimMode::Overlay);
    }

    #[test]
    fn closing_a_nested_popup_goes_back_to_its_parent() {
        let mut m = Machine::new(1);
        open_popup(&mut m, "themes");
        let parent = m.core.editor.modal.overlay.take().unwrap();
        let mut child = crate::editor::Overlay::new("Child".to_owned(), vec!["x".to_owned()]);
        child.parent = Some(Box::new(parent));
        m.core.editor.enter_overlay_mode(child);
        m.press("q");
        assert_eq!(m.mode(), VimMode::Overlay);
        assert_eq!(
            m.core.editor.modal.overlay.as_ref().unwrap().title,
            "Themes"
        );
        m.press("<esc>");
        assert_eq!(m.mode(), VimMode::TextNormal);
        assert!(m.core.editor.modal.overlay.is_none());
    }

    #[test]
    fn a_key_in_a_popup_announces_the_overlay_only() {
        let mut m = Machine::new(1);
        open_popup(&mut m, "themes");
        m.core.editor.changes.take();
        m.press("j");
        assert_eq!(m.core.editor.changes.take(), Topic::OVERLAY);
    }

    // <c-t>, one timing-mode key, then back

    fn edit(m: &Machine) -> (&str, usize, usize) {
        let edit = m.core.editor.modal.field_edit.as_ref().unwrap();
        (edit.buffer(), edit.cursor(), edit.subtitle_index)
    }

    /// What `sub_set_time --start` (Lua, so not in this registry) does:
    /// the selected lines' start to the playhead.
    #[derive(Default)]
    struct SetStart;

    impl Command for SetStart {
        const SPEC: StaticSpec =
            StaticSpec::named("sub_set_time").about("stand-in for the Lua one");
        type Kind = AsEdit;
    }

    impl ParseArgs for SetStart {
        type Args<'a> = ();

        fn parse(&self, _: Argv<'_>) -> Result<(), ArgError> {
            Ok(())
        }
    }

    impl Edit for SetStart {
        fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
            let (document, editor, _) = cx.parts();
            let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
            let autoglue = editor.autoglue();
            let frames = editor.services.media.frame_times();
            if let Some(pts) = editor.services.media.position_ms() {
                for index in subs.target_indices() {
                    set_boundary(subs, index, Edge::Start, pts, autoglue, frames);
                }
            }
            Ok(())
        }
    }

    /// What `timing_once` (Lua, so not in this registry) does: `<c-t>`.
    #[derive(Default)]
    struct TimingOnceKey;

    impl Command for TimingOnceKey {
        const SPEC: StaticSpec = StaticSpec::named("timing_once").about("stand-in for the Lua one");
        type Kind = AsEdit;
    }

    impl ParseArgs for TimingOnceKey {
        type Args<'a> = ();

        fn parse(&self, _: Argv<'_>) -> Result<(), ArgError> {
            Ok(())
        }
    }

    impl Edit for TimingOnceKey {
        fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
            enter_timing_once(cx)
        }
    }

    /// `<c-t>` running the stand-in `timing_once`.
    fn bind_ctrl_t(m: &mut Machine) {
        m.registry.add::<TimingOnceKey>().unwrap();
        let keymap = Arc::get_mut(&mut m.core.editor.keymap).unwrap();
        keymap.add(parse_binding_fields(&m.registry, "any", "<c-t>", &["timing_once"]).unwrap());
    }

    /// `m` with a video from the fake backend, the playhead at `pts`, and
    /// the timing keys `b` and `B` setting a start from it.
    fn with_video(mut m: Machine, pts: i64) -> (Machine, TempDir) {
        m.registry.add::<SetStart>().unwrap();
        bind_ctrl_t(&mut m);
        let keymap = Arc::get_mut(&mut m.core.editor.keymap).unwrap();
        for keys in ["bb", "B"] {
            keymap.add(
                parse_binding_fields(&m.registry, "timing", keys, &["sub_set_time", "--start"])
                    .unwrap(),
            );
        }
        let dir = TempDir::new();
        fs::write(dir.path().join("clip.mkv"), b"").unwrap();
        let document = &mut m.core.documents.active_mut().unwrap().document;
        document.source_path = Some(dir.path().join("episode.bsub"));
        document
            .script_info
            .insert("Video File", "clip.mkv".to_owned());
        document.refresh_video_entries();
        let media = &mut m.core.editor.services.media;
        media.install(Box::new(hub_with_tracks(&Rc::default(), Vec::new())));
        media.follow(
            SessionEvent::ActiveDocumentChanged(Some(0)),
            &m.core.documents,
        );
        m.core.editor.settings.edit(|s| s.timing_preview = false);
        assert!(m.core.editor.services.media.seek(pts, true));
        (m, dir)
    }

    fn start_times(m: &Machine) -> Vec<i64> {
        m.subs().iter().map(|line| line.start_time_ms).collect()
    }

    #[test]
    fn ctrl_t_runs_one_timing_key_from_text_insert() {
        let (mut m, _dir) = with_video(Machine::new(3), 42000);
        m.core
            .documents
            .active_mut()
            .unwrap()
            .document
            .subs
            .set_current(Some(1));
        m.press("A x <left> <c-t>");
        assert_eq!(m.mode(), VimMode::Timing);
        assert!(m.core.editor.modal.timing_once.is_some());
        m.press("B");
        assert_eq!(m.mode(), VimMode::TextInsert);
        assert!(m.core.editor.modal.timing_once.is_none());
        assert_eq!(edit(&m), ("line 1x", 6, 1));
        assert_eq!(start_times(&m)[1], 42000);
        m.press("y <esc>");
        assert_eq!(m.texts()[1], "line 1yx");
    }

    #[test]
    fn ctrl_t_waits_for_a_whole_chord() {
        for (setup, mode) in [
            ("", VimMode::TextNormal),
            ("v", VimMode::TextVisual),
            ("V", VimMode::Visual),
            ("i", VimMode::TextInsert),
        ] {
            let (mut m, _dir) = with_video(Machine::new(3), 42000);
            m.core
                .documents
                .active_mut()
                .unwrap()
                .document
                .subs
                .set_current(Some(1));
            m.press("A <esc>");
            if !setup.is_empty() {
                m.press(setup);
            }
            m.press("<c-t> b");
            assert!(m.core.editor.modal.timing_once.is_some(), "{setup}");
            m.press("b");
            assert_eq!(m.mode(), mode, "{setup}");
            assert!(m.core.editor.modal.timing_once.is_none(), "{setup}");
            assert_eq!(start_times(&m)[1], 42000, "{setup}");
        }
    }

    #[test]
    fn ctrl_t_esc_cancels_and_keeps_the_edit() {
        let mut m = Machine::new(3);
        bind_ctrl_t(&mut m);
        m.core
            .documents
            .active_mut()
            .unwrap()
            .document
            .subs
            .set_current(Some(1));
        m.press("A x <c-t> ] <esc>");
        assert_eq!(m.mode(), VimMode::TextInsert);
        assert!(m.core.editor.modal.timing_once.is_none());
        assert!(m.core.editor.modal.input.keys.is_empty());
        assert_eq!(edit(&m).0, "line 1x");
    }

    #[test]
    fn ctrl_t_key_that_moves_lines_reopens_insert_there() {
        let mut m = Machine::new(3);
        bind_ctrl_t(&mut m);
        m.core
            .documents
            .active_mut()
            .unwrap()
            .document
            .subs
            .set_current(Some(1));
        m.press("A x <c-t> j");
        assert_eq!(m.mode(), VimMode::TextInsert);
        assert_eq!(m.texts()[1], "line 1x");
        assert_eq!(m.current(), Some(2));
        assert_eq!(edit(&m).0, "line 2");
        assert_eq!(edit(&m).2, 2);
    }

    #[test]
    fn ctrl_t_does_nothing_on_the_command_line() {
        let mut m = Machine::new(1);
        m.press(": <c-t>");
        assert_eq!(m.mode(), VimMode::CommandLine);
        assert!(m.core.editor.modal.timing_once.is_none());
    }

    #[test]
    fn backslash_unglues_only_the_next_command() {
        let (mut m, _dir) = with_video(Machine::new(0), 800);
        let subs = &mut m.core.documents.active_mut().unwrap().document.subs;
        subs.set_lines(
            [(0, 1000), (1000, 2000)].map(|(start_time_ms, end_time_ms)| SubtitleLine {
                start_time_ms,
                end_time_ms,
                ..SubtitleLine::default()
            }),
        );
        subs.set_current(Some(1));
        m.press("T \\");
        assert_eq!(m.core.editor.flash.as_deref(), Some("next move won't glue"));
        assert!(!m.core.editor.autoglue());
        m.press("B");
        let times = |m: &Machine| -> Vec<(i64, i64)> {
            m.subs()
                .iter()
                .map(|l| (l.start_time_ms, l.end_time_ms))
                .collect()
        };
        assert_eq!(times(&m), [(0, 1000), (800, 2000)]);
        assert!(m.core.editor.autoglue());
        assert!(m.core.editor.services.media.seek(500, true));
        m.press("B");
        assert_eq!(times(&m), [(0, 500), (500, 2000)]);
        // <esc> drops a pending \
        m.press("\\ <esc>");
        assert!(m.core.editor.autoglue());
        assert_eq!(m.mode(), VimMode::Timing);
    }

    #[test]
    fn a_bound_move_step_runs_its_motion() {
        let mut m = Machine::new(3);
        m.press("A x <c-j>");
        assert_eq!(m.texts(), ["line 0x", "line 1", "line 2"]);
        assert_eq!(m.mode(), VimMode::TextNormal);
        assert_eq!(edit(&m).2, 1);
        m.press("i <c-k>");
        assert_eq!(edit(&m).2, 0);
    }

    #[test]
    fn ctrl_s_and_ctrl_q_commit_the_text_typed_before_acting() {
        // the document has no file to write to, so saving fails and it
        // stays modified, and <c-q> refuses to quit it
        let mut m = Machine::new(2);
        m.press("A x");
        assert!(dispatch_key(&mut m.core, &m.registry, "<c-s>").is_err());
        assert_eq!(m.texts(), ["line 0x", "line 1"]);
        assert_eq!(m.mode(), VimMode::TextNormal);
        m.press("A y");
        assert!(dispatch_key(&mut m.core, &m.registry, "<c-q>").is_err());
        assert_eq!(m.texts(), ["line 0xy", "line 1"]);
        assert_eq!(m.mode(), VimMode::TextNormal);
        assert!(!m.core.editor.quit_requested);
    }

    // search mode
    #[test]
    fn slash_searches_down_and_question_mark_up_from_the_cursor() {
        let mut m = Machine::new(4);
        m.press("/ l i n e <space> 2");
        assert_eq!(m.mode(), VimMode::CommandLine);
        assert_eq!(
            m.core.editor.modal.command_line.as_ref().unwrap().prompt,
            "/"
        );
        m.press("<tab> <enter>");
        assert_eq!((m.current(), m.mode()), (Some(2), VimMode::TextNormal));
        assert_eq!(m.core.editor.search.query, "line 2");
        m.press("? l i n e <enter>");
        assert_eq!(m.current(), Some(1));
        m.press("n");
        assert_eq!(m.current(), Some(0));
        assert_eq!(m.core.editor.search_history, ["line 2", "line"]);
        assert!(m.core.editor.command_history.is_empty());
        m.press("/ <up>");
        assert_eq!(m.prompt(), "line");
        // an empty search is the last one again, down this time
        m.press("<esc> / <enter>");
        assert_eq!((m.current(), m.mode()), (Some(1), VimMode::TextNormal));
    }

    #[test]
    fn slash_in_the_field_writes_it_back_and_searches_on() {
        let mut m = Machine::new(3);
        m.press("A x <esc> / l i n e <enter>");
        assert_eq!(m.texts(), ["line 0x", "line 1", "line 2"]);
        assert_eq!(edit(&m).2, 1);
        assert_eq!((m.current(), m.mode()), (Some(1), VimMode::TextNormal));
    }

    /// Where the text cursor is after each of `keys`, as (subtitle,
    /// offset) pairs.
    fn stops(m: &mut Machine, keys: &[&str]) -> Vec<(Option<usize>, usize)> {
        keys.iter()
            .map(|keys| {
                m.press(keys);
                (m.current(), edit(m).1)
            })
            .collect()
    }

    #[test]
    fn word_motions_go_on_into_the_neighbouring_subs() {
        let mut m = with_texts(&["one two", "three", "four five"]);
        let forward = stops(&mut m, &["w", "w", "w", "w", "w"]);
        assert_eq!(
            forward,
            [
                (Some(0), 4),
                (Some(1), 0),
                (Some(2), 0),
                (Some(2), 5),
                (Some(2), 8)
            ]
        );
        let back = stops(&mut m, &["b", "b", "b", "b", "b", "b"]);
        assert_eq!(
            back,
            [
                (Some(2), 5),
                (Some(2), 0),
                (Some(1), 0),
                (Some(0), 4),
                (Some(0), 0),
                (Some(0), 0),
            ]
        );
        let ends = stops(&mut m, &["e", "e", "e", "e", "e", "e"]);
        assert_eq!(
            ends,
            [
                (Some(0), 2),
                (Some(0), 6),
                (Some(1), 4),
                (Some(2), 3),
                (Some(2), 8),
                (Some(2), 8),
            ]
        );
        let back_ends = stops(&mut m, &["0 g e", "0 g e", "0 g e", "g e"]);
        assert_eq!(
            back_ends,
            [(Some(1), 4), (Some(0), 6), (Some(0), 0), (Some(0), 0)]
        );
    }

    #[test]
    fn word_motions_with_a_count_cross_several_subs() {
        let mut m = with_texts(&["one two", "three", "four five"]);
        assert_eq!(
            stops(&mut m, &["3 w", "3 b", "3 e", "2 W", "2 B", "2 E"]),
            [
                (Some(2), 0),
                (Some(0), 0),
                (Some(1), 4),
                (Some(2), 5),
                (Some(1), 0),
                (Some(2), 3),
            ]
        );
    }

    #[test]
    fn an_empty_sub_is_a_word_stop_and_a_blank_one_is_not() {
        let mut m = with_texts(&["one", "", "  ", "two"]);
        assert_eq!(
            stops(&mut m, &["w", "w", "b", "b", "e", "g e"]),
            [
                (Some(1), 0),
                (Some(3), 0),
                (Some(1), 0),
                (Some(0), 0),
                (Some(0), 2),
                (Some(0), 1),
            ]
        );
        // e skips the empty sub as vim's e skips an empty line, ge stops
        let mut m = with_texts(&["one", "", "  ", "two"]);
        assert_eq!(
            stops(&mut m, &["$ e", "0 g e"]),
            [(Some(3), 2), (Some(1), 0)]
        );
    }

    #[test]
    fn word_operators_stay_in_the_subtitle() {
        for (keys, left) in [
            ("w d w", "one "),
            ("3 d w", ""),
            ("w d e", "one "),
            ("w c w", "one "),
            ("w 3 d e", "one "),
        ] {
            let mut m = with_texts(&["one two", "three"]);
            m.press(keys);
            // cw leaves the edit in insert mode, not yet written back
            assert_eq!((m.field().0, m.texts()[1]), (left, "three"), "{keys}");
            assert_eq!(m.current(), Some(0), "{keys}");
        }
        // a visual selection stays in its subtitle's text too
        let mut m = with_texts(&["one two", "three"]);
        m.press("w v w");
        assert_eq!((m.current(), m.mode()), (Some(0), VimMode::TextVisual));
    }

    /// `Machine::new` with the lines' texts set to `texts`.
    fn with_texts(texts: &[&str]) -> Machine {
        let mut m = Machine::new(texts.len());
        let subs = &mut m.core.documents.active_mut().unwrap().document.subs;
        for (index, &text) in texts.iter().enumerate() {
            subs.line_mut(index).text = text.to_owned();
        }
        m.core.sync_merged_edit();
        m
    }

    /// The cursor lines after a search and `n` presses, in vim's
    /// (nvim, checked) order.
    fn search_lines(texts: &[&str], from: usize, keys: &[&str], steps: usize) -> Vec<usize> {
        let mut m = with_texts(texts);
        m.core
            .documents
            .active_mut()
            .unwrap()
            .document
            .subs
            .goto(from);
        m.press(keys[0]);
        let mut lines = vec![m.current().unwrap()];
        for _ in 0..steps {
            m.press("n");
            lines.push(m.current().unwrap());
        }
        lines
    }

    #[test]
    #[ignore = "bug report 3: n after /foo/+1 sticks on the last line (nvim: 3 4 3 4)"]
    fn n_after_a_forward_line_offset_search_steps_from_the_match() {
        let lines = search_lines(&["x", "foo", "x", "foo"], 0, &["/ f o o / + 1 <enter>"], 3);
        assert_eq!(lines, [2, 3, 2, 3]);
    }

    #[test]
    #[ignore = "bug report 3: n after ?foo?-1 at the first line (nvim: 2 1 2)"]
    fn n_after_a_backward_line_offset_search_steps_from_the_match() {
        let lines = search_lines(&["foo", "x", "foo", "y"], 3, &["? f o o ? - 1 <enter>"], 2);
        assert_eq!(lines, [1, 0, 1]);
    }

    #[test]
    #[ignore = "bug report 5: \"1 holds the whole accumulated \"a, not the new line"]
    fn a_numbered_register_gets_only_the_new_lines_of_an_appended_delete() {
        // nvim gives "1 = the second line alone
        let mut m = Machine::timing(4);
        m.press("\" a d d \" A d d");
        assert_eq!(register(&m, '1').0, "line 1\n");
        assert_eq!(register(&m, 'a').0, "line 0\nline 1\n");
    }

    #[test]
    fn block_insert_pads_a_row_exactly_as_wide_as_the_block_column() {
        // bug report 6: nvim gives abXcd|abX|abXcd
        let mut m = with_texts(&["abcd\nab\nabcd"]);
        m.press("l l <c-v> j j I X <esc>");
        assert_eq!(m.texts()[0], "abXcd\nabX\nabXcd");
    }

    #[test]
    fn ctrl_a_takes_a_dash_after_a_word_character_as_a_sign_as_vim_does() {
        // bug report 7: nvim turns `5-10` into `5-9` with the cursor on the 10
        let mut m = Machine::editing("a 5-10", 5);
        m.bind("text_normal", "<c-a>", &["add_to_number", "1"]);
        m.press("<c-a>");
        assert_eq!(m.field().0, "a 5-9");
    }

    #[test]
    #[ignore = "bug report 8: i\" and i` stop at a backslash-escaped quote"]
    fn quote_objects_skip_escaped_quotes() {
        // nvim's `di"` on `say "a\" b" c` gives `say "" c`
        for (text, keys, after) in [
            (r#"say "a\" b" c"#, "d i \"", r#"say "" c"#),
            ("say `x\\` y` z", "d i `", "say `` z"),
        ] {
            let mut m = Machine::editing(text, 6);
            m.press(keys);
            assert_eq!(m.field().0, after, "{text}");
        }
    }

    #[test]
    fn slash_finds_a_match_after_the_text_cursor_in_the_same_subtitle() {
        let mut m = with_texts(&["Kaoru no baka", "baka"]);
        m.press("/ b a k a <enter>");
        assert_eq!((m.current(), edit(&m).1), (Some(0), 9));
        assert_eq!(m.mode(), VimMode::TextNormal);
        assert_eq!(m.core.editor.flash, None);
    }

    #[test]
    fn n_steps_match_by_match_into_the_next_subtitles_rows() {
        let mut m = with_texts(&["a baka", "no\nbaka baka", "Kaoru no baka"]);
        m.press("/ b a k a <enter>");
        assert_eq!((m.current(), edit(&m).1), (Some(0), 2));
        let mut stops = Vec::new();
        for _ in 0..4 {
            m.press("n");
            stops.push((m.current(), edit(&m).1, edit(&m).2));
        }
        // the second subtitle's matches are on its second row, after "no\n"
        assert_eq!(
            stops,
            [
                (Some(1), 3, 1),
                (Some(1), 8, 1),
                (Some(2), 9, 2),
                (Some(0), 2, 0)
            ]
        );
        assert_eq!(
            m.core.editor.flash.as_deref(),
            Some("search hit BOTTOM, continuing at TOP")
        );
    }

    #[test]
    fn shift_n_and_question_mark_search_back_from_the_text_cursor() {
        let mut m = with_texts(&["baka", "baka no baka no baka"]);
        m.press("j 1 0 l");
        assert_eq!(edit(&m).1, 10);
        m.press("/ b a k a <enter>");
        assert_eq!((m.current(), edit(&m).1), (Some(1), 16));
        m.press("N");
        assert_eq!((m.current(), edit(&m).1), (Some(1), 8));
        m.press("N N");
        assert_eq!((m.current(), edit(&m).1), (Some(0), 0));
        m.press("j 1 0 l ? b a k a <enter>");
        assert_eq!((m.current(), edit(&m).1), (Some(1), 8));
        m.press("n");
        assert_eq!((m.current(), edit(&m).1), (Some(1), 0));
        m.press("N");
        assert_eq!((m.current(), edit(&m).1), (Some(1), 8));
    }

    #[test]
    fn a_match_in_another_column_takes_the_focus_there() {
        let mut m = with_texts(&["a", "line one", "mako desu"]);
        m.core
            .documents
            .active_mut()
            .unwrap()
            .document
            .subs
            .line_mut(1)
            .actor = "Mako".into();
        m.core.sync_merged_edit();
        let at = |m: &Machine| {
            let edit = m.core.editor.modal.field_edit.as_ref().unwrap();
            (
                m.current(),
                m.core.editor.modal.normal_field,
                edit.field,
                edit.cursor(),
            )
        };
        m.press("/ m a k o <enter>");
        assert_eq!(at(&m), (Some(1), FieldName::Actor, FieldName::Actor, 0));
        m.press("n");
        assert_eq!(at(&m), (Some(2), FieldName::Text, FieldName::Text, 0));
        m.press("N");
        assert_eq!(at(&m), (Some(1), FieldName::Actor, FieldName::Actor, 0));
        // the actor column is left of the text: back from the line's
        // text, its actor's match comes first
        m.core.editor.modal.normal_field = FieldName::Text;
        m.core.reopen_merged_edit(false);
        m.press("N");
        assert_eq!(at(&m), (Some(1), FieldName::Actor, FieldName::Actor, 0));
    }

    #[test]
    fn a_column_suffix_searches_that_column_only() {
        let mut m = with_texts(&["a", "mako", "b"]);
        m.core
            .documents
            .active_mut()
            .unwrap()
            .document
            .subs
            .line_mut(2)
            .actor = "Mako".into();
        m.core.sync_merged_edit();
        m.press("/ m a k o / @ a <enter>");
        assert_eq!(m.current(), Some(2));
        assert_eq!(m.core.editor.modal.normal_field, FieldName::Actor);
        m.press("n");
        assert_eq!(m.current(), Some(2));
        assert_eq!(
            m.core.editor.flash.as_deref(),
            Some("Search wrapped: only match")
        );
    }

    #[test]
    fn a_lone_match_under_the_text_cursor_says_so() {
        let mut m = with_texts(&["Kaoru no baka", "line"]);
        m.press("/ b a k a <enter> n");
        assert_eq!((m.current(), edit(&m).1), (Some(0), 9));
        assert_eq!(
            m.core.editor.flash.as_deref(),
            Some("Search wrapped: only match")
        );
    }

    #[test]
    fn timing_mode_searches_whole_subtitles() {
        let mut m = with_texts(&["Kaoru no baka", "baka"]);
        m.core.editor.modal.mode = VimMode::Timing;
        "baka".clone_into(&mut m.core.editor.search.query);
        m.press("<c-n>");
        assert_eq!((m.current(), m.mode()), (Some(1), VimMode::Timing));
        m.press("<c-n>");
        assert_eq!(m.current(), Some(0));
        assert_eq!(edit(&m).1, 0);
    }

    #[test]
    fn a_blank_in_the_search_is_part_of_it() {
        let mut m = with_texts(&["xbaka", "a baka"]);
        m.press("/ <space> b a k a <enter>");
        assert_eq!((m.current(), edit(&m).1), (Some(1), 1));
        assert_eq!(m.core.editor.search.query, " baka");
    }

    #[test]
    fn an_empty_search_is_the_last_one_in_the_new_direction() {
        let mut m = with_texts(&["baka", "baka", "baka"]);
        m.press("/ b a k a <enter> / <enter>");
        assert_eq!(m.current(), Some(2));
        m.press("? <enter>");
        assert_eq!(m.current(), Some(1));
        assert!(m.core.editor.search.backward);
        assert_eq!(m.core.editor.search_history, ["baka"]);
    }

    #[test]
    fn a_count_on_slash_goes_to_that_match() {
        let mut m = with_texts(&["baka", "baka", "baka", "baka", "baka"]);
        m.press("3 / b a k a <enter>");
        assert_eq!(m.current(), Some(3));
        m.press("2 ? <enter>");
        assert_eq!(m.current(), Some(1));
    }

    #[test]
    fn ctrl_l_also_hides_the_search_highlight() {
        let mut m = with_texts(&["baka", "no", "baka"]);
        m.press("/ b a k a <enter> <c-l>");
        assert_eq!(m.core.editor.search.highlighted(), "");
        m.press("n");
        assert_eq!(m.core.editor.search.highlighted(), "baka");
    }

    #[test]
    fn a_count_before_colon_opens_with_that_many_lines() {
        let mut m = with_texts(&["a", "b", "c", "d"]);
        m.press("3 : <enter>");
        assert_eq!(m.current(), Some(2), "a bare range goes to its last line");
        m.press("g g 3 :");
        let line = m.core.editor.modal.command_line.as_ref().unwrap();
        assert_eq!(line.buffer(), ".,.+2");
        m.press("d <enter>");
        assert_eq!(m.texts(), ["d"]);
        m.press("1 :");
        let line = m.core.editor.modal.command_line.as_ref().unwrap();
        assert_eq!(line.buffer(), ".");
    }

    #[test]
    fn n_and_shift_n_search_in_timing_mode() {
        let mut m = Machine::timing(5);
        m.press("/ l i n e <space> 3 <enter>");
        assert_eq!(m.current(), Some(3));
        m.press("g g n");
        assert_eq!(m.current(), Some(3));
        m.press("G N");
        assert_eq!(m.current(), Some(3));
    }

    #[test]
    fn nohlsearch_hides_the_matches_and_n_shows_them_again() {
        let mut m = with_texts(&["baka", "no", "baka"]);
        m.press("/ b a k a <enter> : n o h <enter>");
        assert_eq!(m.core.editor.search.highlighted(), "");
        m.press("n");
        assert_eq!(m.current(), Some(0));
        assert_eq!(m.core.editor.search.highlighted(), "baka");
    }

    #[test]
    fn cgn_changes_the_next_match_and_dot_goes_on() {
        let mut m = with_texts(&["a cat, a cat and a cat", "cat"]);
        m.press("/ c a t <enter> <esc> 0");
        assert_eq!(m.core.editor.search.query, "cat");
        m.press("c g n d o g <esc>");
        assert_eq!(edit(&m).0, "a dog, a cat and a cat");
        m.press(".");
        assert_eq!(edit(&m).0, "a dog, a dog and a cat");
        m.press(".");
        assert_eq!(edit(&m).0, "a dog, a dog and a dog");
        // nothing left in the subtitle: nothing changes
        m.press(".");
        assert_eq!(edit(&m).0, "a dog, a dog and a dog");
    }

    #[test]
    fn gn_takes_the_match_under_the_cursor_and_gn_capital_the_one_before() {
        let mut m = with_texts(&["one cat two cat three"]);
        m.press("/ c a t <enter> <esc> 0 l l l l l");
        // on the first match
        m.press("d g n");
        assert_eq!(edit(&m).0, "one  two cat three");
        m.press("$ d g N");
        assert_eq!(edit(&m).0, "one  two  three");
    }

    fn texts(m: &Machine) -> Vec<String> {
        let subs = &m.core.documents.active().unwrap().document.subs;
        subs.iter().map(|line| line.text.clone()).collect()
    }

    /// Runs the ex line `line`, as typed.
    fn ex(m: &mut Machine, line: &str) {
        let keys: Vec<String> = std::iter::once(":".to_owned())
            .chain(line.chars().map(String::from))
            .chain(["<enter>".to_owned()])
            .collect();
        for key in keys {
            dispatch_key(&mut m.core, &m.registry, &key).unwrap();
        }
    }

    #[test]
    fn norm_runs_keys_on_each_line_of_the_range() {
        let mut m = with_texts(&["one", "two", "free"]);
        ex(&mut m, "%norm A!");
        assert_eq!(texts(&m), ["one!", "two!", "free!"]);
        assert_eq!(m.mode(), VimMode::TextNormal);
        ex(&mut m, "2,3norm 0x");
        assert_eq!(texts(&m), ["one!", "wo!", "ree!"]);
        ex(&mut m, "1norm Ia<esc>");
        assert_eq!(texts(&m)[0], "aone!");
    }

    #[test]
    fn norm_without_a_range_is_the_current_line_and_one_undo() {
        let mut m = with_texts(&["one", "two", "three"]);
        ex(&mut m, "norm Ax");
        assert_eq!(texts(&m), ["onex", "two", "three"]);
        ex(&mut m, "%norm A!");
        assert_eq!(texts(&m), ["onex!", "two!", "three!"]);
        m.press("u");
        assert_eq!(texts(&m), ["onex", "two", "three"]);
    }

    #[test]
    fn g_and_v_run_a_command_on_the_matching_lines() {
        let mut m = with_texts(&["cat", "dog", "cat two", "bird"]);
        ex(&mut m, "g/cat/s/$/!/");
        assert_eq!(texts(&m), ["cat!", "dog", "cat two!", "bird"]);
        ex(&mut m, "v/cat/norm Ax");
        assert_eq!(texts(&m), ["cat!", "dogx", "cat two!", "birdx"]);
        ex(&mut m, "g/x$/d");
        assert_eq!(texts(&m), ["cat!", "cat two!"]);
        m.press("u");
        assert_eq!(texts(&m).len(), 4);
        ex(&mut m, "g!/cat/d");
        assert_eq!(texts(&m), ["cat!", "cat two!"]);
    }

    // search_word
    #[test]
    fn star_and_hash_search_the_word_under_the_text_cursor() {
        let mut m = Machine::new(4);
        let subs = &mut m.core.documents.active_mut().unwrap().document.subs;
        for (index, text) in ["a cat", "category", "the cat", "cat."]
            .into_iter()
            .enumerate()
        {
            subs.line_mut(index).text = text.to_owned();
        }
        m.press("0 w *");
        assert_eq!(m.core.editor.search.query, r"\<cat\>\c");
        assert_eq!(m.current(), Some(2));
        m.press("<esc> 0 w #");
        assert!(m.core.editor.search.backward);
        assert_eq!(m.current(), Some(0));
    }

    #[test]
    fn star_ignores_case_and_takes_the_word_after_a_blank() {
        let mut m = with_texts(&["The cat", "x", "the end"]);
        m.press("*");
        assert_eq!(m.current(), Some(2));
        let mut m = with_texts(&["a  cat", "cat"]);
        m.press("l *");
        assert_eq!((m.current(), edit(&m).1), (Some(1), 0));
    }

    #[test]
    fn star_with_no_word_under_the_cursor_says_so() {
        let mut m = Machine::new(1);
        m.core
            .documents
            .active_mut()
            .unwrap()
            .document
            .subs
            .line_mut(0)
            .text = "  ".to_owned();
        m.press("e <esc> *");
        assert_eq!(
            m.core.editor.flash.as_deref(),
            Some("No word under the cursor")
        );
        assert!(m.core.editor.search.query.is_empty());
    }
}
