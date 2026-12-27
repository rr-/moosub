//! Timing commands: ports of `bubblesub2/commands/karaoke_commands.py`
//! ([`karaoke`]), `timing_ex_commands.py` ([`times`]) and
//! `fade_commands.py` ([`fade`]).
//!
//! Differences from Python: each command reads the playhead and the frame
//! times from [`Media`], a view of a snapshot of the editor's media services (the
//! video the backend has open, if any); with none they act as Python's do
//! with no video (`No karaoke boundary picked`, times in frames fail).
//! The seeks, plays and previews are left out. Each command's logic takes
//! a [`Media`], so the tests run it against a fake one.
//!
//! Not ported yet: `sel_play`, `:seek` and `karaoke_play_boundary`
//! (playback); `merge_next`
//! (`timing_selection_commands.py`, waits for the grid's `sub_merge` and
//! the time selection); and all of `merged_commands.py`, whose commands
//! need the clipboard, the field editor or the grid's operators.

mod fade;
mod karaoke;
mod times;

use crate::cmd::{CommandError, Registry};
use crate::media::host::MediaSnapshot;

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

impl MediaSnapshot {
    /// The borrowed view the commands' helpers take.
    fn view(&self) -> Media<'_> {
        Media {
            pts_ms: self.pts_ms,
            frame_times: &self.frame_times,
        }
    }
}

impl Media<'_> {
    /// No video open.
    #[cfg(test)]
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
    use crate::cmd::media::fixture::Machine;
    use crate::cmd::testing::{ex, setup};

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

    /// A document with a video loaded from the fake backend, whose frames
    /// show every 250 ms, and `lines` lines of 5 s a line starting at 0.
    fn with_video(lines: usize) -> Machine {
        let mut m = Machine::new(lines);
        let subs = &mut m.core.documents.active_mut().unwrap().document.subs;
        for index in 0..lines {
            let line = subs.line_mut(index);
            line.start_time_ms = i64::try_from(index).unwrap() * 5000;
            line.end_time_ms = line.start_time_ms + 5000;
        }
        m
    }

    fn times_of(m: &Machine) -> Vec<(i64, i64)> {
        let subs = &m.core.documents.active().unwrap().document.subs;
        subs.iter()
            .map(|line| (line.start_time_ms, line.end_time_ms))
            .collect()
    }

    #[test]
    fn frame_arguments_use_the_loaded_video() {
        let mut m = with_video(2);
        m.ex("shift +2f");
        assert_eq!(times_of(&m), [(500, 5500), (5000, 10000)], "{}", m.flash());
        m.ex("start 8f");
        assert_eq!(times_of(&m)[0], (2000, 5500), "{}", m.flash());
    }

    #[test]
    fn frame_arguments_say_no_video_without_one() {
        let (mut core, registry) = setup(1);
        ex(&mut core, &registry, "shift +2f");
        assert!(core.editor.flash.as_deref().unwrap().contains("video"));
    }

    #[test]
    fn the_media_services_survive_a_command() {
        let mut m = with_video(1);
        assert!(m.core.editor.services.media.seek(1000, true));
        m.ex("shift +1f");
        assert_eq!(m.core.editor.services.media.position_ms(), Some(1000));
        assert!(!m.core.editor.services.media.frame_times().is_empty());
    }

    #[test]
    fn a_snapshot_holds_the_playhead_and_shares_the_frame_times() {
        let mut m = with_video(1);
        assert!(m.core.editor.services.media.seek(1000, true));
        let snapshot = m.core.editor.services.media.snapshot();
        assert_eq!(snapshot.pts_ms, Some(1000));
        assert_eq!(snapshot.view().next_frame_ms(1), Some(250));
        assert_eq!(
            &*snapshot.frame_times,
            m.core.editor.services.media.frame_times()
        );
    }

    #[test]
    fn splitting_at_the_playhead_reads_the_players_position() {
        let mut m = with_video(1);
        let line = m
            .core
            .documents
            .active_mut()
            .unwrap()
            .document
            .subs
            .line_mut(0);
        line.text = r"{\k100}ab".to_owned();
        line.end_time_ms = 1000;
        m.ex("karaoke_split_syllable");
        assert!(m.flash().contains("playhead"), "{}", m.flash());
        assert!(m.core.editor.services.media.seek(500, true));
        m.ex("karaoke_split_syllable");
        let text = &m
            .core
            .documents
            .active()
            .unwrap()
            .document
            .subs
            .line(0)
            .text;
        assert_ne!(text, r"{\k100}ab", "{}", m.flash());
    }
}
