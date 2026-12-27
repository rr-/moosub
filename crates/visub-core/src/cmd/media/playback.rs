//! Port of `playback_commands.py`: the speed, the volume, the mute.

use crate::cmd::media::required_word;
use crate::cmd::{
    Argv, CommandError, CommandResult, Cx, Edit, Handler, ParseArgs, Registry, Spec, no_args,
};

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.register_all([
        (
            Spec::new("adjust_playback_speed")
                .describe("adjust the playback speed by a relative amount"),
            Handler::edit(AdjustSpeed),
        ),
        (
            Spec::new("reset_playback_speed").describe("reset the playback speed to 1.0"),
            Handler::edit(ResetSpeed),
        ),
        (
            Spec::new("adjust_volume").describe("adjust the playback volume by a relative amount"),
            Handler::edit(AdjustVolume),
        ),
        (
            Spec::new("toggle_mute").describe("toggle whether playback audio is muted"),
            Handler::edit(ToggleMute),
        ),
    ])
}

/// `adjust_playback_speed DELTA`: DELTA times the count, added to the speed.
struct AdjustSpeed;

impl ParseArgs for AdjustSpeed {
    type Args<'a> = f64;

    fn parse(&self, argv: Argv<'_>) -> Result<f64, String> {
        let word = required_word(argv, "a delta")?;
        word.parse().map_err(|_| format!("not a number: {word}"))
    }
}

impl Edit for AdjustSpeed {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, delta: f64) -> CommandResult {
        let (playback, target) = cx.editor_mut().media.playback_with_target();
        playback.adjust_speed(target, delta * f64::from(count.unwrap_or(1)));
        Ok(())
    }
}

struct ResetSpeed;

impl ParseArgs for ResetSpeed {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

impl Edit for ResetSpeed {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (playback, target) = cx.editor_mut().media.playback_with_target();
        playback.set_speed(target, 1.0);
        Ok(())
    }
}

/// `adjust_volume DELTA`: DELTA times the count, added to the volume.
struct AdjustVolume;

impl ParseArgs for AdjustVolume {
    type Args<'a> = i64;

    fn parse(&self, argv: Argv<'_>) -> Result<i64, String> {
        let word = required_word(argv, "a delta")?;
        word.parse().map_err(|_| format!("not a number: {word}"))
    }
}

impl Edit for AdjustVolume {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, delta: i64) -> CommandResult {
        let (playback, target) = cx.editor_mut().media.playback_with_target();
        playback.adjust_volume(target, delta.saturating_mul(i64::from(count.unwrap_or(1))));
        Ok(())
    }
}

struct ToggleMute;

impl ParseArgs for ToggleMute {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

impl Edit for ToggleMute {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (playback, target) = cx.editor_mut().media.playback_with_target();
        playback.toggle_mute(target);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd;
    use crate::cmd::media::fixture::Machine;
    use crate::cmd::testing;
    use crate::media::backend::PlayerCommand;
    use crate::session::Session;

    #[test]
    fn the_audio_delay_setting_reaches_playback() {
        let m = Machine::new(1);
        let mut session = Session::new(m.core);
        testing::ex(&mut session.core, &m.registry, "set audio_delay=250");
        session.pump().unwrap();
        let playback = &session.core.editor.media.playback;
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
        let m = Machine::new(1);
        let mut session = Session::new(m.core);
        testing::ex(&mut session.core, &m.registry, "set autobreak=off");
        session.pump().unwrap();
        testing::ex(&mut session.core, &m.registry, "set autobreak=on");
        session.pump().unwrap();
        assert_eq!(m.log.borrow().autobreak, [false, true]);
    }

    fn with_count(m: &mut Machine, name: &str, count: u32, words: &[&str]) {
        let id = m.registry.resolve(name).unwrap();
        cmd::run(&mut m.core, &m.registry, id, Some(count), Argv::Strs(words)).unwrap();
    }

    #[test]
    fn the_speed_moves_by_the_delta_times_the_count_and_resets() {
        let mut m = Machine::new(1);
        m.ex("adjust_playback_speed 0.25");
        assert!((m.core.editor.media.playback.speed() - 1.25).abs() < 1e-9);
        with_count(&mut m, "adjust_playback_speed", 3, &["-0.25"]);
        assert!((m.core.editor.media.playback.speed() - 0.5).abs() < 1e-9);
        m.ex("reset_playback_speed");
        assert!((m.core.editor.media.playback.speed() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn the_volume_and_the_mute_reach_the_player() {
        let mut m = Machine::new(1);
        m.ex("adjust_volume -30");
        assert_eq!(m.core.editor.media.playback.volume(), 70);
        with_count(&mut m, "adjust_volume", 5, &["10"]);
        assert_eq!(m.core.editor.media.playback.volume(), 100, "clamped");
        m.ex("toggle_mute");
        assert!(m.core.editor.media.playback.muted());
        m.ex("toggle_mute");
        assert!(!m.core.editor.media.playback.muted());
    }

    #[test]
    fn bad_words_are_refused() {
        let mut m = Machine::new(1);
        m.ex("adjust_playback_speed fast");
        assert!(m.flash().contains("not a number: fast"), "{}", m.flash());
        m.ex("adjust_volume");
        assert!(m.flash().contains("expected a delta"), "{}", m.flash());
        m.ex("toggle_mute now");
        assert!(
            m.flash().contains("unexpected argument: now"),
            "{}",
            m.flash()
        );
    }

    #[test]
    fn without_a_backend_they_still_remember_the_setting() {
        let (mut core, registry) = testing::setup(1);
        testing::ex(&mut core, &registry, "adjust_volume -10");
        assert_eq!(core.editor.media.playback.volume(), 90);
    }
}
