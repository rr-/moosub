//! Macros (vim's `q` and `@`, the commands `record_macro` and
//! `play_macro`).
//!
//! While a macro records, each key goes into a pending run that joins
//! the macro once the editor is idle again (see [`super::repeat`]): a
//! whole `dw`, `cwfoo<esc>` or `:s` line at a time. The keys that stop
//! the recording leave the editor waiting until they run, so they never
//! join it. Text an input method commits is recorded as text.
//!
//! A macro is the text of its register, as in vim: stopping a recording
//! writes the keys into `q`'s register (an upper-case one appends), so
//! `"ap` pastes them and `"ayy` or any other write to `a` replaces the
//! macro. The text spells the keys the way `bindings.txt` does: a plain
//! character is itself, a named key is `<esc>`, `<c-w>`, `<enter>`, a
//! `<` is `<lt>`. Reading it back, a newline is `<cr>` and a `<` that
//! opens no `<name>` is itself, so a yanked line of ordinary text plays
//! as typed.
//!
//! Playing feeds the keys to [`dispatch_key`]
//! again. Keys a playing macro feeds are not recorded, so recording
//! `@b` keeps `@b` and not the keys `b` holds, as in vim.

use std::mem;

use crate::cmd::ex;
use crate::cmd::{CommandError, CommandResult, Registry};
use crate::input::dispatch_key;
use crate::input::repeat::{KEY, Recorded, TEXT, idle, push_step, steps};
use crate::keymap::{literal_key, tokenize_keys};
use crate::registers::RegisterName;
use crate::session::Core;

/// How deep macros may play one another (a macro that plays itself
/// stops here).
const MAX_DEPTH: u32 = 20;

#[derive(Debug, Default)]
pub struct MacroRecorder {
    /// The register being recorded into; `None` while not recording.
    recording: Option<char>,
    /// The steps recorded so far.
    recorded: String,
    /// The steps since the editor was last idle.
    pending: String,
    /// The register last played, for `@@`.
    last_played: Option<char>,
    /// How many macros are playing: their keys are not recorded.
    depth: u32,
    /// A key of the macros playing failed (a motion went nowhere): they
    /// stop, all the way out, as in vim.
    failed: bool,
}

impl MacroRecorder {
    /// The register being recorded into, for the status line.
    pub const fn recording(&self) -> Option<char> {
        self.recording
    }

    /// Tells the macros playing that a key failed, so they stop; no
    /// effect when none plays.
    pub const fn note_failure(&mut self) {
        if self.depth > 0 {
            self.failed = true;
        }
    }

    const fn records(&self) -> bool {
        self.recording.is_some() && self.depth == 0
    }

    /// Starts recording into `register`; an upper-case one appends to
    /// the macro its lower-case register holds, as in vim.
    pub fn start(&mut self, register: char) {
        self.recorded.clear();
        self.pending.clear();
        self.recording = Some(register);
    }

    /// Stops recording: the register and the macro's text to put in it,
    /// the keys pending (the ones that stopped it) dropped.
    fn finish(&mut self) -> Option<(char, String)> {
        let register = self.recording.take()?;
        self.pending.clear();
        Some((register, spell(&mem::take(&mut self.recorded))))
    }

    pub fn push_key(&mut self, key: &str) {
        if self.records() {
            push_step(&mut self.pending, KEY, key);
        }
    }

    pub fn push_text(&mut self, text: &str) {
        if self.records() {
            push_step(&mut self.pending, TEXT, text);
        }
    }

    /// The editor is idle: the pending keys join the macro.
    fn settle(&mut self) {
        if self.records() {
            self.recorded.push_str(&self.pending);
            self.pending.clear();
        }
    }
}

/// A recording's steps as register text.
fn spell(recorded: &str) -> String {
    let mut text = String::new();
    for step in steps(recorded) {
        match step {
            Recorded::Key(key) | Recorded::Count(key) => spell_char_or_name(&mut text, key),
            Recorded::Text(typed) => typed
                .chars()
                .for_each(|c| spell_char_or_name(&mut text, c.encode_utf8(&mut [0; 4]))),
        }
    }
    text
}

fn spell_char_or_name(text: &mut String, key: &str) {
    text.push_str(match literal_key(key) {
        "<" => "<lt>",
        "\n" => "<cr>",
        other => other,
    });
}

/// The keys a register's text stands for.
pub fn unspell(text: &str) -> Vec<String> {
    tokenize_keys(text).unwrap_or_else(|_| text.chars().map(String::from).collect())
}

/// Stops the recording, writing the macro into its register. Returns
/// the register, or `None` when nothing was recording.
pub fn stop_recording(core: &mut Core) -> Option<char> {
    let (register, text) = core.editor.modal.macros.finish()?;
    if let Some(name) = RegisterName::from_char(register) {
        core.editor.registers.set_macro(name, &text);
    }
    Some(register.to_ascii_lowercase())
}

/// Whether `register` can hold a macro: a letter (upper case appends)
/// or a digit.
pub const fn is_macro_register(register: char) -> bool {
    register.is_ascii_alphanumeric()
}

/// After a key ran: back at idle, its keys join a recording macro.
pub(super) fn after_key(core: &mut Core) {
    if idle(core) {
        core.editor.modal.macros.settle();
    }
}

/// `@:`: runs the last ex line again `count` times, as vim's; `@@` then
/// repeats it too.
fn repeat_ex_line(core: &mut Core, registry: &Registry, count: u32) -> CommandResult {
    let editor = &mut core.editor;
    let Some(line) = editor.command_history.last().cloned() else {
        editor.flash("no previous command line".to_owned());
        return Ok(());
    };
    editor.modal.macros.last_played = Some(':');
    (0..count).try_for_each(|_| ex::execute(core, registry, line.trim()))
}

/// Plays the macro in `register` `count` times, `@` the one played last
/// and `:` the last ex line.
pub fn play_macro(
    core: &mut Core,
    registry: &Registry,
    register: char,
    count: u32,
) -> CommandResult {
    let editor = &mut core.editor;
    let state = &editor.modal.macros;
    let name = match register {
        '@' => state.last_played,
        _ => Some(register.to_ascii_lowercase()),
    };
    if name == Some(':') {
        return repeat_ex_line(core, registry, count);
    }
    let held = name
        .and_then(RegisterName::from_char)
        .map(|name| editor.registers.get(name).text())
        .filter(|text| !text.is_empty())
        .map(unspell);
    let (Some(name), Some(keys)) = (name, held) else {
        editor.flash(match register {
            '@' => "no macro played yet".to_owned(),
            _ => format!("macro not recorded: {register}"),
        });
        return Ok(());
    };
    if state.depth >= MAX_DEPTH {
        return Err(CommandError::TooDeep);
    }
    editor.modal.macros.last_played = Some(name);
    let outermost = core.editor.modal.macros.depth == 0;
    let mut result = Ok(());
    for _ in 0..count {
        result = play_level(core, registry, &keys);
        if result.is_err() || core.editor.modal.macros.failed {
            break;
        }
    }
    if outermost {
        core.editor.modal.macros.failed = false;
    }
    result
}

/// Runs `keys` as if typed, one level deeper than the key that asked
/// for them: a macro, or `:normal`. Such keys are not recorded into a
/// macro being recorded; nesting is capped at 20 deep.
pub fn play_keys(core: &mut Core, registry: &Registry, keys: &[String]) -> CommandResult {
    let result = play_level(core, registry, keys);
    let state = &mut core.editor.modal.macros;
    if state.depth == 0 {
        state.failed = false;
    }
    result
}

/// [`play_keys`] without ending a failure: a key that fails (a motion
/// that goes nowhere) stops the keys left, here and in the macros that
/// played these.
fn play_level(core: &mut Core, registry: &Registry, keys: &[String]) -> CommandResult {
    let state = &mut core.editor.modal.macros;
    if state.depth >= MAX_DEPTH {
        return Err(CommandError::TooDeep);
    }
    state.depth += 1;
    let mut result = Ok(());
    for key in keys {
        result = dispatch_key(core, registry, key);
        if result.is_err() || core.editor.modal.macros.failed {
            break;
        }
    }
    core.editor.modal.macros.depth -= 1;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recorded(keys: &[&str], text: Option<&str>) -> String {
        let mut recorder = MacroRecorder::default();
        recorder.start('a');
        for key in keys {
            recorder.push_key(key);
        }
        if let Some(text) = text {
            recorder.push_text(text);
        }
        recorder.settle();
        recorder.finish().expect("recording").1
    }

    #[test]
    fn a_recording_is_spelled_as_bindings_write_keys() {
        assert_eq!(recorded(&["d", "w", "<esc>", "<space>"], None), "dw<esc> ");
        assert_eq!(recorded(&["i"], Some("a<b\n")), "ia<lt>b<cr>");
    }

    #[test]
    fn pending_keys_join_only_when_settled() {
        let mut recorder = MacroRecorder::default();
        recorder.push_key("x");
        recorder.start('a');
        recorder.push_key("d");
        recorder.settle();
        recorder.push_key("q");
        assert_eq!(recorder.finish(), Some(('a', "d".to_owned())));
    }

    #[test]
    fn register_text_reads_back_as_keys() {
        assert_eq!(unspell("dw<esc> <lt>"), ["d", "w", "<esc>", " ", "<"]);
        assert_eq!(unspell("a<b"), ["a", "<", "b"]);
    }
}
