//! `record_macro` and `play_macro`, vim's `q` and `@` (see
//! [`crate::input::macros`]).

use crate::cmd::ArgError;
use crate::cmd::{Argv, CommandError, CommandResult, ParseArgs, Registry, Top, TopLevel};
use crate::editor::CharPrompt;
use crate::input::macros::{is_macro_register, play_macro, stop_recording};

/// The register a word names: one character, `allowed` by the command.
fn register_word(argv: Argv<'_>, allowed: fn(char) -> bool) -> Result<Option<char>, ArgError> {
    let Some(word) = argv.get(0) else {
        return Ok(None);
    };
    let mut chars = word.chars();
    match (chars.next(), chars.next(), argv.len()) {
        (Some(name), None, 1) if allowed(name) => Ok(Some(name)),
        _ => Err(ArgError::Invalid(format!("not a macro register: {word}"))),
    }
}

/// `record_macro [REGISTER]`: starts recording the keys typed into
/// `REGISTER`. Without one it stops a recording, or else waits for the
/// register's key (`q a`), so one key both starts and stops.
#[derive(Default)]
pub(super) struct RecordMacro;

command!(
    RecordMacro,
    AsTopLevel,
    "record_macro",
    "record keys into a register (upper case appends), or stop recording"
);

impl ParseArgs for RecordMacro {
    type Args<'a> = Option<char>;

    fn parse(&self, argv: Argv<'_>) -> Result<Option<char>, ArgError> {
        register_word(argv, is_macro_register)
    }
}

impl TopLevel for RecordMacro {
    fn run(&self, top: Top<'_>, count: Option<u32>, register: Option<char>) -> CommandResult {
        match register {
            Some(name) => {
                stop_recording(top.core);
                top.core.editor.modal.macros.start(name);
            }
            None if stop_recording(top.core).is_some() => {}
            None => {
                let command = top
                    .registry
                    .resolve("record_macro")
                    .ok_or_else(|| CommandError::Unknown("record_macro".to_owned()))?;
                top.core.editor.modal.input.char_prompt = Some(CharPrompt { command, count });
            }
        }
        Ok(())
    }
}

/// `play_macro REGISTER`: plays the keys recorded in `REGISTER`, `@` the
/// one played last; `:` runs the last ex line again.
#[derive(Default)]
pub(super) struct PlayMacro;

command!(
    PlayMacro,
    AsTopLevel,
    "play_macro",
    "play the keys recorded in a register (@ for the last one played, : to run the last ex line again; count times)",
    requires_count
);

impl ParseArgs for PlayMacro {
    type Args<'a> = char;

    fn parse(&self, argv: Argv<'_>) -> Result<char, ArgError> {
        register_word(argv, |name| {
            matches!(name, '@' | ':') || is_macro_register(name)
        })?
        .ok_or_else(|| ArgError::Invalid("expected a register".to_owned()))
    }
}

impl TopLevel for PlayMacro {
    fn run(&self, top: Top<'_>, count: Option<u32>, register: char) -> CommandResult {
        play_macro(top.core, top.registry, register, count.unwrap_or(1))
    }
}

/// Adds this module's commands to `registry`.
pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<RecordMacro>()?;
    registry.add::<PlayMacro>()?;
    Ok(())
}
