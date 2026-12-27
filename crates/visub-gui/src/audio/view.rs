//! The spectrogram's time axis, from `bubblesub2_qt/spectrogram.py`: where
//! the view sits and how it follows the line and the playhead, the
//! pixel/time maps, the ruler's ticks, the lines' overlays and their lanes,
//! and the band's frames. Pure maths, so the tests need no window.

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "pixel and millisecond maths: times stay far below 2^52 ms, widths below 2^23 px"
)]

use visub_core::media::spectrogram::BIN_DURATION_MS;

/// The span shown before the settings say otherwise.
pub(crate) const SPECTROGRAM_SPAN_MS: i64 = 12_000;
/// A wheel notch zooms by this factor.
pub(crate) const ZOOM_PER_NOTCH: f64 = 1.1;
/// While playing, a page turn leaves the playhead this far into the view.
pub(crate) const PAGE_LEAD: f64 = 0.1;

/// Where the view is, and what it follows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct View {
    pub(crate) start_ms: i64,
    pub(crate) end_ms: i64,
    pub(crate) span_ms: i64,
    pub(crate) scroll_offset_ms: i64,
    /// The view's middle, before it's kept off negative time. Scrolling
    /// and zooming move it from where it is; only a new document or a
    /// change to the current line (the follow key) re-aims it.
    pub(crate) center_ms: i64,
    follow_key: Option<FollowKey>,
}

/// What the view follows: the current line and its times, or with no
/// current line the playhead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FollowKey {
    Line {
        index: usize,
        start_ms: i64,
        end_ms: i64,
    },
    Playhead(i64),
}

/// What [`View::sync`] needs of the core.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Aim {
    pub(crate) span_ms: i64,
    pub(crate) scroll_offset_ms: i64,
    /// The current line's times, if any.
    pub(crate) current: Option<(usize, i64, i64)>,
    pub(crate) pts_ms: Option<i64>,
    pub(crate) old_pts_ms: Option<i64>,
    pub(crate) paused: bool,
    /// Another document or audio file: aim afresh.
    pub(crate) reset: bool,
}

impl Default for View {
    fn default() -> Self {
        Self {
            start_ms: 0,
            end_ms: SPECTROGRAM_SPAN_MS,
            span_ms: SPECTROGRAM_SPAN_MS,
            scroll_offset_ms: 0,
            center_ms: SPECTROGRAM_SPAN_MS / 2,
            follow_key: None,
        }
    }
}

impl View {
    /// Python's `sync_from_core`'s view half.
    pub(crate) fn sync(&mut self, aim: &Aim) {
        let offset_delta = aim.scroll_offset_ms - self.scroll_offset_ms;
        self.span_ms = aim.span_ms.max(1);
        self.scroll_offset_ms = aim.scroll_offset_ms;
        let old_view = (self.start_ms, self.end_ms);
        let follow_key = match aim.current {
            Some((index, start_ms, end_ms)) => FollowKey::Line {
                index,
                start_ms,
                end_ms,
            },
            None => FollowKey::Playhead(aim.pts_ms.unwrap_or(0)),
        };
        let follow_changed = self.follow_key != Some(follow_key);
        self.follow_key = Some(follow_key);
        let center = current_center_ms(aim);
        if aim.reset {
            self.center_ms = center + aim.scroll_offset_ms;
        } else if follow_changed {
            // another line, or its times changed: bring it back if it
            // left the middle of the view
            self.follow(center);
        } else {
            // a scroll or a mouse zoom: move from where the view is
            self.center_ms += offset_delta;
        }
        self.place();
        self.page_along(old_view, aim);
    }

    /// Centre on `target_ms` if it's outside the middle half of the view.
    fn follow(&mut self, target_ms: i64) {
        let margin = self.span_ms / 4;
        if !(self.start_ms + margin..=self.end_ms - margin).contains(&target_ms) {
            self.center_ms = target_ms;
        }
    }

    /// Follow the playhead when it leaves the view, but only if it was on
    /// it. While playing, the page turns with the playhead near the left
    /// edge; a paused seek centres it.
    fn page_along(&mut self, old_view: (i64, i64), aim: &Aim) {
        let (Some(pts), Some(old_pts)) = (aim.pts_ms, aim.old_pts_ms) else {
            return;
        };
        if pts == old_pts
            || !(old_view.0..old_view.1).contains(&old_pts)
            || (self.start_ms..self.end_ms).contains(&pts)
        {
            return;
        }
        let span = self.span_ms;
        self.center_ms = if aim.paused {
            pts
        } else {
            pts - round_i64(span as f64 * PAGE_LEAD) + span / 2
        };
        self.place();
    }

    /// Keep off negative time without banking the difference, so a scroll
    /// back right after hitting the start moves at once.
    fn place(&mut self) {
        let span = self.span_ms;
        self.center_ms = self.center_ms.max(span / 2);
        self.start_ms = self.center_ms - span / 2;
        self.end_ms = self.start_ms + span;
    }

    fn span(&self) -> f64 {
        (self.end_ms - self.start_ms).max(1) as f64
    }

    /// The x (from the left edge) of `ms` in a view `width` wide.
    pub(crate) fn x_for_ms(&self, ms: i64, width: f32) -> f32 {
        ((ms - self.start_ms) as f64 / self.span() * f64::from(width)).round() as f32
    }

    pub(crate) fn ms_for_x(&self, x: f32, width: f32) -> i64 {
        self.start_ms + round_i64(f64::from(x) / f64::from(width.max(1.0)) * self.span())
    }

    pub(crate) fn contains(&self, ms: i64) -> bool {
        (self.start_ms..=self.end_ms).contains(&ms)
    }

    /// The bins the view shows: the audio at time t is the file's at
    /// t - `delay_ms`.
    pub(crate) fn visible_bins(&self, delay_ms: i64) -> Option<(usize, usize)> {
        let bin = |ms: i64| usize::try_from(ms.max(0) / BIN_DURATION_MS).unwrap_or(0);
        let (first, last) = (
            bin(self.start_ms - delay_ms),
            bin(self.end_ms - 1 - delay_ms),
        );
        (first <= last).then_some((first, last))
    }

    /// The step (centiseconds) of `zoom_waveform` for `notches` of the
    /// wheel, a factor per notch so zooming out and back lands where it
    /// began.
    pub(crate) fn zoom_step_cs(&self, notches: f64) -> i64 {
        let step = round_i64(self.span_ms as f64 * (ZOOM_PER_NOTCH.powf(-notches) - 1.0) / 10.0);
        match step {
            0 if notches > 0.0 => -1,
            0 => 1,
            step => step,
        }
    }

    /// The scroll offset that keeps `mouse_ms` under the mouse after the
    /// span became `new_span`; `fraction` is where it was in the old view.
    pub(crate) fn zoom_offset(&self, mouse_ms: i64, fraction: f64, new_span: i64) -> i64 {
        let new_center = round_i64(mouse_ms as f64 - fraction * new_span as f64) + new_span / 2;
        self.scroll_offset_ms + new_center - self.center_ms
    }

    /// Where `ms` is in the view, 0 to 1.
    pub(crate) fn fraction(&self, ms: i64) -> f64 {
        (ms - self.start_ms) as f64 / self.span_ms.max(1) as f64
    }
}

fn current_center_ms(aim: &Aim) -> i64 {
    match aim.current {
        Some((_, start, end)) if aim.paused => i64::midpoint(start, end),
        _ => aim.pts_ms.unwrap_or(0),
    }
}

#[expect(clippy::cast_possible_truncation, reason = "times fit in i64")]
pub(crate) fn round_i64(value: f64) -> i64 {
    value.round_ties_even() as i64
}

/// The ruler's tick and label intervals for `span` ms over `width`
/// points.
pub(crate) fn ruler_intervals(span: i64, width: f32) -> (i64, i64) {
    let span = span.max(1);
    let mut small = if span <= 2000 { 100 } else { 1000 };
    while span as f64 / small as f64 * 4.0 > f64::from(width) && small < 60_000 {
        small *= if small < 10_000 { 10 } else { 6 };
    }
    let label = [1000, 2000, 5000, 10_000, 30_000, 60_000]
        .into_iter()
        .find(|&c| span as f64 / c as f64 <= 8.0)
        .unwrap_or(60_000);
    (small, label)
}

/// A tick's label: `mm:ss`, and tenths under a second's interval.
pub(crate) fn tick_label(tick_ms: i64, label_interval: i64, out: &mut String) {
    use std::fmt::Write as _;
    out.clear();
    let total_s = tick_ms / 1000;
    let _ = write!(out, "{:02}:{:02}", total_s / 60, total_s % 60);
    if label_interval < 1000 {
        let _ = write!(out, ".{}", (tick_ms % 1000) / 100);
    }
}

/// A line as the spectrogram and the snapshot strip show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Overlay {
    pub(crate) start_ms: i64,
    pub(crate) end_ms: i64,
    pub(crate) is_current: bool,
    pub(crate) is_selected: bool,
    pub(crate) text: String,
    pub(crate) number: usize,
    pub(crate) lane: usize,
}

/// A line's times and text, what the overlays come from.
pub(crate) struct LineIn<'a> {
    pub(crate) start_ms: i64,
    pub(crate) end_ms: i64,
    pub(crate) text: &'a str,
}

/// Lays `lines` out in lanes: each in the first lane free at its start.
/// Reuses `out`'s strings; `lane_ends` is scratch. Whether any line's
/// times, lane or text changed (not just which are current or selected).
pub(crate) fn build_overlays<'a>(
    lines: impl Iterator<Item = LineIn<'a>>,
    is_marked: impl Fn(usize) -> (bool, bool),
    lane_ends: &mut Vec<i64>,
    out: &mut Vec<Overlay>,
) -> bool {
    lane_ends.clear();
    let mut count = 0;
    let mut changed = false;
    for (index, line) in lines.enumerate() {
        let lane = lane_ends
            .iter()
            .position(|&end| line.start_ms >= end)
            .unwrap_or(lane_ends.len());
        if lane == lane_ends.len() {
            lane_ends.push(0);
        }
        lane_ends[lane] = line.end_ms;
        let (is_current, is_selected) = is_marked(index);
        if out.len() <= index {
            out.push(Overlay {
                start_ms: 0,
                end_ms: 0,
                is_current: false,
                is_selected: false,
                text: String::new(),
                number: 0,
                lane: 0,
            });
        }
        let overlay = &mut out[index];
        changed |=
            (overlay.start_ms, overlay.end_ms, overlay.lane) != (line.start_ms, line.end_ms, lane);
        overlay.start_ms = line.start_ms;
        overlay.end_ms = line.end_ms;
        overlay.is_current = is_current;
        overlay.is_selected = is_selected;
        overlay.number = index + 1;
        overlay.lane = lane;
        if !escaped_eq(&overlay.text, line.text) {
            changed = true;
            overlay.text.clear();
            for (n, part) in line.text.split('\n').enumerate() {
                if n > 0 {
                    overlay.text.push_str("\\N");
                }
                overlay.text.push_str(part);
            }
        }
        count = index + 1;
    }
    changed |= out.len() != count;
    out.truncate(count);
    changed
}

/// Whether `shown` is `text` with its newlines as `\N`.
fn escaped_eq(shown: &str, text: &str) -> bool {
    let mut rest = shown;
    for (n, part) in text.split('\n').enumerate() {
        if n > 0 {
            let Some(after) = rest.strip_prefix("\\N") else {
                return false;
            };
            rest = after;
        }
        let Some(after) = rest.strip_prefix(part) else {
            return false;
        };
        rest = after;
    }
    rest.is_empty()
}

/// The time selection with the dragged edge (`start` or not) at `pts`;
/// `base` is the selection, else the current line's span.
pub(crate) fn dragged_selection(base: Option<(i64, i64)>, start: bool, pts: i64) -> (i64, i64) {
    let (low, high) = base.unwrap_or((pts, pts));
    if start { (pts, high) } else { (low, pts) }
}

/// The frame time nearest `ms` among sorted `times`.
pub(crate) fn nearest_frame(times: &[i64], ms: i64) -> Option<i64> {
    let after = times.partition_point(|&t| t < ms);
    let before = after.checked_sub(1).map(|i| times[i]);
    match (before, times.get(after).copied()) {
        (Some(b), Some(a)) => Some(if ms - b <= a - ms { b } else { a }),
        (b, a) => b.or(a),
    }
}

/// The band's frame for each of `width` columns from `start_ms` to
/// `end_ms` (the last frame at or before each column's time).
pub(crate) fn band_frames(
    times: &[i64],
    n_frames: usize,
    start_ms: i64,
    end_ms: i64,
    width: usize,
    out: &mut Vec<usize>,
) {
    out.clear();
    if n_frames == 0 || width == 0 {
        return;
    }
    let step = (end_ms - start_ms) as f64 / width as f64;
    out.extend((0..width).map(|column| {
        let pts = start_ms as f64 + column as f64 * step;
        times
            .partition_point(|&t| (t as f64) <= pts)
            .saturating_sub(1)
            .min(n_frames - 1)
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aim(current: Option<(usize, i64, i64)>, pts: Option<i64>) -> Aim {
        Aim {
            span_ms: SPECTROGRAM_SPAN_MS,
            scroll_offset_ms: 0,
            current,
            pts_ms: pts,
            old_pts_ms: pts,
            paused: true,
            reset: false,
        }
    }

    #[test]
    fn a_new_document_centres_on_the_current_line() {
        let mut view = View::default();
        view.sync(&Aim {
            reset: true,
            ..aim(Some((0, 20_000, 22_000)), Some(0))
        });
        assert_eq!((view.start_ms, view.end_ms), (15_000, 27_000));
    }

    #[test]
    fn the_view_stays_off_negative_time() {
        let mut view = View::default();
        view.sync(&Aim {
            reset: true,
            ..aim(Some((0, 100, 900)), None)
        });
        assert_eq!((view.start_ms, view.end_ms), (0, 12_000));
    }

    #[test]
    fn another_line_in_the_middle_half_does_not_move_the_view() {
        let mut view = View::default();
        view.sync(&Aim {
            reset: true,
            ..aim(Some((0, 20_000, 22_000)), None)
        });
        view.sync(&aim(Some((1, 22_000, 24_000)), None));
        assert_eq!(view.start_ms, 15_000);
        view.sync(&aim(Some((2, 40_000, 42_000)), None));
        assert_eq!(view.start_ms, 35_000);
    }

    #[test]
    fn a_scroll_moves_the_view_from_where_it_is() {
        let mut view = View::default();
        view.sync(&Aim {
            reset: true,
            ..aim(Some((0, 20_000, 22_000)), None)
        });
        view.sync(&Aim {
            scroll_offset_ms: 1_200,
            ..aim(Some((0, 20_000, 22_000)), None)
        });
        assert_eq!(view.start_ms, 16_200);
    }

    #[test]
    fn the_playhead_leaving_the_view_turns_the_page() {
        for (paused, start) in [(true, 7_000), (false, 11_800)] {
            let mut view = View::default();
            let line = Some((0, 1_000, 2_000));
            view.sync(&Aim {
                reset: true,
                ..aim(line, Some(11_000))
            });
            view.sync(&Aim {
                old_pts_ms: Some(11_000),
                paused,
                ..aim(line, Some(13_000))
            });
            assert_eq!(view.start_ms, start, "paused: {paused}");
        }
    }

    #[test]
    fn pixels_and_times_map_both_ways() {
        let view = View::default();
        assert!((view.x_for_ms(6_000, 600.0) - 300.0).abs() < f32::EPSILON);
        assert_eq!(view.ms_for_x(150.0, 600.0), 3_000);
    }

    #[test]
    fn visible_bins_follow_the_delay() {
        let view = View::default();
        assert_eq!(view.visible_bins(0), Some((0, 2)));
        assert_eq!(view.visible_bins(5_000), Some((0, 1)));
    }

    #[test]
    fn zooming_steps_by_a_factor_per_notch() {
        let view = View::default();
        assert_eq!(view.zoom_step_cs(1.0), -109);
        assert_eq!(view.zoom_step_cs(-1.0), 120);
        let tiny = View {
            span_ms: 1,
            ..View::default()
        };
        assert_eq!(tiny.zoom_step_cs(1.0), -1);
        assert_eq!(tiny.zoom_step_cs(-1.0), 1);
    }

    #[test]
    fn ruler_ticks_thin_out_as_the_span_grows() {
        assert_eq!(ruler_intervals(1_500, 800.0), (100, 1000));
        assert_eq!(ruler_intervals(12_000, 800.0), (1000, 2000));
        assert_eq!(ruler_intervals(600_000, 800.0), (10_000, 60_000));
        let mut label = String::new();
        tick_label(75_000, 1000, &mut label);
        assert_eq!(label, "01:15");
    }

    #[test]
    fn overlays_take_the_first_free_lane() {
        let lines = [(0, 1000, "a"), (500, 1500, "b\nc"), (1000, 2000, "d")];
        let mut out = Vec::new();
        let changed = build_overlays(
            lines.iter().map(|&(start_ms, end_ms, text)| LineIn {
                start_ms,
                end_ms,
                text,
            }),
            |index| (index == 1, false),
            &mut Vec::new(),
            &mut out,
        );
        assert!(changed);
        let lane_of: Vec<_> = out.iter().map(|o| o.lane).collect();
        assert_eq!(lane_of, [0, 1, 0]);
        assert_eq!(out[1].text, "b\\Nc");
        assert!(out[1].is_current);
        assert_eq!(out[2].number, 3);
    }

    #[test]
    fn a_dragged_edge_moves_one_end() {
        assert_eq!(dragged_selection(Some((100, 500)), true, 50), (50, 500));
        assert_eq!(dragged_selection(Some((100, 500)), false, 900), (100, 900));
        assert_eq!(dragged_selection(None, false, 900), (900, 900));
    }

    #[test]
    fn times_snap_to_the_nearest_frame() {
        let times = [0, 40, 80];
        assert_eq!(nearest_frame(&times, 59), Some(40));
        assert_eq!(nearest_frame(&times, 61), Some(80));
        assert_eq!(nearest_frame(&times, 500), Some(80));
        assert_eq!(nearest_frame(&[], 5), None);
    }

    #[test]
    fn each_band_column_shows_the_frame_before_it() {
        let mut out = Vec::new();
        band_frames(&[0, 40, 80, 120], 4, 0, 160, 4, &mut out);
        assert_eq!(out, [0, 1, 2, 3]);
    }
}
