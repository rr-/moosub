//! Port of `playback_commands.py`: the speed, the volume, the mute; and
//! of `ex_commands.py`'s `:volume`, `:speed`, `:mute` and `:unmute`, which
//! show or set them.

use crate::cmd::ArgError;
use crate::cmd::media::{optional_word, required_word};
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry};

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<AdjustSpeed>()?;
    registry.add::<ResetSpeed>()?;
    registry.add::<AdjustVolume>()?;
    registry.add::<ToggleMute>()?;
    registry.add::<Volume>()?;
    registry.add::<Speed>()?;
    registry.add::<Mute>()?;
    registry.add::<Unmute>()?;
    Ok(())
}

/// `adjust_playback_speed DELTA`: DELTA times the count, added to the speed.
#[derive(Default)]
struct AdjustSpeed;

command!(
    AdjustSpeed,
    AsEdit,
    "adjust_playback_speed",
    "adjust the playback speed by a relative amount"
);

impl ParseArgs for AdjustSpeed {
    type Args<'a> = f64;

    fn parse(&self, argv: Argv<'_>) -> Result<f64, ArgError> {
        let word = required_word(argv, "a delta")?;
        word.parse()
            .map_err(|_| ArgError::NotANumber(word.to_owned()))
    }
}

impl Edit for AdjustSpeed {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, delta: f64) -> CommandResult {
        let (playback, target) = cx.editor_mut().services.media.playback_with_target();
        playback.adjust_speed(target, delta * f64::from(count.unwrap_or(1)));
        Ok(())
    }
}

#[derive(Default)]
struct ResetSpeed;

command!(
    ResetSpeed,
    AsEdit,
    "reset_playback_speed",
    "reset the playback speed to 1.0"
);

no_args!(ResetSpeed);

impl Edit for ResetSpeed {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (playback, target) = cx.editor_mut().services.media.playback_with_target();
        playback.set_speed(target, 1.0);
        Ok(())
    }
}

/// `adjust_volume DELTA`: DELTA times the count, added to the volume.
#[derive(Default)]
struct AdjustVolume;

command!(
    AdjustVolume,
    AsEdit,
    "adjust_volume",
    "adjust the playback volume by a relative amount"
);

impl ParseArgs for AdjustVolume {
    type Args<'a> = i64;

    fn parse(&self, argv: Argv<'_>) -> Result<i64, ArgError> {
        let word = required_word(argv, "a delta")?;
        word.parse()
            .map_err(|_| ArgError::NotANumber(word.to_owned()))
    }
}

impl Edit for AdjustVolume {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, delta: i64) -> CommandResult {
        let (playback, target) = cx.editor_mut().services.media.playback_with_target();
        playback.adjust_volume(target, delta.saturating_mul(i64::from(count.unwrap_or(1))));
        Ok(())
    }
}

#[derive(Default)]
struct ToggleMute;

command!(
    ToggleMute,
    AsEdit,
    "toggle_mute",
    "toggle whether playback audio is muted"
);

no_args!(ToggleMute);

impl Edit for ToggleMute {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (playback, target) = cx.editor_mut().services.media.playback_with_target();
        playback.toggle_mute(target);
        Ok(())
    }
}

/// A number, if `argv` has one.
fn optional_number<T: std::str::FromStr>(argv: Argv<'_>) -> Result<Option<T>, ArgError> {
    optional_word(argv)?
        .map(|word| {
            word.parse()
                .map_err(|_| ArgError::NotANumber(word.to_owned()))
        })
        .transpose()
}

/// Python's spelling of a bool, which the flashes keep.
const fn python_bool(value: bool) -> &'static str {
    if value { "True" } else { "False" }
}

/// `:volume [N]`: sets the volume to N, then shows it.
#[derive(Default)]
struct Volume;

command!(Volume, AsEdit, "volume", "show or set the playback volume");

impl ParseArgs for Volume {
    type Args<'a> = Option<i64>;

    fn parse(&self, argv: Argv<'_>) -> Result<Option<i64>, ArgError> {
        optional_number(argv)
    }
}

impl Edit for Volume {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, value: Option<i64>) -> CommandResult {
        let editor = cx.editor_mut();
        let (playback, target) = editor.services.media.playback_with_target();
        if let Some(value) = value {
            playback.set_volume(target, value);
        }
        let volume = playback.volume();
        editor.flash(format!("volume={volume}"));
        Ok(())
    }
}

/// `:speed [F]`: sets the speed to F, then shows it.
#[derive(Default)]
struct Speed;

command!(Speed, AsEdit, "speed", "show or set the playback speed");

impl ParseArgs for Speed {
    type Args<'a> = Option<f64>;

    fn parse(&self, argv: Argv<'_>) -> Result<Option<f64>, ArgError> {
        optional_number(argv)
    }
}

impl Edit for Speed {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, value: Option<f64>) -> CommandResult {
        let editor = cx.editor_mut();
        let (playback, target) = editor.services.media.playback_with_target();
        if let Some(value) = value {
            playback.set_speed(target, value);
        }
        let speed = playback.speed();
        editor.flash(format!("speed={speed:.2}"));
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MuteArg {
    Show,
    Set(bool),
    Toggle,
}

/// `:mute [0|1|--toggle]`: sets or toggles the mute, then shows it.
#[derive(Default)]
struct Mute;

command!(
    Mute,
    AsEdit,
    "mute",
    "show, set, or toggle whether playback audio is muted"
);

impl ParseArgs for Mute {
    type Args<'a> = MuteArg;

    fn parse(&self, argv: Argv<'_>) -> Result<MuteArg, ArgError> {
        match optional_word(argv)? {
            None => Ok(MuteArg::Show),
            Some("--toggle") => Ok(MuteArg::Toggle),
            Some("0") => Ok(MuteArg::Set(false)),
            Some("1") => Ok(MuteArg::Set(true)),
            Some(word) => Err(ArgError::Invalid(format!(
                "expected 0, 1 or --toggle, got {word}"
            ))),
        }
    }
}

impl Edit for Mute {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, arg: MuteArg) -> CommandResult {
        let editor = cx.editor_mut();
        let (playback, target) = editor.services.media.playback_with_target();
        match arg {
            MuteArg::Show => {}
            MuteArg::Set(value) => playback.set_muted(target, value),
            MuteArg::Toggle => playback.toggle_mute(target),
        }
        let muted = python_bool(playback.muted());
        editor.flash(format!("muted={muted}"));
        Ok(())
    }
}

/// `:unmute`.
#[derive(Default)]
struct Unmute;

command!(Unmute, AsEdit, "unmute", "unmute playback audio");

no_args!(Unmute);

impl Edit for Unmute {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let editor = cx.editor_mut();
        let (playback, target) = editor.services.media.playback_with_target();
        playback.set_muted(target, false);
        editor.flash("muted=False");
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
        assert!((m.core.editor.services.media.playback.speed() - 1.25).abs() < 1e-9);
        with_count(&mut m, "adjust_playback_speed", 3, &["-0.25"]);
        assert!((m.core.editor.services.media.playback.speed() - 0.5).abs() < 1e-9);
        m.ex("reset_playback_speed");
        assert!((m.core.editor.services.media.playback.speed() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn the_volume_and_the_mute_reach_the_player() {
        let mut m = Machine::new(1);
        m.ex("adjust_volume -30");
        assert_eq!(m.core.editor.services.media.playback.volume(), 70);
        with_count(&mut m, "adjust_volume", 5, &["10"]);
        assert_eq!(
            m.core.editor.services.media.playback.volume(),
            100,
            "clamped"
        );
        m.ex("toggle_mute");
        assert!(m.core.editor.services.media.playback.muted());
        m.ex("toggle_mute");
        assert!(!m.core.editor.services.media.playback.muted());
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
        assert_eq!(core.editor.services.media.playback.volume(), 90);
    }

    #[test]
    fn the_ex_commands_show_and_set_volume_speed_and_mute() {
        let mut m = Machine::new(1);
        let cases = [
            ("volume", "volume=100"),
            ("volume 40", "volume=40"),
            ("speed 1.5", "speed=1.50"),
            ("speed", "speed=1.50"),
            ("speed nan", "speed=4.00"),
            ("speed 1.5", "speed=1.50"),
            ("mute", "muted=False"),
            ("mute 1", "muted=True"),
            ("mute --toggle", "muted=False"),
            ("mute --toggle", "muted=True"),
            ("unmute", "muted=False"),
            ("mute 2", "mute: expected 0, 1 or --toggle, got 2"),
        ];
        for (line, flash) in cases {
            m.ex(line);
            assert_eq!(m.flash(), flash, "{line}");
        }
        assert_eq!(m.core.editor.services.media.playback.volume(), 40);
        assert!(m.log.borrow().commands.contains(&PlayerCommand::Volume(40)));
    }
}
