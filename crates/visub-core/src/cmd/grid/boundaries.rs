//! The grid's commands that move lines' timing: `sub_shift_time`,
//! `snap_sub_boundary`, `resize_sub`, `sub_set_time`, `snap_to_keyframe`
//! and `snap_to_scene_change` move one end through [`set_boundary`], so
//! a glued neighbour goes along, and most then preview it
//! (`timing_preview`); `sub_place_at_frame` and `align` move both.
//!
//! Differences from Python: `--frames` steps through the loaded video's
//! frame times (and moves nothing with no video, as Python), and
//! `resize_sub` takes the pts as given. Autoglue is the `timing_autoglue`
//! setting: `unglue_next` is not ported.

use crate::cmd::ArgError;
use crate::cmd::grid::args::{Words, number, words};
use crate::cmd::util::{Edge, failed, marks, no_video, preview_edge, set_boundary, step_frames};
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry};
use crate::document::SubtitleLine;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<ShiftTime>()?;
    registry.add::<SnapSubBoundary>()?;
    registry.add::<ResizeSub>()?;
    registry.add::<SetTime>()?;
    registry.add::<SnapToMark<false>>()?;
    registry.add::<SnapToMark<true>>()?;
    registry.add::<PlaceAtFrame>()?;
    registry.add::<Align>()?;
    Ok(())
}

/// The edge `--start` or `--end` (flags `start` and `start + 1`) names.
fn edge<const F: usize>(words: &Words<'_, F>, start: usize) -> Result<Edge, ArgError> {
    Ok(if words.one_of(&[start, start + 1], true)? == Some(start) {
        Edge::Start
    } else {
        Edge::End
    })
}

const fn edge_ms(line: &SubtitleLine, edge: Edge) -> i64 {
    match edge {
        Edge::Start => line.start_time_ms,
        Edge::End => line.end_time_ms,
    }
}

/// `sub_shift_time DELTA --ms|--frames --start|--end`.
#[derive(Default)]
struct ShiftTime;

command!(
    ShiftTime,
    AsEdit,
    "sub_shift_time",
    "shift the selected subtitles' start or end time",
    takes_range
);

#[derive(Debug, Clone, Copy)]
struct ShiftArgs {
    delta: i64,
    frames: bool,
    edge: Edge,
}

impl ParseArgs for ShiftTime {
    type Args<'a> = ShiftArgs;

    fn parse(&self, argv: Argv<'_>) -> Result<ShiftArgs, ArgError> {
        let words = words(argv, ["--frames", "--ms", "--start", "--end"], 1)?;
        Ok(ShiftArgs {
            delta: number(words.required(0, "a delta")?)?,
            frames: words.one_of(&[0, 1], true)? == Some(0),
            edge: edge(&words, 2)?,
        })
    }
}

impl Edit for ShiftTime {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, args: ShiftArgs) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
        let delta = args.delta.saturating_mul(i64::from(count.unwrap_or(1)));
        let autoglue = editor.settings.timing_autoglue;
        let frames = editor.services.media.frame_times();
        let indices = subs.target_indices();
        for &index in &indices {
            let current = edge_ms(subs.line(index), args.edge);
            let target = if args.frames {
                step_frames(frames, current, delta).max(0)
            } else {
                (current + delta).max(0)
            };
            set_boundary(subs, index, args.edge, target, autoglue, frames);
        }
        if !indices.is_empty() {
            preview_edge(editor, subs, args.edge);
        }
        Ok(())
    }
}

/// `snap_sub_boundary --start|--end --prev|--next`: the current line's
/// start to the previous line's end, or its end to the next one's start
/// (and the other way round).
#[derive(Default)]
struct SnapSubBoundary;

command!(
    SnapSubBoundary,
    AsEdit,
    "snap_sub_boundary",
    "snap the current subtitle's boundary to a neighboring one"
);

impl ParseArgs for SnapSubBoundary {
    type Args<'a> = (Edge, bool);

    fn parse(&self, argv: Argv<'_>) -> Result<(Edge, bool), ArgError> {
        let words = words(argv, ["--start", "--end", "--prev", "--next"], 0)?;
        let edge = edge(&words, 0)?;
        Ok((edge, words.one_of(&[2, 3], true)? == Some(2)))
    }
}

impl Edit for SnapSubBoundary {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (edge, prev): (Edge, bool)) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
        let Some(current) = subs.current_sub().filter(|_| !subs.is_empty()) else {
            return Ok(());
        };
        let neighbour = if prev {
            current.checked_sub(1)
        } else {
            Some(current + 1)
        };
        let Some(adjacent) = neighbour.and_then(|index| subs.get(index)) else {
            return Ok(());
        };
        let other_edge = match edge {
            Edge::Start => Edge::End,
            Edge::End => Edge::Start,
        };
        let target = edge_ms(adjacent, other_edge);
        set_boundary(
            subs,
            current,
            edge,
            target,
            editor.settings.timing_autoglue,
            editor.services.media.frame_times(),
        );
        preview_edge(editor, subs, edge);
        Ok(())
    }
}

/// `resize_sub --start|--end PTS`: the boundary to `PTS`, swapping the
/// ends if they cross.
#[derive(Default)]
struct ResizeSub;

command!(
    ResizeSub,
    AsEdit,
    "resize_sub",
    "set the selected subtitles' start or end time to a given pts",
    takes_range
);

impl ParseArgs for ResizeSub {
    type Args<'a> = (Edge, i64);

    fn parse(&self, argv: Argv<'_>) -> Result<(Edge, i64), ArgError> {
        let words = words(argv, ["--start", "--end"], 1)?;
        Ok((edge(&words, 0)?, number(words.required(0, "a pts")?)?))
    }
}

impl Edit for ResizeSub {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (edge, pts): (Edge, i64)) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
        let autoglue = editor.settings.timing_autoglue;
        let frames = editor.services.media.frame_times();
        for index in subs.target_indices() {
            set_boundary(subs, index, edge, pts, autoglue, frames);
            let line = subs.line(index);
            if line.start_time_ms > line.end_time_ms {
                let line = subs.line_mut(index);
                (line.start_time_ms, line.end_time_ms) = (line.end_time_ms, line.start_time_ms);
            }
        }
        Ok(())
    }
}

/// `sub_set_time --start|--end [--chain]`: the boundary to the playhead.
/// With `--chain --end`, while playing with `timing_autochain` on, the
/// next line becomes the current one and playback runs on.
#[derive(Default)]
struct SetTime;

command!(
    SetTime,
    AsEdit,
    "sub_set_time",
    "set the selected subtitles' start or end time to the current pts",
    takes_range
);

impl ParseArgs for SetTime {
    type Args<'a> = (Edge, bool);

    fn parse(&self, argv: Argv<'_>) -> Result<(Edge, bool), ArgError> {
        let words = words(argv, ["--start", "--end", "--chain"], 0)?;
        Ok((edge(&words, 0)?, words.has(2)))
    }
}

impl Edit for SetTime {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (edge, chain): (Edge, bool)) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
        let Some(pts) = editor
            .services
            .media
            .position_ms()
            .filter(|_| !subs.is_empty())
        else {
            return Ok(());
        };
        let indices = subs.target_indices();
        if indices.is_empty() {
            return Ok(());
        }
        let autoglue = editor.settings.timing_autoglue;
        let frames = editor.services.media.frame_times();
        for index in indices {
            set_boundary(subs, index, edge, pts, autoglue, frames);
        }
        let media = &mut editor.services.media;
        let next = subs
            .current_sub()
            .map(|current| current + 1)
            .filter(|&next| next < subs.count());
        if chain
            && edge == Edge::End
            && editor.settings.timing_autochain
            && !media.playback.paused()
            && subs.selection.is_none()
            && let Some(next) = next
        {
            // on to the next line, without the seek (and pause) that
            // changing lines brings
            media.skip_next_follow();
            subs.set_current(Some(next));
            return Ok(());
        }
        preview_edge(editor, subs, edge);
        Ok(())
    }
}

/// `snap_to_keyframe --start|--end --prev|--next` (and
/// `snap_to_scene_change`, with `SCENE`): the boundary to the nearest
/// mark that way.
#[derive(Default)]
struct SnapToMark<const SCENE: bool>;

command!(
    SnapToMark<false>,
    AsEdit,
    "snap_to_keyframe",
    "snap the selected subtitles' boundary to a nearby keyframe",
    takes_range
);
command!(
    SnapToMark<true>,
    AsEdit,
    "snap_to_scene_change",
    "snap the selected subtitles' boundary to a nearby scene change (found in the video band)",
    takes_range
);

impl<const SCENE: bool> ParseArgs for SnapToMark<SCENE> {
    type Args<'a> = (Edge, bool);

    fn parse(&self, argv: Argv<'_>) -> Result<(Edge, bool), ArgError> {
        let words = words(argv, ["--start", "--end", "--prev", "--next"], 0)?;
        let edge = edge(&words, 0)?;
        Ok((edge, words.one_of(&[2, 3], true)? == Some(2)))
    }
}

impl<const SCENE: bool> Edit for SnapToMark<SCENE> {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (edge, prev): (Edge, bool)) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
        let indices = subs.target_indices();
        if indices.is_empty() {
            return Ok(());
        }
        let media = &editor.services.media;
        let marks = marks::<SCENE>(media)?;
        let autoglue = editor.settings.timing_autoglue;
        let mut moved = false;
        for index in indices {
            let boundary = edge_ms(subs.line(index), edge);
            let at = if prev {
                marks
                    .partition_point(|&mark| mark < boundary)
                    .checked_sub(1)
            } else {
                Some(marks.partition_point(|&mark| mark <= boundary))
            };
            if let Some(&target) = at.and_then(|at| marks.get(at)) {
                set_boundary(subs, index, edge, target, autoglue, media.frame_times());
                moved = true;
            }
        }
        if !moved {
            let what = if SCENE { "scene change" } else { "keyframe" };
            return Err(failed(format!("No {what} in that direction")));
        }
        editor.clear_flash();
        preview_edge(editor, subs, edge);
        Ok(())
    }
}

/// `sub_place_at_frame`: the lines start at the playhead, lasting
/// `default_sub_duration_ms`.
#[derive(Default)]
struct PlaceAtFrame;

command!(
    PlaceAtFrame,
    AsEdit,
    "sub_place_at_frame",
    "move the selected subtitles to start at the current pts",
    takes_range
);

no_args!(PlaceAtFrame);

impl Edit for PlaceAtFrame {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
        let Some(pts) = editor.services.media.position_ms() else {
            return Ok(());
        };
        let duration = editor.settings.default_sub_duration_ms;
        for index in subs.target_indices() {
            let line = subs.line_mut(index);
            (line.start_time_ms, line.end_time_ms) = (pts, pts + duration);
        }
        Ok(())
    }
}

/// `align`: both ends of the lines to their nearest frames.
#[derive(Default)]
struct Align;

command!(
    Align,
    AsEdit,
    "align",
    "snap the selected subtitles' boundaries to the nearest frames",
    takes_range
);

no_args!(Align);

/// The frame time in `frames` nearest `ms` (the earlier one on a tie);
/// `None` with no frames.
fn nearest_frame(frames: &[i64], ms: i64) -> Option<i64> {
    let at = frames.partition_point(|&frame| frame < ms);
    let after = frames.get(at).copied();
    let before = at.checked_sub(1).and_then(|at| frames.get(at)).copied();
    match (before, after) {
        (Some(before), Some(after)) if ms - before <= after - ms => Some(before),
        (_, Some(after)) => Some(after),
        (before, None) => before,
    }
}

impl Edit for Align {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
        let indices = subs.target_indices();
        if indices.is_empty() {
            return Ok(());
        }
        let media = &editor.services.media;
        let frames = media.frame_times();
        if frames.is_empty() {
            return Err(no_video(media));
        }
        for index in indices {
            let line = subs.line(index);
            let start = nearest_frame(frames, line.start_time_ms);
            let end = nearest_frame(frames, line.end_time_ms);
            let line = subs.line_mut(index);
            line.start_time_ms = start.unwrap_or(line.start_time_ms);
            line.end_time_ms = end.unwrap_or(line.end_time_ms);
        }
        editor.clear_flash();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::cmd::Registry;
    use crate::cmd::grid::testing::ex;
    use crate::cmd::media::fixture::Machine;
    use crate::cmd::testing::setup;
    use crate::document::{Selection, SubsNamespace, SubtitleLine};
    use crate::session::Core;

    fn subs(core: &mut Core) -> &mut SubsNamespace {
        &mut core.documents.active_mut().unwrap().document.subs
    }

    fn times(core: &mut Core) -> Vec<(i64, i64)> {
        subs(core)
            .iter()
            .map(|line| (line.start_time_ms, line.end_time_ms))
            .collect()
    }

    /// Three lines, the first two glued, on the middle one.
    fn glued() -> (Core, Registry) {
        let (mut core, registry) = setup(0);
        let line = |start_time_ms, end_time_ms| SubtitleLine {
            start_time_ms,
            end_time_ms,
            ..SubtitleLine::default()
        };
        subs(&mut core).set_lines([line(0, 1000), line(1000, 2000), line(2500, 3000)]);
        subs(&mut core).set_current(Some(1));
        (core, registry)
    }

    // test_vim_seek.py's boundary nudges, in milliseconds

    #[test]
    fn sub_shift_time_moves_one_edge_by_the_delta_times_the_count() {
        let cases: [(&str, [(i64, i64); 3]); 5] = [
            (
                "sub_shift_time -500 --ms --start",
                [(0, 500), (500, 2000), (2500, 3000)],
            ),
            (
                "sub_shift_time 300 --ms --end",
                [(0, 1000), (1000, 2300), (2500, 3000)],
            ),
            (
                "2sub_shift_time 300 --ms --end",
                [(0, 1000), (1000, 2600), (2500, 3000)],
            ),
            // never below zero; the glued end goes along, as far as empty
            (
                "sub_shift_time -5000 --ms --start",
                [(0, 0), (0, 2000), (2500, 3000)],
            ),
            // no video: no frames to step by
            (
                "sub_shift_time 1 --frames --end",
                [(0, 1000), (1000, 2000), (2500, 3000)],
            ),
        ];
        for (command, expected) in cases {
            let (mut core, registry) = glued();
            ex(&mut core, &registry, command);
            assert_eq!(times(&mut core), expected, "{command}");
        }
    }

    #[test]
    fn sub_shift_time_steps_by_the_loaded_videos_frames() {
        // the fake video shows a frame every 250 ms
        let cases = [
            ("sub_shift_time 2 --frames --end", 1500),
            ("sub_shift_time -3 --frames --end", 250),
            ("sub_shift_time -9 --frames --end", 0),
        ];
        for (command, end_ms) in cases {
            let mut m = Machine::new(1);
            let subs = &mut m.core.documents.active_mut().unwrap().document.subs;
            subs.line_mut(0).start_time_ms = 0;
            subs.line_mut(0).end_time_ms = 1000;
            m.ex(command);
            let line = m.core.documents.active().unwrap().document.subs.line(0);
            assert_eq!(line.end_time_ms, end_ms, "{command}: {}", m.flash());
        }
    }

    #[test]
    fn sub_shift_time_leaves_glued_lines_when_autoglue_is_off() {
        let (mut core, registry) = glued();
        core.editor
            .settings
            .edit(|settings| settings.timing_autoglue = false);
        ex(&mut core, &registry, "sub_shift_time -500 --ms --start");
        assert_eq!(times(&mut core), [(0, 1000), (500, 2000), (2500, 3000)]);
    }

    #[test]
    fn sub_shift_time_moves_every_selected_line() {
        let (mut core, registry) = glued();
        subs(&mut core).selection = Some(Selection::with_indices(0, 2, [0, 2]));
        ex(&mut core, &registry, "sub_shift_time 100 --ms --end");
        assert_eq!(times(&mut core), [(0, 1100), (1100, 2000), (2500, 3100)]);
    }

    #[test]
    fn sub_shift_time_needs_its_flags() {
        let (mut core, registry) = glued();
        ex(&mut core, &registry, "sub_shift_time 100 --start");
        let flash = core.editor.flash.clone().unwrap();
        assert!(flash.contains("--frames, --ms"), "{flash}");
    }

    #[test]
    fn snap_sub_boundary_meets_a_neighbour() {
        let cases: [(&str, [(i64, i64); 3]); 4] = [
            ("--end --next", [(0, 1000), (1000, 2500), (2500, 3000)]),
            ("--start --prev", [(0, 1000), (1000, 2000), (2500, 3000)]),
            // a start goes to an end, glued neighbour and all
            ("--start --next", [(0, 3000), (3000, 2000), (2500, 3000)]),
            ("--end --prev", [(0, 1000), (1000, 0), (2500, 3000)]),
        ];
        for (flags, expected) in cases {
            let (mut core, registry) = glued();
            ex(&mut core, &registry, &format!("snap_sub_boundary {flags}"));
            assert_eq!(times(&mut core), expected, "{flags}");
        }
        let (mut core, registry) = glued();
        subs(&mut core).set_current(Some(2));
        ex(&mut core, &registry, "snap_sub_boundary --end --next");
        assert_eq!(times(&mut core)[2], (2500, 3000));
    }

    // test_video.py, without video

    #[test]
    fn resize_sub_takes_the_raw_pts_and_swaps_crossed_ends() {
        let (mut core, registry) = glued();
        ex(&mut core, &registry, "resize_sub --start 1037");
        assert_eq!(times(&mut core)[..2], [(0, 1037), (1037, 2000)]);
        ex(&mut core, &registry, "resize_sub --start 2100");
        assert_eq!(times(&mut core)[1], (2000, 2100));
    }

    /// A video and lines of `spans`, on line `current`, paused at `pts`.
    fn timed(spans: &[(i64, i64)], current: usize, pts: i64) -> Machine {
        let mut m = Machine::new(0);
        subs(&mut m.core).set_lines(spans.iter().map(|&(start_time_ms, end_time_ms)| {
            SubtitleLine {
                start_time_ms,
                end_time_ms,
                ..SubtitleLine::default()
            }
        }));
        subs(&mut m.core).set_current(Some(current));
        assert!(m.core.editor.services.media.seek(pts, true));
        m
    }

    fn preview(m: &Machine) -> (Option<i64>, Option<i64>) {
        let playback = &m.core.editor.services.media.playback;
        (playback.active_range_end_ms(), playback.restore_ms())
    }

    #[test]
    fn sub_set_time_moves_the_edge_to_the_playhead() {
        let mut m = timed(&[(0, 1000), (1000, 2000), (5000, 6000)], 1, 1500);
        m.core.editor.settings.edit(|s| s.timing_preview = false);
        m.ex("sub_set_time --end");
        m.ex("sub_set_time");
        assert!(m.flash().contains("one of --start, --end"), "{}", m.flash());
        assert!(m.core.editor.services.media.seek(800, true));
        m.ex("sub_set_time --start");
        // the glued end went along
        assert_eq!(times(&mut m.core), [(0, 800), (800, 1500), (5000, 6000)]);
        assert_eq!(subs(&mut m.core).current_sub(), Some(1));
    }

    #[test]
    fn sub_set_time_chains_on_while_playing_with_autochain() {
        for autochain in [true, false] {
            let mut m = timed(&[(0, 1000), (1000, 2000), (5000, 6000)], 1, 1500);
            m.core
                .editor
                .settings
                .edit(|s| s.timing_autochain = autochain);
            m.ex("toggle_pause");
            m.ex("sub_set_time --end --chain");
            assert_eq!(subs(&mut m.core).line(1).end_time_ms, 1500);
            let expected = if autochain { 2 } else { 1 };
            assert_eq!(subs(&mut m.core).current_sub(), Some(expected));
            assert_eq!(m.core.editor.services.media.take_follow_skip(), autochain);
            // nor previews while spotting
            assert_eq!(preview(&m), (None, None));
        }
    }

    #[test]
    fn timing_preview_auditions_the_edge_and_puts_the_playhead_back() {
        let mut m = timed(&[(20000, 25000)], 0, 7000);
        m.ex("sub_shift_time 100 --ms --start");
        assert_eq!(preview(&m), (Some(20600), Some(7000)));
        assert_eq!(m.core.editor.services.media.position_ms(), Some(19600));
        // a second nudge while the first preview plays: back to the same place
        m.ex("sub_shift_time 100 --ms --start");
        assert_eq!(preview(&m), (Some(20700), Some(7000)));
    }

    #[test]
    fn timing_preview_stays_quiet_while_playing_or_turned_off() {
        let mut m = timed(&[(20000, 25000)], 0, 7000);
        m.ex("toggle_pause");
        m.ex("snap_sub_boundary --end --next");
        m.ex("sub_shift_time 100 --ms --start");
        assert_eq!(preview(&m), (None, None));
        let mut m = timed(&[(20000, 25000)], 0, 7000);
        m.core.editor.settings.edit(|s| s.timing_preview = false);
        m.ex("sub_shift_time 100 --ms --start");
        assert_eq!(preview(&m), (None, None));
    }

    #[test]
    fn snap_to_scene_change_moves_the_edge_to_the_nearest_cut_that_way() {
        let mut m = timed(&[(1000, 2000), (3000, 4000)], 0, 0);
        m.core.editor.settings.edit(|s| s.timing_preview = false);
        m.ex("snap_to_scene_change --end --next");
        assert_eq!(m.flash(), "No scene changes (yet)");
        m.core
            .editor
            .services
            .media
            .set_scene_cuts(&[500, 2000, 2400]);
        m.ex("snap_to_scene_change --end --next");
        assert_eq!(times(&mut m.core), [(1000, 2400), (3000, 4000)]);
        m.ex("snap_to_scene_change --start --prev");
        assert_eq!(times(&mut m.core), [(500, 2400), (3000, 4000)]);
        m.ex("snap_to_scene_change --start --prev");
        assert_eq!(m.flash(), "No scene change in that direction");
        // a selection snaps each line
        subs(&mut m.core).selection = Some(Selection::range(0, 1));
        m.ex("snap_to_scene_change --end --prev");
        assert_eq!(times(&mut m.core), [(500, 2000), (3000, 2400)]);
    }

    #[test]
    fn sub_place_at_frame_starts_the_lines_at_the_playhead() {
        let mut m = timed(&[(0, 1000), (2000, 2500)], 1, 4000);
        m.ex("sub_place_at_frame");
        let duration = m.core.editor.settings.default_sub_duration_ms;
        assert_eq!(times(&mut m.core), [(0, 1000), (4000, 4000 + duration)]);
    }

    #[test]
    fn align_snaps_both_ends_to_the_nearest_frames() {
        let mut m = timed(&[(0, 1000)], 0, 0);
        let frames = m.core.editor.services.media.frame_times().to_vec();
        let step = frames[1] - frames[0];
        let (start, end) = (frames[2] + step / 2 - 1, frames[5] + step / 2 + 1);
        subs(&mut m.core).set_lines([SubtitleLine {
            start_time_ms: start,
            end_time_ms: end,
            ..SubtitleLine::default()
        }]);
        m.ex("align");
        assert_eq!(times(&mut m.core), [(frames[2], frames[6])]);
    }

    #[test]
    fn align_needs_a_video() {
        let (mut core, registry) = glued();
        ex(&mut core, &registry, "align");
        assert_eq!(core.editor.flash.as_deref(), Some("No active video"));
    }

    #[test]
    fn nearest_frame_takes_the_earlier_on_a_tie() {
        let frames = [0, 40, 80];
        let cases = [(-5, 0), (19, 0), (20, 0), (21, 40), (79, 80), (500, 80)];
        for (ms, expected) in cases {
            assert_eq!(super::nearest_frame(&frames, ms), Some(expected), "{ms}");
        }
        assert_eq!(super::nearest_frame(&[], 5), None);
    }
}
