//! Macros (vim's `q` and `@`, the commands `record_macro` and
//! `play_macro`).
//!
//! While a macro records, each key goes into a pending run that joins
//! the macro once the editor is idle again (see [`super::repeat`]): a
//! whole `dw`, `cwfoo<esc>` or `:s` line at a time. The keys that stop
//! the recording leave the editor waiting until they run, so they never
//! join it. Text an input method commits is recorded as text.
//!
//! Playing feeds the keys to [`dispatch_key`](super::dispatch_key)
//! again. Keys a playing macro feeds are not recorded, so recording
//! `@b` keeps `@b` and not the keys `b` holds, as in vim.

use std::collections::HashMap;
use std::mem;

use crate::cmd::ex;
use crate::cmd::{CommandError, CommandResult, Registry};
use crate::input::repeat::{KEY, TEXT, idle, play, push_step};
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
    /// The macros recorded, by register.
    macros: HashMap<char, String>,
    /// The register last played, for `@@`.
    last_played: Option<char>,
    /// How many macros are playing: their keys are not recorded.
    depth: u32,
}

impl MacroRecorder {
    /// The register being recorded into, for the status line.
    pub const fn recording(&self) -> Option<char> {
        self.recording
    }

    const fn records(&self) -> bool {
        self.recording.is_some() && self.depth == 0
    }

    /// Starts recording into `register`; an upper-case one appends to its
    /// lower-case macro, as in vim.
    pub fn start(&mut self, register: char) {
        self.stop();
        let name = register.to_ascii_lowercase();
        self.recorded = if register.is_ascii_uppercase() {
            self.macros.get(&name).cloned().unwrap_or_default()
        } else {
            String::new()
        };
        self.pending.clear();
        self.recording = Some(name);
    }

    /// Stops recording, keeping the macro. The keys pending (the ones
    /// that stopped it) are dropped.
    pub fn stop(&mut self) -> Option<char> {
        let name = self.recording.take()?;
        self.pending.clear();
        self.macros.insert(name, mem::take(&mut self.recorded));
        Some(name)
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
    let Some((name, recorded)) =
        name.and_then(|name| Some((name, state.macros.get(&name)?.clone())))
    else {
        editor.flash(match register {
            '@' => "no macro played yet".to_owned(),
            _ => format!("macro not recorded: {register}"),
        });
        return Ok(());
    };
    if state.depth >= MAX_DEPTH {
        return Err(CommandError::TooDeep);
    }
    let state = &mut editor.modal.macros;
    state.last_played = Some(name);
    state.depth += 1;
    let result = (0..count).try_for_each(|_| play(core, registry, &recorded));
    core.editor.modal.macros.depth -= 1;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::repeat::{Recorded, steps};

    fn keys(recorder: &MacroRecorder, name: char) -> Vec<Recorded<'_>> {
        steps(&recorder.macros[&name]).collect()
    }

    #[test]
    fn pending_keys_join_only_when_settled() {
        let mut recorder = MacroRecorder::default();
        recorder.push_key("x");
        recorder.start('a');
        recorder.push_key("d");
        recorder.push_key("w");
        recorder.settle();
        recorder.push_text("日本");
        recorder.settle();
        recorder.push_key("q");
        assert_eq!(recorder.stop(), Some('a'));
        assert_eq!(
            keys(&recorder, 'a'),
            [
                Recorded::Key("d"),
                Recorded::Key("w"),
                Recorded::Text("日本")
            ]
        );
    }

    #[test]
    fn an_upper_case_register_appends() {
        let mut recorder = MacroRecorder::default();
        recorder.start('a');
        recorder.push_key("x");
        recorder.settle();
        recorder.stop();
        recorder.start('A');
        recorder.push_key("j");
        recorder.settle();
        recorder.stop();
        assert_eq!(
            keys(&recorder, 'a'),
            [Recorded::Key("x"), Recorded::Key("j")]
        );
    }
}
