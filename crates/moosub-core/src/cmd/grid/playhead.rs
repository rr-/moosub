//! The grid's commands that play the video or move its playhead:
//! `toggle_pause`, `play_current_subtitle`, `play_region_around`,
//! `sel_play` (from `timing_selection_commands.py`), the boundary seeks, `seek_relative` and the keyframe and scene change
//! seeks.
//!
//! Each goes through the editor's media services, so it works against
//! whatever backend is installed (the fake one in the tests); with none,
//! the plays say why and the seeks do nothing, as Python's do with no
//! video.

use crate::cmd::ArgError;
use crate::cmd::grid::args::{number, words};
use crate::cmd::util::{marks, no_video, play_range, step_frames};
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry};
use crate::document::Document;
use crate::editor::Editor;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<TogglePause>()?;
    registry.add::<PlayCurrent>()?;
    registry.add::<PlayRegionAround>()?;
    registry.add::<SelPlay>()?;
    registry.add::<SeekToBoundary>()?;
    registry.add::<SeekToOtherBoundary>()?;
    registry.add::<SeekRelative>()?;
    registry.add::<SeekToMark<false>>()?;
    registry.add::<SeekToMark<true>>()?;
    Ok(())
}

/// The current line's times, if there is one.
fn current_times(document: Option<&Document>) -> Option<(i64, i64)> {
    let subs = &document?.subs;
    let line = subs.get(subs.current_sub()?)?;
    Some((line.start_time_ms, line.end_time_ms))
}

#[derive(Default)]
struct TogglePause;

command!(
    TogglePause,
    AsEdit,
    "toggle_pause",
    "toggle video playback pause"
);

no_args!(TogglePause);

impl Edit for TogglePause {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let editor = cx.editor_mut();
        let media = &mut editor.services.media;
        let (playback, target) = media.playback_with_target();
        if !playback.toggle_pause(target) {
            return Err(no_video(media));
        }
        editor.clear_flash();
        Ok(())
    }
}

#[derive(Default)]
struct PlayCurrent;

command!(
    PlayCurrent,
    AsEdit,
    "play_current_subtitle",
    "play the video over the current subtitle's time range"
);

no_args!(PlayCurrent);

impl Edit for PlayCurrent {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let Some((start, end)) = current_times(document.as_deref()) else {
            return Err(CommandError::Failed("No subtitles".to_owned()));
        };
        play_range(editor, start, Some(end), None)
    }
}

/// `play_region_around --start|--end [--before|--after]`: the half second
/// either side of the current line's boundary, or only the one side.
#[derive(Default)]
struct PlayRegionAround;

command!(
    PlayRegionAround,
    AsEdit,
    "play_region_around",
    "play a short region around the current subtitle's boundary"
);

#[derive(Debug, Clone, Copy)]
struct RegionArgs {
    start: bool,
    before: bool,
    after: bool,
}

impl ParseArgs for PlayRegionAround {
    type Args<'a> = RegionArgs;

    fn parse(&self, argv: Argv<'_>) -> Result<RegionArgs, ArgError> {
        let words = words(argv, ["--start", "--end", "--before", "--after"], 0)?;
        let start = words.one_of(&[0, 1], true)? == Some(0);
        let side = words.one_of(&[2, 3], false)?;
        Ok(RegionArgs {
            start,
            before: side == Some(2),
            after: side == Some(3),
        })
    }
}

impl Edit for PlayRegionAround {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, args: RegionArgs) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let Some((start, end)) = current_times(document.as_deref()) else {
            return Ok(());
        };
        let boundary = if args.start { start } else { end };
        let from = if args.after {
            boundary
        } else {
            (boundary - 500).max(0)
        };
        let to = if args.before {
            boundary
        } else {
            boundary + 500
        };
        play_range(editor, from, Some(to), None)
    }
}

/// What the boundary seeks jump between: the spectrogram's time selection
/// when there is one, otherwise the current line.
fn seek_span(document: Option<&Document>, editor: &Editor) -> Option<(i64, i64)> {
    editor.time_selection.or_else(|| current_times(document))
}

/// `sel_play`: plays the time selection, or the current line.
#[derive(Default)]
struct SelPlay;

command!(
    SelPlay,
    AsEdit,
    "sel_play",
    "play the time selection (the subtitle's times if none)"
);

no_args!(SelPlay);

impl Edit for SelPlay {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let Some((start, end)) = seek_span(document.as_deref(), editor) else {
            return Ok(());
        };
        play_range(editor, start, Some(end), None)
    }
}

/// `sub_seek_to_boundary --start|--end`.
#[derive(Default)]
struct SeekToBoundary;

command!(
    SeekToBoundary,
    AsEdit,
    "sub_seek_to_boundary",
    "seek the video to the start or end of the time selection, or of the current subtitle when nothing is selected"
);

impl ParseArgs for SeekToBoundary {
    type Args<'a> = bool;

    fn parse(&self, argv: Argv<'_>) -> Result<bool, ArgError> {
        let words = words(argv, ["--start", "--end"], 0)?;
        Ok(words.one_of(&[0, 1], true)? == Some(0))
    }
}

impl Edit for SeekToBoundary {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, start: bool) -> CommandResult {
        let (document, editor, _) = cx.parts();
        if let Some((from, to)) = seek_span(document.as_deref(), editor) {
            editor
                .services
                .media
                .seek(if start { from } else { to }, true);
        }
        Ok(())
    }
}

#[derive(Default)]
struct SeekToOtherBoundary;

command!(
    SeekToOtherBoundary,
    AsEdit,
    "sub_seek_to_other_boundary",
    "seek the video to the other end of the time selection, or of the current subtitle when nothing is selected"
);

no_args!(SeekToOtherBoundary);

impl Edit for SeekToOtherBoundary {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let span = seek_span(document.as_deref(), editor);
        let media = &mut editor.services.media;
        let (Some((start, end)), Some(pts)) = (span, media.position_ms()) else {
            return Ok(());
        };
        let target = if (pts - start).abs() <= (pts - end).abs() {
            end
        } else {
            start
        };
        media.seek(target, true);
        Ok(())
    }
}

/// How `seek_relative` counts its delta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unit {
    Frames,
    Seconds,
    Centiseconds,
}

/// `seek_relative DELTA --frames|--seconds|--centiseconds`: DELTA times
/// the count, back when negative; paused there.
#[derive(Default)]
struct SeekRelative;

command!(
    SeekRelative,
    AsEdit,
    "seek_relative",
    "seek the video by a relative amount of frames or time"
);

impl ParseArgs for SeekRelative {
    type Args<'a> = (f64, Unit);

    fn parse(&self, argv: Argv<'_>) -> Result<(f64, Unit), ArgError> {
        let words = words(argv, ["--frames", "--seconds", "--centiseconds"], 1)?;
        let delta = number(words.required(0, "a delta")?)?;
        let unit = match words.one_of(&[0, 1, 2], true)? {
            Some(0) => Unit::Frames,
            Some(1) => Unit::Seconds,
            _ => Unit::Centiseconds,
        };
        Ok((delta, unit))
    }
}

impl Edit for SeekRelative {
    fn run(
        &self,
        cx: &mut Cx<'_>,
        count: Option<u32>,
        (delta, unit): (f64, Unit),
    ) -> CommandResult {
        let media = &mut cx.editor_mut().services.media;
        let delta = delta * f64::from(count.unwrap_or(1));
        let current = media.position_ms().unwrap_or(0);
        // as Python's `int()`: towards zero, saturating
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_precision_loss,
            reason = "times in ms are far below 2^52; truncated as Python's int()"
        )]
        let target = match unit {
            Unit::Frames => step_frames(media.frame_times(), current, delta as i64),
            Unit::Seconds => (current as f64 + delta * 1000.0).max(0.0) as i64,
            Unit::Centiseconds => (current as f64 + delta * 10.0).max(0.0) as i64,
        };
        media.seek(target, true);
        Ok(())
    }
}

/// `seek_to_keyframe --prev|--next` (and `seek_to_scene_change`, with
/// `SCENE`): the count'th mark that way, clamped at the last one; nothing
/// when there is none that way.
#[derive(Default)]
struct SeekToMark<const SCENE: bool>;

command!(
    SeekToMark<false>,
    AsEdit,
    "seek_to_keyframe",
    "seek the video to a nearby keyframe"
);
command!(
    SeekToMark<true>,
    AsEdit,
    "seek_to_scene_change",
    "seek the video to a nearby scene change (found in the video band)"
);

impl<const SCENE: bool> ParseArgs for SeekToMark<SCENE> {
    type Args<'a> = bool;

    fn parse(&self, argv: Argv<'_>) -> Result<bool, ArgError> {
        let words = words(argv, ["--prev", "--next"], 0)?;
        Ok(words.one_of(&[0, 1], true)? == Some(0))
    }
}

/// The index in `marks` of the `steps`'th mark before (or after) `ms`,
/// clamped at the ends; `None` when there is none that way at all.
fn mark_index(marks: &[i64], ms: i64, prev: bool, steps: usize) -> Option<usize> {
    let further = steps.saturating_sub(1);
    if prev {
        let nearest = marks.partition_point(|&mark| mark < ms).checked_sub(1)?;
        Some(nearest.saturating_sub(further))
    } else {
        let nearest = marks.partition_point(|&mark| mark <= ms);
        (nearest < marks.len()).then(|| nearest.saturating_add(further).min(marks.len() - 1))
    }
}

impl<const SCENE: bool> Edit for SeekToMark<SCENE> {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, prev: bool) -> CommandResult {
        let media = &mut cx.editor_mut().services.media;
        let marks = marks::<SCENE>(media)?;
        let current = media.position_ms().unwrap_or(0);
        let steps = count.map_or(1, |count| usize::try_from(count).unwrap_or(usize::MAX));
        if let Some(index) = mark_index(marks, current, prev, steps) {
            let target = marks[index];
            media.seek(target, true);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::grid::testing::ex;
    use crate::cmd::media::fixture::Machine;
    use crate::media::backend::PlayerCommand;

    /// Runs `line`, a count glued to its name being a count.
    fn counted(m: &mut Machine, line: &str) {
        ex(&mut m.core, &m.registry, line);
    }

    fn seek(m: &mut Machine, ms: i64) {
        assert!(m.core.editor.services.media.seek(ms, true));
    }

    fn pts(m: &Machine) -> Option<i64> {
        m.core.editor.services.media.position_ms()
    }

    fn set_times(m: &mut Machine, index: usize, start: i64, end: i64) {
        let subs = &mut m.core.documents.active_mut().unwrap().document.subs;
        let line = subs.line_mut(index);
        (line.start_time_ms, line.end_time_ms) = (start, end);
        subs.set_current(Some(index));
    }

    #[test]
    fn toggle_pause_resumes_then_pauses() {
        let mut m = Machine::new(1);
        m.ex("toggle_pause");
        assert!(!m.core.editor.services.media.playback.paused());
        assert!(
            m.log
                .borrow()
                .commands
                .contains(&PlayerCommand::Paused(false))
        );
        m.ex("toggle_pause");
        assert!(m.core.editor.services.media.playback.paused());
        assert_eq!(m.flash(), "");
    }

    #[test]
    fn playing_without_a_video_says_so() {
        let (mut core, registry) = crate::cmd::testing::setup(1);
        for line in [
            "toggle_pause",
            "play_current_subtitle",
            "play_region_around --end",
            "sel_play",
        ] {
            crate::cmd::testing::ex(&mut core, &registry, line);
            assert_eq!(
                core.editor.flash.as_deref(),
                Some("No active video"),
                "{line}"
            );
        }
    }

    #[test]
    fn play_current_subtitle_plays_its_range() {
        let mut m = Machine::new(2);
        set_times(&mut m, 1, 1000, 2500);
        m.ex("play_current_subtitle");
        let playback = &m.core.editor.services.media.playback;
        assert_eq!(playback.active_range_end_ms(), Some(2500));
        assert!(!playback.paused());
        assert_eq!(pts(&m), Some(1000));
    }

    #[test]
    fn sel_play_plays_the_time_selection_else_the_line() {
        let mut m = Machine::new(1);
        set_times(&mut m, 0, 1000, 2500);
        m.ex("sel_play");
        assert_eq!(pts(&m), Some(1000));
        m.core.editor.time_selection = Some((5000, 6000));
        m.ex("sel_play");
        assert_eq!(pts(&m), Some(5000));
        let range_end = m.core.editor.services.media.playback.active_range_end_ms();
        assert_eq!(range_end, Some(6000));
    }

    #[test]
    fn play_region_around_plays_either_side_or_one() {
        // (args, start, end): the line ends at 2000
        let cases = [
            ("--end", 1500, 2000 + 500),
            ("--end --before", 1500, 2000),
            ("--end --after", 2000, 2500),
            ("--start", 0, 800),
        ];
        for (args, start, end) in cases {
            let mut m = Machine::new(1);
            set_times(&mut m, 0, 300, 2000);
            m.ex(&format!("play_region_around {args}"));
            assert_eq!(pts(&m), Some(start), "{args}");
            let range_end = m.core.editor.services.media.playback.active_range_end_ms();
            assert_eq!(range_end, Some(end), "{args}");
        }
    }

    #[test]
    fn boundary_seeks_go_to_the_time_selection_first() {
        let mut m = Machine::new(1);
        set_times(&mut m, 0, 1000, 2000);
        m.ex("sub_seek_to_boundary --end");
        assert_eq!(pts(&m), Some(2000));
        m.ex("sub_seek_to_other_boundary");
        assert_eq!(pts(&m), Some(1000));
        m.ex("sub_seek_to_other_boundary");
        assert_eq!(pts(&m), Some(2000));
        m.core.editor.time_selection = Some((5000, 6000));
        m.ex("sub_seek_to_boundary --start");
        assert_eq!(pts(&m), Some(5000));
        assert!(m.core.editor.services.media.playback.paused());
    }

    #[test]
    fn seek_relative_counts_time_and_frames() {
        let mut m = Machine::new(1);
        let frames = m.core.editor.services.media.frame_times().to_vec();
        seek(&mut m, 1000);
        m.ex("seek_relative 1.5 --seconds");
        assert_eq!(pts(&m), Some(2500));
        counted(&mut m, "3seek_relative -1 --centiseconds");
        assert_eq!(pts(&m), Some(2470));
        m.ex("seek_relative -9 --seconds");
        assert_eq!(pts(&m), Some(0));
        counted(&mut m, "2seek_relative 1 --frames");
        assert_eq!(pts(&m), Some(frames[2]));
        m.ex("seek_relative -1 --frames");
        assert_eq!(pts(&m), Some(frames[1]));
    }

    #[test]
    fn seek_relative_needs_a_unit() {
        let mut m = Machine::new(1);
        m.ex("seek_relative 1");
        assert!(m.flash().contains("one of --frames"), "{}", m.flash());
    }

    #[test]
    fn mark_seeks_clamp_a_count_and_stay_put_past_the_ends() {
        // (pts, prev, steps, index)
        let marks = [100, 200, 300];
        let cases = [
            (150, true, 1, Some(0)),
            (200, true, 1, Some(0)),
            (250, true, 9, Some(0)),
            (100, true, 1, None),
            (150, false, 1, Some(1)),
            (200, false, 1, Some(2)),
            (0, false, 9, Some(2)),
            (300, false, 1, None),
        ];
        for (ms, prev, steps, index) in cases {
            assert_eq!(
                mark_index(&marks, ms, prev, steps),
                index,
                "{ms} {prev} {steps}"
            );
        }
    }

    #[test]
    fn seek_to_scene_change_goes_between_the_cuts() {
        let mut m = Machine::new(1);
        m.ex("seek_to_scene_change --next");
        assert_eq!(m.flash(), "No scene changes (yet)");
        m.core
            .editor
            .services
            .media
            .set_scene_cuts(&[1000, 4000, 8000]);
        seek(&mut m, 2000);
        m.ex("seek_to_scene_change --next");
        assert_eq!(pts(&m), Some(4000));
        counted(&mut m, "2seek_to_scene_change --prev");
        assert_eq!(pts(&m), Some(1000));
        m.ex("seek_to_scene_change --prev");
        assert_eq!(pts(&m), Some(1000));
    }

    #[test]
    fn mark_seeks_say_when_there_are_none() {
        let (mut core, registry) = crate::cmd::testing::setup(1);
        let cases = [
            ("seek_to_keyframe --next", "No keyframes"),
            ("seek_to_scene_change --next", "No scene changes (yet)"),
            ("snap_to_keyframe --end --prev", "No keyframes"),
        ];
        for (line, flash) in cases {
            crate::cmd::testing::ex(&mut core, &registry, line);
            assert_eq!(core.editor.flash.as_deref(), Some(flash), "{line}");
        }
    }
}
