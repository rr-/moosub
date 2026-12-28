//! The commands the GUI's panes run on a pointer event, as values: a
//! pane builds an [`Invoke`] instead of formatting an ex line, so a
//! misspelt command or flag is a compile error, and running one skips
//! the ex line's tokenising and name lookup. The words handed to the
//! command are the ones the ex line would have given it (the tests
//! check each against the command's own parser); a command line the
//! user typed still goes through [`ex::execute`](crate::cmd::ex::execute).

use crate::cmd::{self, Argv, CommandError, CommandResult, Registry};
use crate::session::Core;

/// Which end of a line [`Invoke::ResizeSub`] moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Boundary {
    Start,
    End,
}

/// A command with its arguments, as a pane builds it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Invoke {
    /// `select_subtitle_number`: the line `number` (1-based), added to or
    /// taken from the selection when `toggle`.
    SelectSubtitleNumber { number: usize, toggle: bool },
    /// `scroll_grid`: the grid by `lines`, down when positive.
    ScrollGrid { lines: i64 },
    /// `new_sub_at_pts --anchor`: a line starting (or, `by_end`, ending)
    /// at `pts`.
    NewSubAtPts { pts: i64, by_end: bool },
    /// `resize_sub`: the selected lines' start or end to `pts`.
    ResizeSub { boundary: Boundary, pts: i64 },
    /// `split_sub --pts`: the selected lines in two at `pts`.
    SplitSub { pts: i64 },
    /// `karaoke_set_boundary`: syllable boundary `boundary` (1-based) to
    /// `pts`.
    KaraokeSetBoundary { boundary: usize, pts: i64 },
    /// `karaoke_play_syllable`: syllable `syllable` (1-based).
    KaraokePlaySyllable { syllable: usize },
    /// `scroll_waveform`: the waveform by `fraction` of its width.
    ScrollWaveform { fraction: f64 },
    /// `zoom_waveform --centiseconds`: the waveform's zoom by `step`.
    ZoomWaveform { step: i64 },
}

impl Invoke {
    /// The command's name.
    pub const fn name(&self) -> &'static str {
        match self {
            Self::SelectSubtitleNumber { .. } => "select_subtitle_number",
            Self::ScrollGrid { .. } => "scroll_grid",
            Self::NewSubAtPts { .. } => "new_sub_at_pts",
            Self::ResizeSub { .. } => "resize_sub",
            Self::SplitSub { .. } => "split_sub",
            Self::KaraokeSetBoundary { .. } => "karaoke_set_boundary",
            Self::KaraokePlaySyllable { .. } => "karaoke_play_syllable",
            Self::ScrollWaveform { .. } => "scroll_waveform",
            Self::ZoomWaveform { .. } => "zoom_waveform",
        }
    }

    /// The words the command takes, as an ex line would give them.
    pub fn words(&self) -> Vec<String> {
        let owned = |words: &[&str]| words.iter().map(|&word| word.to_owned()).collect();
        match *self {
            Self::SelectSubtitleNumber { number, toggle } => {
                let mut words: Vec<String> = vec![number.to_string()];
                if toggle {
                    words.push("--toggle".to_owned());
                }
                words
            }
            Self::ScrollGrid { lines } => vec![lines.to_string()],
            Self::NewSubAtPts { pts, by_end } => {
                let mut words: Vec<String> = vec![pts.to_string(), "--anchor".to_owned()];
                if by_end {
                    words.push("--by-end".to_owned());
                }
                words
            }
            Self::ResizeSub { boundary, pts } => {
                let flag = match boundary {
                    Boundary::Start => "--start",
                    Boundary::End => "--end",
                };
                owned(&[flag, &pts.to_string()])
            }
            Self::SplitSub { pts } => owned(&["--pts", &pts.to_string()]),
            Self::KaraokeSetBoundary { boundary, pts } => owned(&[
                "--boundary",
                &boundary.to_string(),
                "--pts",
                &pts.to_string(),
            ]),
            Self::KaraokePlaySyllable { syllable } => vec![syllable.to_string()],
            Self::ScrollWaveform { fraction } => vec![fraction.to_string()],
            Self::ZoomWaveform { step } => owned(&[&step.to_string(), "--centiseconds"]),
        }
    }

    /// Runs the command as the top level would run it typed.
    pub fn run(&self, core: &mut Core, registry: &Registry) -> CommandResult {
        let name = self.name();
        let id = registry
            .resolve(name)
            .ok_or_else(|| CommandError::Unknown(name.to_owned()))?;
        let words = self.words();
        cmd::run(core, registry, id, None, Argv::Words(&words))
    }
}

#[cfg(test)]
mod tests {
    use super::{Boundary, Invoke};
    use crate::cmd::testing::setup;
    use crate::cmd::{Argv, Registry};

    /// Each variant's place in [`VARIANTS`]; adding a variant stops this
    /// match from compiling until it is given a place and a sample.
    const fn slot(invoke: &Invoke) -> usize {
        match invoke {
            Invoke::SelectSubtitleNumber { .. } => 0,
            Invoke::ScrollGrid { .. } => 1,
            Invoke::NewSubAtPts { .. } => 2,
            Invoke::ResizeSub { .. } => 3,
            Invoke::SplitSub { .. } => 4,
            Invoke::KaraokeSetBoundary { .. } => 5,
            Invoke::KaraokePlaySyllable { .. } => 6,
            Invoke::ScrollWaveform { .. } => 7,
            Invoke::ZoomWaveform { .. } => 8,
        }
    }

    /// The invoked commands that are Lua's.
    const LUA_COMMANDS: [&str; 6] = [
        "new_sub_at_pts",
        "scroll_grid",
        "scroll_waveform",
        "select_subtitle_number",
        "split_sub",
        "zoom_waveform",
    ];

    /// How many variants [`slot`] numbers.
    const VARIANTS: usize = 9;

    #[test]
    fn every_invocation_parses_as_its_command_does() {
        let invocations = [
            Invoke::SelectSubtitleNumber {
                number: 3,
                toggle: false,
            },
            Invoke::SelectSubtitleNumber {
                number: 3,
                toggle: true,
            },
            Invoke::ScrollGrid { lines: -4 },
            Invoke::NewSubAtPts {
                pts: 1500,
                by_end: false,
            },
            Invoke::NewSubAtPts {
                pts: 1500,
                by_end: true,
            },
            Invoke::ResizeSub {
                boundary: Boundary::Start,
                pts: 100,
            },
            Invoke::ResizeSub {
                boundary: Boundary::End,
                pts: 100,
            },
            Invoke::NewSubAtPts {
                pts: -500,
                by_end: false,
            },
            Invoke::ResizeSub {
                boundary: Boundary::Start,
                pts: -100,
            },
            Invoke::SplitSub { pts: 700 },
            Invoke::SplitSub { pts: -700 },
            Invoke::KaraokeSetBoundary {
                boundary: 2,
                pts: 900,
            },
            Invoke::KaraokePlaySyllable { syllable: 2 },
            Invoke::ScrollWaveform { fraction: -0.1 },
            Invoke::ZoomWaveform { step: 25 },
        ];
        let mut sampled = [false; VARIANTS];
        for invoke in &invocations {
            sampled[slot(invoke)] = true;
        }
        assert_eq!(sampled, [true; VARIANTS], "a variant has no sample");
        let (_, registry): (_, Registry) = setup(3);
        for invoke in invocations {
            // Lua's commands are not in this registry: moosub-lua's tests
            // run these
            if LUA_COMMANDS.contains(&invoke.name()) {
                continue;
            }
            let words = invoke.words();
            let entry = registry
                .get(invoke.name())
                .unwrap_or_else(|| panic!("{} is registered", invoke.name()));
            entry
                .handler
                .check(Argv::Words(&words))
                .unwrap_or_else(|error| panic!("{invoke:?}: {error}"));
        }
    }

    #[test]
    fn running_one_does_what_its_ex_line_does() {
        let (mut typed, registry) = setup(3);
        let (mut line, _) = setup(3);
        Invoke::ResizeSub {
            boundary: Boundary::Start,
            pts: 1500,
        }
        .run(&mut typed, &registry)
        .unwrap();
        crate::cmd::ex::execute(&mut line, &registry, "resize_sub --start 1500").unwrap();
        let times = |core: &crate::session::Core| {
            let subs = &core.documents.active().unwrap().document.subs;
            subs.iter()
                .map(|line| (line.start_time_ms, line.end_time_ms))
                .collect::<Vec<_>>()
        };
        assert_eq!(times(&typed), times(&line));
        assert_eq!(times(&typed)[0].0, 1500);
    }
}
