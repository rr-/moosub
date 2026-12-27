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

use crate::cmd::ArgError;
use crate::cmd::{Argv, CommandError, CommandResult, Registry, Top, TopLevel};

/// Adds this module's commands to `registry`.
pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    playback::register(registry)?;
    sources::register(registry)?;
    capture::register(registry)?;
    burned::register(registry)?;
    overlay::register(registry)?;
    registry.add::<FitVideo>()?;
    Ok(())
}

/// `fit_video`: asks the frontend to size the video pane to the picture's
/// aspect, so it shows no bars; a frontend without panes ignores it.
#[derive(Default)]
struct FitVideo;

command!(
    FitVideo,
    AsTopLevel,
    "fit_video",
    "size the video pane to the picture, so it shows no bars"
);

no_args!(FitVideo);

impl TopLevel for FitVideo {
    fn run(&self, top: Top<'_>, _: Option<u32>, (): ()) -> CommandResult {
        top.core.editor.fit_video_requested = true;
        Ok(())
    }
}

/// The one optional word of `argv`, for `:video [path]` and the like.
fn optional_word(argv: Argv<'_>) -> Result<Option<&str>, ArgError> {
    match argv.get(1) {
        Some(extra) => Err(ArgError::Unexpected(extra.to_owned())),
        None => Ok(argv.get(0)),
    }
}

/// The one required word of `argv`.
fn required_word<'a>(argv: Argv<'a>, what: &str) -> Result<&'a str, ArgError> {
    optional_word(argv)?.ok_or_else(|| ArgError::Invalid(format!("expected {what}")))
}
