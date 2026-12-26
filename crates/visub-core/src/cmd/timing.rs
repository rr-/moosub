//! Timing commands: ports of `bubblesub2/commands/karaoke_commands.py`
//! ([`karaoke`]), `timing_ex_commands.py` ([`times`]) and
//! `fade_commands.py` ([`fade`]).
//!
//! Differences from Python: the core has no video or playback yet, so
//! [`Media::NONE`] stands in for them: no playhead and no frame times.
//! Commands that read the playhead act as Python's do with no video
//! (`No karaoke boundary picked`), times in frames fail as they do without
//! one, and the seeks, plays and previews are left out. Each command's
//! logic takes a [`Media`], so the tests run it against a fake one.
//!
//! Not ported yet: `sel_play`, `:seek`, `karaoke_play_boundary` and
//! `karaoke_play_syllable` (playback); `merge_next`
//! (`timing_selection_commands.py`, waits for the grid's `sub_merge` and
//! the time selection); and all of `merged_commands.py`, whose commands
//! need the clipboard, the field editor or the grid's operators.

mod fade;
mod karaoke;
mod times;

use crate::cmd::{CommandError, Registry};

/// Adds this module's commands to `registry`.
pub(crate) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    fade::register(registry)?;
    karaoke::register(registry)?;
    times::register(registry)
}

/// What the commands read from the video and playback.
#[derive(Debug, Clone, Copy)]
struct Media<'a> {
    /// The playhead.
    pts_ms: Option<i64>,
    /// When each frame shows, sorted.
    frame_times: &'a [i64],
}

impl Media<'_> {
    /// No video open: what every command gets until the core has one.
    const NONE: Media<'static> = Media {
        pts_ms: None,
        frame_times: &[],
    };

    /// The first frame at or after `ms`.
    fn next_frame_ms(&self, ms: i64) -> Option<i64> {
        let at = self.frame_times.partition_point(|&t| t < ms);
        self.frame_times.get(at).copied()
    }

    /// The last frame at or before `ms`.
    fn previous_frame_ms(&self, ms: i64) -> Option<i64> {
        let at = self.frame_times.partition_point(|&t| t <= ms);
        at.checked_sub(1).map(|at| self.frame_times[at])
    }
}

fn failed(message: impl Into<String>) -> CommandError {
    CommandError::Failed(message.into())
}

/// Python's `round(value)` of a float: ties to even.
#[expect(
    clippy::cast_possible_truncation,
    reason = "times in ms are far below 2^52"
)]
fn round_ms(value: f64) -> i64 {
    value.round_ties_even() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_step_to_the_nearest_frame_either_way() {
        let frames = [0, 40, 80];
        let media = Media {
            pts_ms: None,
            frame_times: &frames,
        };
        assert_eq!(media.next_frame_ms(41), Some(80));
        assert_eq!(media.next_frame_ms(40), Some(40));
        assert_eq!(media.next_frame_ms(81), None);
        assert_eq!(media.previous_frame_ms(79), Some(40));
        assert_eq!(media.previous_frame_ms(-1), None);
        assert_eq!(Media::NONE.next_frame_ms(0), None);
    }
}
