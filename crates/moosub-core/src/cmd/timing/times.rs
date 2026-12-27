//! Port of `bubblesub2/commands/timing_ex_commands.py`'s `:seek T`, which
//! seeks to `T` ([`crate::timeparse`]'s syntax, frames too) and makes the
//! line there current, without the playhead following it back.
//!
//! `:shift`, `:stretch`, `:start`, `:end_time` and `:dur` are Lua, the
//! repo's `commands/timing.lua`.

use crate::cmd::ArgError;
use crate::cmd::util::failed;
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry};
use crate::document::SubsNamespace;
use crate::timeparse::{NoFrameTimesError, TimeArg, format_time, parse_time_arg};

/// Adds this module's commands to `registry`.
pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<Seek>()?;
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::SubtitleLine;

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
