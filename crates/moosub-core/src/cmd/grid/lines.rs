//! The grid's commands that add whole lines: `split_sub` and
//! `new_sub_at_pts`. `sub_insert`, `sub_move`, `sort_subs`, `merge_next`
//! and the glues are Lua, the repo's `commands/lines.lua`.
//!
//! Differences from Python: no time is aligned to a frame. Without a
//! pts, `split_sub` and `new_sub_at_pts` work at the playhead, and do
//! nothing with no video, as Python's.

use crate::cmd::ArgError;
use crate::cmd::grid::args::{number, words};
use crate::cmd::util::failed;
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry};
use crate::document::{SubsNamespace, SubtitleLine};

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<SplitSub>()?;
    registry.add::<NewSubAtPts>()?;
    Ok(())
}

/// `split_sub [--pts N]`.
#[derive(Default)]
struct SplitSub;

command!(
    SplitSub,
    AsEdit,
    "split_sub",
    "split the subtitle at the current or given pts"
);

impl ParseArgs for SplitSub {
    type Args<'a> = Option<i64>;

    fn parse(&self, argv: Argv<'_>) -> Result<Option<i64>, ArgError> {
        let words = words(argv, ["--pts="], 0)?;
        words.value(0).map(number).transpose()
    }
}

impl Edit for SplitSub {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, pts: Option<i64>) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
        if subs.is_empty() {
            return Ok(());
        }
        let Some(pts) = pts else {
            let playhead = editor.services.media.position_ms();
            return split_current_at(subs, playhead);
        };
        let spans = |line: &SubtitleLine| line.start_time_ms < pts && pts < line.end_time_ms;
        let matches: Vec<usize> = (0..subs.count())
            .filter(|&index| spans(subs.line(index)))
            .collect();
        let Some(&highest) = matches.last() else {
            return Ok(());
        };
        // highest first, so each insertion leaves the lower matches in place
        for &index in matches.iter().rev() {
            let line = subs.line_mut(index);
            let old_end = line.end_time_ms;
            line.end_time_ms = pts;
            let mut second = line.duplicate();
            (second.start_time_ms, second.end_time_ms) = (pts, old_end);
            subs.insert(index + 1, second);
        }
        // the highest match's second half, pushed down by every other one's
        subs.set_current(Some(highest + matches.len()));
        subs.selection = None;
        Ok(())
    }
}

/// Splits the current line at `playhead`, which must fall inside it;
/// nothing without a current line or a playhead.
fn split_current_at(subs: &mut SubsNamespace, playhead: Option<i64>) -> CommandResult {
    let (Some(index), Some(pts)) = (subs.current_sub(), playhead) else {
        return Ok(());
    };
    let line = subs.line_mut(index);
    if !(line.start_time_ms < pts && pts < line.end_time_ms) {
        return Err(failed("PTS not inside current subtitle"));
    }
    let old_end = line.end_time_ms;
    line.end_time_ms = pts;
    // both halves keep every language's text and the note
    let mut second = line.duplicate();
    (second.start_time_ms, second.end_time_ms) = (pts, old_end);
    subs.insert(index + 1, second);
    subs.set_current(Some(index + 1));
    subs.selection = None;
    Ok(())
}

/// Inserts a line at `pts`, before the first line starting after it,
/// lasting `duration` but ending by that line's start: `new_sub_at_pts`
/// at the playhead.
fn insert_plain(subs: &mut SubsNamespace, pts: i64, duration: i64) {
    let insert_at = (0..subs.count())
        .find(|&index| subs.line(index).start_time_ms > pts)
        .unwrap_or(subs.count());
    let mut end = pts + duration;
    if let Some(next) = subs.get(insert_at) {
        end = end.min(next.start_time_ms);
    }
    let line = SubtitleLine {
        start_time_ms: pts,
        end_time_ms: end.max(pts),
        ..SubtitleLine::default()
    };
    subs.insert(insert_at, line);
    subs.set_current(Some(insert_at));
    subs.selection = None;
}

/// `new_sub_at_pts [PTS] [--by-end] [--anchor]`: the spectrogram's
/// ctrl+click, placed against the selection or the current line.
#[derive(Default)]
struct NewSubAtPts;

command!(
    NewSubAtPts,
    AsEdit,
    "new_sub_at_pts",
    "insert a new subtitle at the current or given pts"
);

#[derive(Debug, Clone, Copy)]
struct NewSubArgs {
    pts: Option<i64>,
    by_end: bool,
}

impl ParseArgs for NewSubAtPts {
    type Args<'a> = NewSubArgs;

    fn parse(&self, argv: Argv<'_>) -> Result<NewSubArgs, ArgError> {
        // `--anchor` is what the click passes; the anchor is always used
        let words = words(argv, ["--by-end", "--anchor"], 1)?;
        Ok(NewSubArgs {
            pts: words.positional(0).map(number).transpose()?,
            by_end: words.has(0),
        })
    }
}

impl Edit for NewSubAtPts {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, args: NewSubArgs) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
        let duration = editor.settings.default_sub_duration_ms;
        let Some(pts) = args.pts else {
            if let Some(pts) = editor.services.media.position_ms() {
                insert_plain(subs, pts, duration);
            }
            return Ok(());
        };
        let anchor = match &subs.selection {
            Some(selection) => Some((selection.start(), selection.end())),
            None => subs.current_sub().map(|current| (current, current)),
        };
        let (insert_at, start, end) = match anchor {
            None if args.by_end => (0, (pts - duration).max(0), pts),
            None => (0, pts, pts + duration),
            Some((first, last)) => {
                let anchor_start = subs.line(first).start_time_ms;
                let anchor_end = subs.line(last).end_time_ms;
                match (args.by_end, pts >= anchor_end, pts <= anchor_start) {
                    (true, true, _) => (last + 1, anchor_end, pts),
                    (true, false, true) => (first, pts - duration, pts),
                    (false, true, _) => (last + 1, pts, pts + duration),
                    _ => (first, pts, pts + duration),
                }
            }
        };
        let line = SubtitleLine {
            start_time_ms: start.min(end),
            end_time_ms: start.max(end),
            ..SubtitleLine::default()
        };
        subs.insert(insert_at, line);
        subs.set_current(Some(insert_at));
        subs.selection = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::cmd::grid::testing::ex;
    use crate::cmd::media::fixture::Machine;
    use crate::cmd::testing::setup;
    use crate::document::{SubsNamespace, SubtitleLine};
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

    fn timed(core: &mut Core, spans: &[(i64, i64)]) {
        subs(core).set_lines(
            spans
                .iter()
                .map(|&(start_time_ms, end_time_ms)| SubtitleLine {
                    start_time_ms,
                    end_time_ms,
                    ..SubtitleLine::default()
                }),
        );
    }

    // test_video.py, without video: the raw pts

    #[test]
    fn split_sub_at_a_pts_splits_every_line_spanning_it() {
        let (mut core, registry) = setup(0);
        timed(&mut core, &[(0, 100), (0, 100)]);
        let ids: Vec<_> = subs(&mut core).iter().map(|line| line.id).collect();
        ex(&mut core, &registry, "split_sub --pts 60");
        assert_eq!(times(&mut core), [(0, 60), (60, 100), (0, 60), (60, 100)]);
        assert_eq!(subs(&mut core).current_sub(), Some(3));
        // the second halves are new lines
        let after: Vec<_> = subs(&mut core).iter().map(|line| line.id).collect();
        assert_eq!((after[0], after[2]), (ids[0], ids[1]));
        assert!(!ids.contains(&after[1]) && !ids.contains(&after[3]));

        timed(&mut core, &[(200, 300)]);
        ex(&mut core, &registry, "split_sub --pts 60");
        assert_eq!(times(&mut core), [(200, 300)]);
        ex(&mut core, &registry, "split_sub");
        assert_eq!(times(&mut core), [(200, 300)]);
    }

    #[test]
    fn new_sub_at_pts_with_an_anchor_always_creates_a_line() {
        // (by_end, pts, index, start, end): the anchor spans 1000..2000
        let cases = [
            (false, 500, 0, 500, 3500),
            (false, 1500, 0, 1500, 4500),
            (false, 2500, 1, 2500, 5500),
            (true, 500, 0, -2500, 500),
            (true, 1500, 0, 1500, 4500),
            (true, 2500, 1, 2000, 2500),
        ];
        for (by_end, pts, index, start, end) in cases {
            let (mut core, registry) = setup(0);
            timed(&mut core, &[(1000, 2000)]);
            subs(&mut core).set_current(Some(0));
            let flag = if by_end { " --by-end" } else { "" };
            ex(
                &mut core,
                &registry,
                &format!("new_sub_at_pts {pts} --anchor{flag}"),
            );
            assert_eq!(subs(&mut core).count(), 2);
            assert_eq!(times(&mut core)[index], (start, end), "{by_end} {pts}");
            assert_eq!(subs(&mut core).current_sub(), Some(index));
            assert!(subs(&mut core).selection.is_none());
        }
    }

    #[test]
    fn new_sub_at_pts_without_an_anchor_always_creates_a_line() {
        for (by_end, start, end) in [(false, 500, 3500), (true, 0, 500)] {
            let (mut core, registry) = setup(0);
            let flag = if by_end { " --by-end" } else { "" };
            ex(
                &mut core,
                &registry,
                &format!("new_sub_at_pts 500 --anchor{flag}"),
            );
            assert_eq!(times(&mut core), [(start, end)], "{by_end}");
            assert_eq!(subs(&mut core).current_sub(), Some(0));
        }
    }

    #[test]
    fn split_sub_without_a_pts_splits_the_current_line_at_the_playhead() {
        let mut m = Machine::new(0);
        timed(&mut m.core, &[(0, 1000), (1000, 3000)]);
        subs(&mut m.core).set_current(Some(1));
        assert!(m.core.editor.services.media.seek(500, true));
        m.ex("split_sub");
        assert_eq!(m.flash(), "PTS not inside current subtitle");
        assert!(m.core.editor.services.media.seek(2000, true));
        m.ex("split_sub");
        assert_eq!(times(&mut m.core), [(0, 1000), (1000, 2000), (2000, 3000)]);
        assert_eq!(subs(&mut m.core).current_sub(), Some(2));
    }

    #[test]
    fn new_sub_at_pts_without_a_pts_inserts_at_the_playhead() {
        let mut m = Machine::new(0);
        timed(&mut m.core, &[(0, 1000), (5000, 6000)]);
        assert!(m.core.editor.services.media.seek(4000, true));
        m.ex("new_sub_at_pts");
        // ends by the next line's start
        assert_eq!(times(&mut m.core), [(0, 1000), (4000, 5000), (5000, 6000)]);
        assert_eq!(subs(&mut m.core).current_sub(), Some(1));
    }
}
