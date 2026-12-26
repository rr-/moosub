//! What more than one command module needs.

use crate::document::SubsNamespace;

/// Which end of a line's timing a command moves.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "for the grid and timing commands, not ported yet")
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Edge {
    Start,
    End,
}

/// Moves line `index`'s `edge` to `target_ms`: port of `grid_commands.py`'s
/// `set_boundary`, for the grid's and the timing commands. With
/// `autoglue` (the `timing_autoglue` setting) the previous line's end (or
/// the next line's start) goes along when it was on the same frame,
/// unless that would turn the neighbour inside out.
///
/// Differences from Python: there is no video in the core yet, so "the
/// same frame" is the same millisecond, as Python has it without video.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "for the grid and timing commands, not ported yet")
)]
pub(crate) fn set_boundary(
    subs: &mut SubsNamespace,
    index: usize,
    edge: Edge,
    target_ms: i64,
    autoglue: bool,
) {
    let line = subs.line(index);
    let old_ms = match edge {
        Edge::Start => line.start_time_ms,
        Edge::End => line.end_time_ms,
    };
    let neighbour = match edge {
        Edge::Start => index.checked_sub(1),
        Edge::End => Some(index + 1).filter(|&next| next < subs.count()),
    };
    if autoglue && let Some(neighbour) = neighbour {
        let other = subs.line(neighbour);
        match edge {
            Edge::Start if other.end_time_ms == old_ms && target_ms >= other.start_time_ms => {
                subs.line_mut(neighbour).end_time_ms = target_ms;
            }
            Edge::End if other.start_time_ms == old_ms && target_ms <= other.end_time_ms => {
                subs.line_mut(neighbour).start_time_ms = target_ms;
            }
            Edge::Start | Edge::End => {}
        }
    }
    let line = subs.line_mut(index);
    match edge {
        Edge::Start => line.start_time_ms = target_ms,
        Edge::End => line.end_time_ms = target_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::SubtitleLine;

    fn glued() -> SubsNamespace {
        let line = |start_time_ms, end_time_ms| SubtitleLine {
            start_time_ms,
            end_time_ms,
            ..SubtitleLine::default()
        };
        SubsNamespace::new(vec![line(0, 1000), line(1000, 2000), line(2500, 3000)])
    }

    fn times(subs: &SubsNamespace) -> Vec<(i64, i64)> {
        subs.iter()
            .map(|line| (line.start_time_ms, line.end_time_ms))
            .collect()
    }

    #[test]
    fn a_boundary_takes_a_glued_neighbour_along() {
        // (edge, target, autoglue, expected)
        let cases = [
            (
                Edge::Start,
                900,
                true,
                [(0, 900), (900, 2000), (2500, 3000)],
            ),
            (
                Edge::Start,
                900,
                false,
                [(0, 1000), (900, 2000), (2500, 3000)],
            ),
            // the neighbour would end before it starts: left alone
            (
                Edge::Start,
                -10,
                true,
                [(0, 1000), (-10, 2000), (2500, 3000)],
            ),
            // not glued: the next line starts later
            (
                Edge::End,
                2200,
                true,
                [(0, 1000), (1000, 2200), (2500, 3000)],
            ),
        ];
        for (edge, target, autoglue, expected) in cases {
            let mut subs = glued();
            set_boundary(&mut subs, 1, edge, target, autoglue);
            assert_eq!(times(&subs), expected, "{edge:?} {target} {autoglue}");
        }
        let mut subs = glued();
        set_boundary(&mut subs, 0, Edge::End, 1100, true);
        assert_eq!(times(&subs), [(0, 1100), (1100, 2000), (2500, 3000)]);
    }
}
