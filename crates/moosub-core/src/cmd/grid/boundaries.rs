//! The grid's commands that move lines' timing: `snap_to_keyframe` and
//! `snap_to_scene_change` move one end through [`set_boundary`], so a
//! glued neighbour goes along, and then preview it (`timing_preview`).
//! `snap_sub_boundary`, `resize_sub`, `sub_place_at_frame` and `align`
//! are Lua: the repo's `commands/boundaries.lua`.
//! `sub_shift_time` is Lua: the repo's `commands/timing.lua`.
//!
//! Differences from Python: `--frames` steps through the loaded video's
//! frame times (and moves nothing with no video, as Python), and
//! the pts is taken as given. Autoglue is the `timing_autoglue`
//! setting, unless `unglue_next` turned it off for this command.

use crate::cmd::ArgError;
use crate::cmd::grid::args::{Words, words};
use crate::cmd::util::{Edge, failed, marks, preview_edge, set_boundary};
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry};
use crate::document::SubtitleLine;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<SnapToMark<false>>()?;
    registry.add::<SnapToMark<true>>()?;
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
        let autoglue = editor.autoglue();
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

#[cfg(test)]
mod tests {
    use crate::cmd::media::fixture::Machine;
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
}
