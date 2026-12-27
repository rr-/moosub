//! The grid's commands that move one end of lines' timing:
//! `sub_shift_time`, `snap_sub_boundary` and `resize_sub`, all through
//! [`set_boundary`], so a glued neighbour goes along.
//!
//! Differences from Python: `--frames` steps through the loaded video's
//! frame times (and moves nothing with no video, as Python), `resize_sub`
//! takes the pts as given, and nothing previews the boundary afterwards
//! (`timing_preview`). Autoglue is the `timing_autoglue` setting:
//! `unglue_next` is not ported.

use crate::cmd::ArgError;
use crate::cmd::grid::args::{Words, number, words};
use crate::cmd::util::{Edge, set_boundary, step_frames};
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry};
use crate::document::SubtitleLine;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<ShiftTime>()?;
    registry.add::<SnapSubBoundary>()?;
    registry.add::<ResizeSub>()?;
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
        for index in subs.target_indices() {
            let current = edge_ms(subs.line(index), args.edge);
            let target = if args.frames {
                step_frames(frames, current, delta).max(0)
            } else {
                (current + delta).max(0)
            };
            set_boundary(subs, index, args.edge, target, autoglue, frames);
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
}
