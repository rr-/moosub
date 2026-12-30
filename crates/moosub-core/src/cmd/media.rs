//! The media commands (media, audio, video, burned and overlay), one
//! submodule each (`sources` for the media files, `capture` for the audio
//! sample and the screenshot, `devices` for the sound card).
//!
//! They reach the media through [`Editor::media`](crate::editor::Editor),
//! so they work against whatever backend was installed there (the fake
//! one in the tests). The playback speed, volume and mute commands are
//! Lua, the repo's `commands/playback.lua`.

mod burned;
mod capture;
mod devices;
mod encode;
mod overlay;
mod sources;

#[cfg(test)]
pub(super) use crate::testing::machine as fixture;

use crate::cmd::ArgError;
use crate::cmd::{Argv, CommandError, Registry};

/// Adds this module's commands to `registry`.
pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    sources::register(registry)?;
    capture::register(registry)?;
    devices::register(registry)?;
    burned::register(registry)?;
    overlay::register(registry)?;
    Ok(())
}

/// The one optional word of `argv`, for `:video [path]` and the like.
fn optional_word(argv: Argv<'_>) -> Result<Option<&str>, ArgError> {
    match argv.get(1) {
        Some(extra) => Err(ArgError::Unexpected(extra.to_owned())),
        None => Ok(argv.get(0)),
    }
}

#[cfg(test)]
mod tests {
    use crate::cmd::media::fixture::Machine;
    use crate::cmd::testing;
    use crate::media::backend::PlayerCommand;
    use crate::session::Session;

    #[test]
    fn the_audio_delay_setting_reaches_playback() {
        let mut m = Machine::new(1);
        testing::register_stand_ins(&mut m.registry);
        let mut session = Session::new(m.core);
        testing::ex(&mut session.core, &m.registry, "set audio_delay=250");
        session.pump().unwrap();
        let playback = &session.core.editor.services.media.playback;
        assert_eq!(playback.audio_delay_ms(), 250);
        assert!(
            m.log
                .borrow()
                .commands
                .contains(&PlayerCommand::AudioDelayMs(250))
        );
    }

    #[test]
    fn the_autobreak_setting_reaches_the_video() {
        let mut m = Machine::new(1);
        testing::register_stand_ins(&mut m.registry);
        let mut session = Session::new(m.core);
        testing::ex(&mut session.core, &m.registry, "set autobreak=off");
        session.pump().unwrap();
        testing::ex(&mut session.core, &m.registry, "set autobreak=on");
        session.pump().unwrap();
        assert_eq!(m.log.borrow().autobreak, [false, true]);
    }
}
