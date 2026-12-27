//! Port of `bubblesub2/commands/timing_ex_commands.py`: timing ex
//! commands that take times (frames too) in [`crate::timeparse`]'s
//! syntax. All act on the selection, an ex range or the current line, and
//! are one undo step each:
//!
//! - `:shift T` moves every line's start and end by the relative time `T`.
//! - `:stretch T1 T2` rescales the range linearly onto `T1`..`T2`; a
//!   relative `T1`/`T2` moves the range's first start/last end
//!   (`:stretch -1f +4f`).
//! - `:start T`, `:end_time T`, `:dur T` set the start, end or duration
//!   (`:end_time` is reached as `:end` too, by prefix).
//!
//! - `:seek T` seeks to `T` and makes the line there current, without
//!   the playhead following it back.
//!
//! Differences from Python: a word starting with `-` is a time, not an option, with no
//! `--` needed, since these commands take no options.

use crate::cmd::ArgError;
use crate::cmd::timing::{Media, round_ms};
use crate::cmd::util::failed;
use crate::cmd::util::{Edge, set_boundary};
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, Handler, ParseArgs, Registry, Spec};
use crate::document::SubsNamespace;
use crate::editor::Editor;
use crate::timeparse::{NoFrameTimesError, TimeArg, format_time, parse_time_arg};

/// Adds this module's commands to `registry`.
pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    let set = |name, which, description| {
        (
            Spec::new(name).takes_range().describe(description),
            Handler::edit(SetTime(which)),
        )
    };
    registry.add::<Shift>()?;
    registry.add::<Stretch>()?;
    registry.add::<Seek>()?;
    registry.register_all([
        set(
            "start",
            Which::Start,
            "set the lines' start time, absolute or relative (:start +100ms)",
        ),
        set(
            "end_time",
            Which::End,
            "set the lines' end time, absolute or relative (:end +100ms)",
        ),
        set(
            "dur",
            Which::Duration,
            "set the lines' duration, moving the end (:dur 2.5s)",
        ),
    ])
}

/// Parses exactly `N` times.
fn times<const N: usize>(argv: Argv<'_>) -> Result<[TimeArg; N], ArgError> {
    if argv.len() != N {
        return Err(ArgError::Invalid(format!(
            "expected {N} time(s), got {}",
            argv.len()
        )));
    }
    let mut parsed = [TimeArg::new(0, false); N];
    for (slot, word) in parsed.iter_mut().zip(argv.iter()) {
        *slot = parse_time_arg(word).map_err(|error| ArgError::Invalid(error.to_string()))?;
    }
    Ok(parsed)
}

/// `name: times in frames need a video`.
fn no_frames(name: &str) -> impl Fn(NoFrameTimesError) -> CommandError + '_ {
    move |error| failed(format!("{name}: {error}"))
}

#[derive(Default)]
struct Seek;

command!(
    Seek,
    AsEdit,
    "seek",
    "seek to a time and select the line there (:seek 1:02.5)"
);

impl ParseArgs for Seek {
    type Args<'a> = TimeArg;

    fn parse(&self, argv: Argv<'_>) -> Result<TimeArg, ArgError> {
        times::<1>(argv).map(|[time]| time)
    }
}

impl Edit for Seek {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, time: TimeArg) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let snapshot = editor.services.media.snapshot();
        let media = snapshot.view();
        let target = time
            .resolve(media.pts_ms.unwrap_or(0), media.frame_times)
            .map_err(no_frames("seek"))?;
        if let Some(subs) = document.map(|document| &mut document.subs)
            && let Some(index) = line_at(subs, target)
            && subs.current_sub() != Some(index)
        {
            // the line change is not a reason to seek back to its start
            editor.services.media.skip_next_follow();
            subs.set_current(Some(index));
        }
        editor.services.media.seek(target, false);
        editor.flash(format!("at {}", format_time(target)));
        Ok(())
    }
}

/// The first line showing at `ms`, else the earliest one starting after.
fn line_at(subs: &SubsNamespace, ms: i64) -> Option<usize> {
    let lines = subs.lines();
    lines
        .iter()
        .position(|line| line.start_time_ms <= ms && ms < line.end_time_ms)
        .or_else(|| {
            lines
                .iter()
                .enumerate()
                .filter(|(_, line)| line.start_time_ms >= ms)
                .min_by_key(|&(index, line)| (line.start_time_ms, index))
                .map(|(index, _)| index)
        })
}

#[derive(Default)]
struct Shift;

command!(
    Shift,
    AsEdit,
    "shift",
    "move the lines' start and end together (:shift +300ms)",
    takes_range
);

impl ParseArgs for Shift {
    type Args<'a> = TimeArg;

    fn parse(&self, argv: Argv<'_>) -> Result<TimeArg, ArgError> {
        times::<1>(argv).map(|[delta]| delta)
    }
}

impl Edit for Shift {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, delta: TimeArg) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let document = document.ok_or(CommandError::NoDocument)?;
        let snapshot = editor.services.media.snapshot();
        shift(&mut document.subs, editor, delta, snapshot.view())
    }
}

fn shift(
    subs: &mut SubsNamespace,
    editor: &mut Editor,
    delta: TimeArg,
    media: Media<'_>,
) -> CommandResult {
    let Some((first, last)) = subs.effective_range() else {
        return Ok(());
    };
    if !delta.relative {
        return Err(failed("shift needs a signed time, e.g. +300ms"));
    }
    if delta.frames.is_none() && (first..=last).any(|i| subs.line(i).start_time_ms + delta.ms < 0) {
        return Err(failed("shift would move a line before 0:00"));
    }
    let resolve = |ms| delta.resolve(ms, media.frame_times);
    let moved = (first..=last)
        .map(|i| {
            let line = subs.line(i);
            Ok((resolve(line.start_time_ms)?, resolve(line.end_time_ms)?))
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(no_frames("shift"))?;
    for (index, (start, end)) in (first..).zip(moved) {
        let line = subs.line_mut(index);
        line.start_time_ms = start;
        line.end_time_ms = end;
    }
    let amount = match delta.frames {
        Some(frames) => format!("{frames} frames"),
        None => format!("{} ms", delta.ms),
    };
    editor.flash(format!("shifted {} lines by {amount}", last - first + 1));
    Ok(())
}

#[derive(Default)]
struct Stretch;

command!(
    Stretch,
    AsEdit,
    "stretch",
    "rescale the lines' times so they span T1 to T2; relative edges move \
     the first start and last end (:stretch 1:00 2:00, :stretch -1f +4f)",
    takes_range
);

impl ParseArgs for Stretch {
    type Args<'a> = [TimeArg; 2];

    fn parse(&self, argv: Argv<'_>) -> Result<[TimeArg; 2], ArgError> {
        times::<2>(argv)
    }
}

impl Edit for Stretch {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, edges: [TimeArg; 2]) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let document = document.ok_or(CommandError::NoDocument)?;
        let snapshot = editor.services.media.snapshot();
        stretch(&mut document.subs, editor, edges, snapshot.view())
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "Python's float scale; times in ms are far below 2^52"
)]
fn stretch(
    subs: &mut SubsNamespace,
    editor: &mut Editor,
    [first_arg, last_arg]: [TimeArg; 2],
    media: Media<'_>,
) -> CommandResult {
    let Some((first, last)) = subs.effective_range() else {
        return Ok(());
    };
    let lines = || (first..=last).map(|i| subs.line(i));
    let old_first = lines().map(|line| line.start_time_ms).min().unwrap_or(0);
    let old_last = lines().map(|line| line.end_time_ms).max().unwrap_or(0);
    let resolve = |arg: TimeArg, ms| arg.resolve(ms, media.frame_times);
    let new_first = resolve(first_arg, old_first).map_err(no_frames("stretch"))?;
    let new_last = resolve(last_arg, old_last).map_err(no_frames("stretch"))?;
    if new_last <= new_first {
        return Err(failed("stretch: the end must be after the start"));
    }
    if old_last <= old_first {
        return Err(failed("stretch: the lines span no time"));
    }
    let scale = (new_last - new_first) as f64 / (old_last - old_first) as f64;
    let scaled = |ms: i64| round_ms(new_first as f64 + (ms - old_first) as f64 * scale);
    for index in first..=last {
        let line = subs.line_mut(index);
        line.start_time_ms = scaled(line.start_time_ms);
        line.end_time_ms = scaled(line.end_time_ms);
    }
    editor.flash(format!(
        "stretched {} lines to {} - {}",
        last - first + 1,
        format_time(new_first),
        format_time(new_last)
    ));
    Ok(())
}

/// Which time `:start`, `:end_time` and `:dur` set.
#[derive(Debug, Clone, Copy)]
enum Which {
    Start,
    End,
    Duration,
}

impl Which {
    const fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::End => "end_time",
            Self::Duration => "dur",
        }
    }

    /// A line's new start and end.
    fn new_times(
        self,
        (start, end): (i64, i64),
        arg: TimeArg,
        frame_times: &[i64],
    ) -> Result<(i64, i64), NoFrameTimesError> {
        Ok(match self {
            Self::Start => (arg.resolve(start, frame_times)?, end),
            Self::End => (start, arg.resolve(end, frame_times)?),
            // `+2f` moves the end by frames, `12f` makes it 12 frames long
            Self::Duration => match arg.frames {
                Some(frames) => {
                    let from = if arg.relative { end } else { start };
                    let by = TimeArg::in_frames(frames, true);
                    (start, by.resolve(from, frame_times)?)
                }
                // a relative duration is not clamped: below 0 is rejected
                None if arg.relative => (start, end + arg.ms),
                None => (start, start + arg.ms),
            },
        })
    }
}

struct SetTime(Which);

impl ParseArgs for SetTime {
    type Args<'a> = TimeArg;

    fn parse(&self, argv: Argv<'_>) -> Result<TimeArg, ArgError> {
        times::<1>(argv).map(|[time]| time)
    }
}

impl Edit for SetTime {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, time: TimeArg) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let document = document.ok_or(CommandError::NoDocument)?;
        let snapshot = editor.services.media.snapshot();
        set_time(&mut document.subs, editor, self.0, time, snapshot.view())
    }
}

fn set_time(
    subs: &mut SubsNamespace,
    editor: &mut Editor,
    which: Which,
    time: TimeArg,
    media: Media<'_>,
) -> CommandResult {
    let Some((first, last)) = subs.effective_range() else {
        return Ok(());
    };
    let name = which.name();
    let mut plan = Vec::with_capacity(last - first + 1);
    for index in first..=last {
        let line = subs.line(index);
        let (start, end) = which
            .new_times(
                (line.start_time_ms, line.end_time_ms),
                time,
                media.frame_times,
            )
            .map_err(no_frames(name))?;
        if start < 0 || end < start {
            return Err(failed(format!(
                "{name}: line {} would end before it starts",
                index + 1
            )));
        }
        plan.push((start, end));
    }
    let autoglue = editor.autoglue();
    let frames = media.frame_times;
    for (index, (start, end)) in (first..).zip(plan) {
        if start != subs.line(index).start_time_ms {
            set_boundary(subs, index, Edge::Start, start, autoglue, frames);
        }
        if end != subs.line(index).end_time_ms {
            set_boundary(subs, index, Edge::End, end, autoglue, frames);
        }
    }
    editor.flash(format!("{name} set on {} lines", last - first + 1));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::testing::{ex, setup};
    use crate::document::{Document, SubtitleLine};
    use crate::session::Core;

    /// Lines running 0-5000, 10000-15000 and 20000-25000 ms.
    fn machine() -> (Core, Registry) {
        let (mut core, registry) = setup(3);
        let subs = &mut core.documents.active_mut().unwrap().document.subs;
        for (index, start) in (0..3).zip((0..).step_by(10_000)) {
            let line = subs.line_mut(index);
            line.start_time_ms = start;
            line.end_time_ms = start + 5000;
        }
        (core, registry)
    }

    fn times_of(subs: &SubsNamespace) -> Vec<(i64, i64)> {
        subs.iter()
            .map(|line| (line.start_time_ms, line.end_time_ms))
            .collect()
    }

    fn times(core: &Core) -> Vec<(i64, i64)> {
        times_of(&core.documents.active().unwrap().document.subs)
    }

    const BEFORE: [(i64, i64); 3] = [(0, 5000), (10000, 15000), (20000, 25000)];

    #[test]
    fn commands_set_the_times() {
        let cases: [(&str, [(i64, i64); 3]); 10] = [
            (
                "shift +300ms",
                [(300, 5300), (10000, 15000), (20000, 25000)],
            ),
            ("%shift -1s", BEFORE),
            (
                "2,3shift +1:00",
                [(0, 5000), (70000, 75000), (80000, 85000)],
            ),
            ("%shift +0.5", [(500, 5500), (10500, 15500), (20500, 25500)]),
            ("start 1", [(1000, 5000), (10000, 15000), (20000, 25000)]),
            (
                "%start +100ms",
                [(100, 5000), (10100, 15000), (20100, 25000)],
            ),
            ("%end_time -1s", [(0, 4000), (10000, 14000), (20000, 24000)]),
            ("end -1s", [(0, 4000), (10000, 15000), (20000, 25000)]),
            ("dur 2.5s", [(0, 2500), (10000, 15000), (20000, 25000)]),
            ("%dur +1s", [(0, 6000), (10000, 16000), (20000, 26000)]),
        ];
        for (command, expected) in cases {
            let (mut core, registry) = machine();
            ex(&mut core, &registry, command);
            assert_eq!(times(&core), expected, "{command}");
        }
    }

    #[test]
    fn bad_times_change_nothing_and_say_why() {
        let cases = [
            ("shift 3", "shift needs a signed time, e.g. +300ms"),
            ("%shift -1s", "shift would move a line before 0:00"),
            ("%stretch 10 5", "stretch: the end must be after the start"),
            ("start 6", "start: line 1 would end before it starts"),
            ("%end_time 5", "end_time: line 2 would end before it starts"),
            ("dur -6s", "dur: line 1 would end before it starts"),
            ("%stretch -1f +4f", "stretch: times in frames need a video"),
            ("shift +1f", "shift: times in frames need a video"),
        ];
        for (command, message) in cases {
            let (mut core, registry) = machine();
            ex(&mut core, &registry, command);
            assert_eq!(times(&core), BEFORE, "{command}");
            assert_eq!(core.editor.flash.as_deref(), Some(message), "{command}");
        }
        let (mut core, registry) = machine();
        ex(&mut core, &registry, "start x");
        assert_eq!(times(&core), BEFORE);
        assert!(core.editor.flash.as_deref().unwrap().starts_with("start: "));
    }

    #[test]
    fn stretch_rescales_the_range() {
        let (mut core, registry) = machine();
        ex(&mut core, &registry, "%stretch 0 50");
        assert_eq!(times(&core), [(0, 10000), (20000, 30000), (40000, 50000)]);
        let message = format!(
            "stretched 3 lines to {} - {}",
            format_time(0),
            format_time(50_000)
        );
        assert_eq!(core.editor.flash, Some(message));
        let (mut core, registry) = machine();
        ex(&mut core, &registry, "2,2stretch 1:00 1:02.5");
        assert_eq!(times(&core)[1], (60000, 62500));
    }

    #[test]
    fn one_undo_step_per_command() {
        let (mut core, registry) = machine();
        ex(&mut core, &registry, "%shift +1s");
        ex(&mut core, &registry, "undo");
        assert_eq!(times(&core), BEFORE);
    }

    /// A document like `machine`'s, for the logic with fake frames.
    fn subs_and_editor() -> (Document, Editor) {
        let mut document = Document::new();
        document.subs = SubsNamespace::new(
            BEFORE
                .iter()
                .map(|&(start_time_ms, end_time_ms)| SubtitleLine {
                    start_time_ms,
                    end_time_ms,
                    ..SubtitleLine::default()
                })
                .collect(),
        );
        (document, Editor::default())
    }

    /// Frames every 40 ms for a minute.
    fn frames() -> Vec<i64> {
        (0..60_000).step_by(40).collect()
    }

    fn arg(text: &str) -> TimeArg {
        parse_time_arg(text).unwrap()
    }

    #[test]
    fn stretch_by_frames_moves_the_edges_and_scales_the_rest() {
        let (mut document, mut editor) = subs_and_editor();
        let frames = frames();
        let media = Media {
            pts_ms: None,
            frame_times: &frames,
        };
        let subs = &mut document.subs;
        subs.selection = Some(crate::document::Selection::range(1, 2));
        stretch(subs, &mut editor, [arg("-1f"), arg("+4f")], media).unwrap();
        // 10000..25000 becomes 9960..25160: times scale by 15200/15000
        assert_eq!(times_of(subs), [(0, 5000), (9960, 15027), (20093, 25160)]);
    }

    #[test]
    fn frame_units() {
        let frames = frames();
        let media = Media {
            pts_ms: None,
            frame_times: &frames,
        };
        let cases: [(Option<Which>, &str, (i64, i64)); 4] = [
            (None, "+2f", (80, 5080)),
            (Some(Which::End), "+3f", (0, 5120)),
            (Some(Which::Start), "-0f", (0, 5000)),
            (Some(Which::Duration), "10f", (0, 400)),
        ];
        for (which, time, expected) in cases {
            let (mut document, mut editor) = subs_and_editor();
            let subs = &mut document.subs;
            match which {
                None => shift(subs, &mut editor, arg(time), media),
                Some(which) => set_time(subs, &mut editor, which, arg(time), media),
            }
            .unwrap();
            assert_eq!(times_of(subs)[0], expected, "{time}");
            assert_eq!(times_of(subs)[1..], BEFORE[1..], "{time}");
        }
    }

    #[test]
    fn seek_goes_to_the_time_and_the_line_there() {
        let mut m = crate::cmd::media::fixture::Machine::new(0);
        let subs = &mut m.core.documents.active_mut().unwrap().document.subs;
        subs.set_lines([(0, 1000), (2000, 3000), (5000, 6000)].map(
            |(start_time_ms, end_time_ms)| SubtitleLine {
                start_time_ms,
                end_time_ms,
                ..SubtitleLine::default()
            },
        ));
        subs.set_current(Some(0));
        // the first two move the line and so skip its follow; the last
        // does not
        let cases = [
            ("0:02.5", 2500, 1, true),
            ("0:04", 4000, 2, true),
            ("+1s", 5000, 2, false),
        ];
        for (time, ms, line, skip) in cases {
            m.ex(&format!("seek {time}"));
            let position = m.core.editor.services.media.position_ms();
            assert_eq!(position, Some(ms), "{time}");
            assert_eq!(m.flash(), format!("at {}", format_time(ms)), "{time}");
            let subs = &m.core.documents.active().unwrap().document.subs;
            assert_eq!(subs.current_sub(), Some(line), "{time}");
            let media = &mut m.core.editor.services.media;
            assert_eq!(media.take_follow_skip(), skip, "{time}");
        }
    }
}
