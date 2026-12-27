//! The media commands: ports of `bubblesub2/commands/playback_commands.py`,
//! `media_commands.py`, `audio_commands.py`, `video_commands.py`,
//! `burned_commands.py` and `overlay_commands.py`, one submodule each
//! (`sources` for the media files, `capture` for the audio sample and
//! the screenshot).
//!
//! They reach the media through [`Editor::media`](crate::editor::Editor),
//! so they work against whatever backend was installed there (the fake
//! one in the tests).

mod burned;
mod capture;
mod encode;
mod overlay;
mod playback;
mod sources;

#[cfg(test)]
pub(super) mod fixture;

use crate::cmd::{Argv, CommandError, Registry};

/// Adds this module's commands to `registry`.
pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    playback::register(registry)?;
    sources::register(registry)?;
    capture::register(registry)?;
    burned::register(registry)?;
    overlay::register(registry)
}

/// The one optional word of `argv`, for `:video [path]` and the like.
fn optional_word(argv: Argv<'_>) -> Result<Option<&str>, String> {
    match argv.get(1) {
        Some(extra) => Err(format!("unexpected argument: {extra}")),
        None => Ok(argv.get(0)),
    }
}

/// The one required word of `argv`.
fn required_word<'a>(argv: Argv<'a>, what: &str) -> Result<&'a str, String> {
    optional_word(argv)?.ok_or_else(|| format!("expected {what}"))
}
