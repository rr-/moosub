//! What more than one command module needs.

use crate::cmd::{CommandError, CommandResult};
use crate::document::SubsNamespace;
use crate::editor::Editor;
use crate::media::host::{Media, MediaHost};

/// Which end of a line's timing a command moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Start,
    End,
}

/// Moves line `index`'s `edge` to `target_ms`: port of `grid_commands.py`'s
/// `set_boundary`, for the grid's and the timing commands. With
/// `autoglue` (the `timing_autoglue` setting) the previous line's end (or
/// the next line's start) goes along when it was on the same frame,
/// unless that would turn the neighbour inside out.
///
/// `frames` are the video's frame times (the editor's
/// `media.frame_times()`; empty with no video, where "the same frame"
/// is the same millisecond).
pub fn set_boundary(
    subs: &mut SubsNamespace,
    index: usize,
    edge: Edge,
    target_ms: i64,
    autoglue: bool,
    frames: &[i64],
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
            Edge::Start
                if same_frame(frames, other.end_time_ms, old_ms)
                    && target_ms >= other.start_time_ms =>
            {
                subs.line_mut(neighbour).end_time_ms = target_ms;
            }
            Edge::End
                if same_frame(frames, other.start_time_ms, old_ms)
                    && target_ms <= other.end_time_ms =>
            {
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

/// Whether two boundaries take effect on the same frame: the first frame
/// at or after each (the last one past the end), or the same millisecond.
fn same_frame(frames: &[i64], a_ms: i64, b_ms: i64) -> bool {
    if a_ms == b_ms {
        return true;
    }
    let next = |ms: i64| {
        let at = frames.partition_point(|&frame| frame < ms);
        frames.get(at).or(frames.last())
    };
    next(a_ms).is_some() && next(a_ms) == next(b_ms)
}

/// `ms` moved `delta` frames (later when positive), stopping at the first
/// or last frame; `ms` itself when `delta` is 0 or there are no frames.
/// Python's `_shift_by_frames` over `next_frame_ms`/`previous_frame_ms`:
/// a step with no frame that way lands on the last (first) frame, so from
/// past either end of the video it jumps onto it.
pub fn step_frames(frames: &[i64], ms: i64, delta: i64) -> i64 {
    let (Some(&first), Some(&last)) = (frames.first(), frames.last()) else {
        return ms;
    };
    // one search, then an index: a huge delta costs no more than one
    let steps = usize::try_from(delta.unsigned_abs()).unwrap_or(usize::MAX);
    match delta.signum() {
        1 => {
            let after = frames.partition_point(|&frame| frame <= ms);
            frames
                .get(after.saturating_add(steps - 1))
                .copied()
                .unwrap_or(last)
        }
        -1 => {
            let before = frames.partition_point(|&frame| frame < ms);
            before.checked_sub(steps).map_or(first, |at| frames[at])
        }
        _ => ms,
    }
}

/// The frame time in `frames` nearest `ms` (the earlier one on a tie);
/// `None` with no frames.
pub fn nearest_frame(frames: &[i64], ms: i64) -> Option<i64> {
    let at = frames.partition_point(|&frame| frame < ms);
    let after = frames.get(at).copied();
    let before = at.checked_sub(1).and_then(|at| frames.get(at)).copied();
    match (before, after) {
        (Some(before), Some(after)) if ms - before <= after - ms => Some(before),
        (_, Some(after)) => Some(after),
        (before, None) => before,
    }
}

/// A command's refusal, flashed as it is.
pub(crate) fn failed(message: impl Into<String>) -> CommandError {
    CommandError::Failed(message.into())
}

/// Why `media` has no video to play: Python's
/// `video.error or "No active video"`.
pub fn no_video(media: &Media) -> CommandError {
    failed(
        media
            .host()
            .and_then(MediaHost::video_error)
            .unwrap_or("No active video"),
    )
}

/// The marks the keyframe and scene change commands go between: the
/// video's keyframes when `SCENE` is false, else the scene cuts the video
/// band found so far. Sorted; `Err` says why there are none.
pub fn marks<const SCENE: bool>(media: &Media) -> Result<&[i64], CommandError> {
    let marks = if SCENE {
        media.scene_cuts()
    } else {
        media.keyframes()
    };
    if !marks.is_empty() {
        return Ok(marks);
    }
    Err(if SCENE {
        failed("No scene changes (yet)")
    } else {
        failed(
            media
                .host()
                .and_then(MediaHost::video_error)
                .unwrap_or("No keyframes"),
        )
    })
}

/// Plays `start_ms..end_ms` (on from `start_ms` with no end), clearing the
/// flash, or says why there is no video. With `restore_ms`, the playhead
/// goes back there once the range has played.
pub(crate) fn play_range(
    editor: &mut Editor,
    start_ms: i64,
    end_ms: Option<i64>,
    restore_ms: Option<i64>,
) -> CommandResult {
    let media = &mut editor.services.media;
    let (playback, target) = media.playback_with_target();
    if !playback.play_range(target, start_ms, end_ms, restore_ms) {
        return Err(no_video(media));
    }
    editor.clear_flash();
    Ok(())
}

/// Auditions the half second either side of `boundary_ms` when the
/// `timing_preview` setting is on, then puts the playhead back: port of
/// `grid_commands.py`'s `preview_around`. Not while playing (spotting on
/// the fly), unless what plays is an earlier preview, whose way back is
/// kept, so a burst of nudges returns to where the first one started.
pub fn preview_around(editor: &mut Editor, boundary_ms: i64) {
    if !editor.settings.timing_preview {
        return;
    }
    let media = &mut editor.services.media;
    let restore_ms = match media.playback.restore_ms() {
        Some(ms) => Some(ms),
        None if media.playback.paused() => media.position_ms(),
        None => return,
    };
    let (playback, target) = media.playback_with_target();
    playback.play_range(
        target,
        (boundary_ms - 500).max(0),
        Some(boundary_ms + 500),
        restore_ms,
    );
}

/// [`preview_around`] the current line's `edge`: Python's
/// `_maybe_preview_boundary`.
pub(crate) fn preview_edge(editor: &mut Editor, subs: &SubsNamespace, edge: Edge) {
    let Some(line) = subs.current_sub().and_then(|index| subs.get(index)) else {
        return;
    };
    let boundary_ms = match edge {
        Edge::Start => line.start_time_ms,
        Edge::End => line.end_time_ms,
    };
    preview_around(editor, boundary_ms);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::SubtitleLine;

    #[test]
    fn nearest_frame_takes_the_earlier_on_a_tie() {
        let frames = [0, 40, 80];
        let cases = [(-5, 0), (19, 0), (20, 0), (21, 40), (79, 80), (500, 80)];
        for (ms, expected) in cases {
            assert_eq!(nearest_frame(&frames, ms), Some(expected), "{ms}");
        }
        assert_eq!(nearest_frame(&[], 5), None);
    }

    #[test]
    fn stepping_by_frames_stops_at_the_ends() {
        let frames = [0, 40, 80, 120];
        let cases = [
            (50, 0, 50),
            (40, 1, 80),
            (50, 1, 80),
            (50, -1, 40),
            (40, -1, 0),
            (40, 9, 120),
            (40, -9, 0),
            (-5, -1, 0),
            (-5, 2, 40),
            (200, 1, 120),
            (200, -1, 120),
            (40, i64::MAX, 120),
            (40, i64::MIN, 0),
            (200, -3, 40),
        ];
        for (ms, delta, expected) in cases {
            assert_eq!(step_frames(&frames, ms, delta), expected, "{ms} {delta}");
        }
        assert_eq!(step_frames(&[], 7, 3), 7);
    }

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
            set_boundary(&mut subs, 1, edge, target, autoglue, &[]);
            assert_eq!(times(&subs), expected, "{edge:?} {target} {autoglue}");
        }
        let mut subs = glued();
        set_boundary(&mut subs, 0, Edge::End, 1100, true, &[]);
        assert_eq!(times(&subs), [(0, 1100), (1100, 2000), (2500, 3000)]);
    }

    #[test]
    fn a_neighbour_on_the_same_frame_goes_along() {
        // frames every 100 ms: 990 and 1000 are both shown by the 1000 frame
        let frames: Vec<i64> = (0..40).map(|frame| frame * 100).collect();
        let mut subs = glued();
        subs.line_mut(0).end_time_ms = 990;
        set_boundary(&mut subs, 1, Edge::Start, 900, true, &frames);
        assert_eq!(times(&subs)[..2], [(0, 900), (900, 2000)]);
        // a frame apart: left alone
        let mut subs = glued();
        subs.line_mut(0).end_time_ms = 890;
        set_boundary(&mut subs, 1, Edge::Start, 900, true, &frames);
        assert_eq!(times(&subs)[..2], [(0, 890), (900, 2000)]);
    }

    #[test]
    fn the_frame_after_the_last_is_the_last() {
        let frames = [0, 100, 200];
        assert!(same_frame(&frames, 250, 900), "both past the end");
        assert!(!same_frame(&frames, 50, 250));
        assert!(!same_frame(&[], 50, 60), "no video, no frames");
    }
}
