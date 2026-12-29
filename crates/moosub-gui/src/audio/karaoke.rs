//! The karaoke band, after `spectrogram.py`'s `_KaraokeLine` and
//! `_draw_karaoke`: under the lanes, the syllables of the current line and
//! its neighbours, a boundary line between each two across the height; the
//! current line's boundaries are dragged to retime them and its syllables
//! clicked to play them.

#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "widths in points, far below 2^32"
)]

use std::sync::Arc;

use crate::lines::Lines;
use eframe::egui::{Color32, Galley, Painter, Rect, Ui, pos2, vec2};
use moosub_core::document::subtitle::{LineId, SubtitleLine};
use moosub_core::karaoke::{Syllable, move_boundary, parse_syllables};

use crate::audio::paint::elided;
use crate::audio::view::View;
use crate::colors::ThemedColors;

/// How near (points) a boundary the pointer grabs it.
pub(crate) const GRAB_PX: f32 = 4.0;

/// What a press in the band lands on: the current line's boundary after
/// syllable `n`, or syllable `n`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hit {
    Boundary(usize),
    Syllable(usize),
}

/// A line near the current one, with its syllables parsed once.
struct KaraokeLine {
    line: Arc<SubtitleLine>,
    is_current: bool,
    syllables: Vec<Syllable>,
    galleys: Vec<Option<(u32, Arc<Galley>)>>,
}

impl KaraokeLine {
    fn new(line: &Arc<SubtitleLine>, is_current: bool) -> Self {
        let syllables = parse_syllables(&line.text);
        let galleys = vec![None; syllables.len()];
        Self {
            line: Arc::clone(line),
            is_current,
            syllables,
            galleys,
        }
    }
}

/// The lines the band shows, re-parsed only when one of them changes.
#[derive(Default)]
pub(crate) struct Karaoke {
    /// The current line and its neighbours, those without syllables too
    /// (so a steady document parses nothing).
    lines: Vec<KaraokeLine>,
    /// The boundary the karaoke commands work on, if on the current line.
    selected: Option<usize>,
    /// The current line's syllables as dragging a boundary to a time
    /// would leave them, for (boundary, time).
    preview_key: Option<(usize, i64)>,
    preview: Vec<Syllable>,
    preview_galleys: Vec<Option<(u32, Arc<Galley>)>>,
    ellipsis_w: f32,
}

impl std::fmt::Debug for Karaoke {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Karaoke")
            .field("lines", &self.lines.len())
            .field("selected", &self.selected)
            .finish_non_exhaustive()
    }
}

impl Karaoke {
    /// Follow the lines around `current` and the picked boundary.
    pub(crate) fn sync(
        &mut self,
        lines: &[Arc<SubtitleLine>],
        current: Option<usize>,
        boundary: Option<(LineId, usize)>,
    ) {
        let near = current.map_or(0..0, |index| {
            index.saturating_sub(1)..(index + 2).min(lines.len())
        });
        let same = self.lines.len() == near.len()
            && near.clone().zip(&self.lines).all(|(index, held)| {
                Arc::ptr_eq(&lines[index], &held.line)
                    && held.is_current == (Some(index) == current)
            });
        if !same {
            self.lines.clear();
            self.lines
                .extend(near.map(|index| KaraokeLine::new(&lines[index], Some(index) == current)));
            self.preview_key = None;
        }
        self.selected = boundary.and_then(|(id, picked)| {
            let line = self.current()?;
            (line.line.id == id && picked + 1 < line.syllables.len()).then_some(picked)
        });
    }

    fn current(&self) -> Option<&KaraokeLine> {
        self.lines.iter().find(|line| line.is_current)
    }

    /// The current line's syllables and its start, if it has any.
    fn current_syllables(&self) -> Option<(&[Syllable], i64)> {
        self.current()
            .filter(|line| !line.syllables.is_empty())
            .map(|line| (line.syllables.as_slice(), line.line.start_time_ms))
    }

    /// What a press at `x` (from the rect's left) lands on, as
    /// `_karaoke_press`: the nearest boundary within `grab` points, else
    /// the syllable under it.
    pub(crate) fn hit(&self, x: f32, width: f32, view: &View, grab: f32) -> Option<Hit> {
        let (syllables, start) = self.current_syllables()?;
        let (_, boundaries) = syllables.split_last()?;
        let nearest = boundaries
            .iter()
            .enumerate()
            .map(|(index, syl)| (index, (view.x_for_ms(start + syl.end_ms, width) - x).abs()))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((index, distance)) = nearest
            && distance <= grab
        {
            return Some(Hit::Boundary(index));
        }
        let ms = view.ms_for_x(x, width);
        syllables
            .iter()
            .position(|syl| start + syl.start_ms <= ms && ms < start + syl.end_ms)
            .map(Hit::Syllable)
    }

    /// Show boundary `index` of the current line dragged to `pts_ms`.
    pub(crate) fn preview(&mut self, index: usize, pts_ms: i64) {
        if self.preview_key == Some((index, pts_ms)) {
            return;
        }
        self.preview_key = Some((index, pts_ms));
        let Some(line) = self.current() else {
            self.preview.clear();
            return;
        };
        let (start, end) = (line.line.start_time_ms, line.line.end_time_ms);
        let text = move_boundary(&line.line.text, index, pts_ms - start, end - start);
        self.preview = parse_syllables(&text);
        self.preview_galleys.clear();
        self.preview_galleys.resize(self.preview.len(), None);
    }

    /// Stop showing a drag.
    pub(crate) const fn end_preview(&mut self) {
        self.preview_key = None;
    }

    /// Draw the band (`band` its top and height) and the boundaries down
    /// from `top` to the rect's bottom; `dragged` the boundary being
    /// dragged, previewed by [`preview`](Self::preview).
    #[expect(clippy::too_many_arguments, reason = "the band's geometry")]
    pub(crate) fn paint(
        &mut self,
        ui: &Ui,
        painter: &Painter,
        rect: Rect,
        top: f32,
        band: (f32, f32),
        view: &View,
        dragged: Option<usize>,
        colors: &ThemedColors,
    ) {
        if self.ellipsis_w == 0.0 {
            self.ellipsis_w = elided(ui, "\u{2026}", f32::INFINITY).size().x;
        }
        let w = rect.width();
        let picked = dragged.or(self.selected);
        let Self {
            lines,
            preview,
            preview_galleys,
            preview_key,
            ellipsis_w,
            ..
        } = self;
        for line in lines.iter_mut() {
            if line.syllables.is_empty() {
                continue;
            }
            let (start, end) = (line.line.start_time_ms, line.line.end_time_ms);
            if end < view.start_ms || start > view.end_ms {
                continue;
            }
            let x0 = view.x_for_ms(start, w);
            let x1 = view.x_for_ms(end, w);
            let (syllables, galleys) = if line.is_current && preview_key.is_some() {
                (preview.as_slice(), &mut *preview_galleys)
            } else {
                (line.syllables.as_slice(), &mut line.galleys)
            };
            let style = Style {
                edge: if line.is_current {
                    colors.grid_karaoke_fg
                } else {
                    colors.grid_karaoke_fg_neighbour
                },
                text: if line.is_current {
                    colors.window_fg
                } else {
                    colors.overlay_text_fg_inactive
                },
                picked: if line.is_current { picked } else { None },
            };
            if line.is_current {
                let (v0, v1) = (x0.max(0.0), x1.min(w));
                if v1 > v0 {
                    painter.rect_filled(
                        Rect::from_min_max(
                            pos2(rect.left() + v0, band.0),
                            pos2(rect.left() + v1, band.0 + band.1),
                        ),
                        0.0,
                        colors.grid_karaoke_bg,
                    );
                }
            }
            for (index, (syl, galley)) in syllables.iter().zip(galleys.iter_mut()).enumerate() {
                let sx0 = view.x_for_ms(start + syl.start_ms, w);
                let sx1 = view.x_for_ms(start + syl.end_ms, w);
                if index + 1 < syllables.len() && (0.0..=w).contains(&sx1) {
                    let (color, times) = if style.picked == Some(index) {
                        (colors.lane_edge_current, 2.0)
                    } else {
                        (style.edge, 1.0)
                    };
                    Lines::of(painter).wide_vline(
                        painter,
                        rect.left() + sx1,
                        top,
                        rect.bottom() - 1.0,
                        times,
                        color,
                    );
                }
                let text_w = sx1 - sx0 - 4.0;
                if syl.text.is_empty() || text_w < *ellipsis_w || sx1 < 0.0 || sx0 > w {
                    continue;
                }
                let points = text_w.round() as u32;
                let laid_out = match galley {
                    Some((held, laid_out)) if *held == points => Arc::clone(laid_out),
                    _ => {
                        let laid_out = elided(ui, &syl.text, points as f32);
                        *galley = Some((points, Arc::clone(&laid_out)));
                        laid_out
                    }
                };
                let cell = Rect::from_min_size(
                    pos2(rect.left() + sx0 + 2.0, band.0),
                    vec2(text_w, band.1),
                );
                let pos = cell.center() - laid_out.size() / 2.0;
                painter.galley(pos, laid_out, style.text);
            }
        }
    }
}

/// How one line's band is drawn.
struct Style {
    edge: Color32,
    text: Color32,
    picked: Option<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, start: i64, end: i64) -> Arc<SubtitleLine> {
        let mut line = SubtitleLine::with_text(text);
        line.start_time_ms = start;
        line.end_time_ms = end;
        Arc::new(line)
    }

    fn view() -> View {
        let mut view = View::default();
        (view.start_ms, view.end_ms, view.span_ms) = (0, 1000, 1000);
        view
    }

    #[test]
    fn presses_grab_a_boundary_else_hit_a_syllable() {
        let lines = [line(r"{\k50}ka{\k50}ra", 0, 1000)];
        let mut karaoke = Karaoke::default();
        karaoke.sync(&lines, Some(0), None);
        let view = view();
        // the boundary is at 500 ms, x 500 of 1000
        assert_eq!(
            karaoke.hit(503.0, 1000.0, &view, GRAB_PX),
            Some(Hit::Boundary(0))
        );
        assert_eq!(
            karaoke.hit(200.0, 1000.0, &view, GRAB_PX),
            Some(Hit::Syllable(0))
        );
        assert_eq!(
            karaoke.hit(700.0, 1000.0, &view, GRAB_PX),
            Some(Hit::Syllable(1))
        );
        assert_eq!(karaoke.hit(1000.0, 1000.0, &view, GRAB_PX), None);
    }

    #[test]
    fn syncing_keeps_unchanged_lines_and_checks_the_boundary() {
        let lines = [line("plain", 0, 500), line(r"{\k50}ka{\k50}ra", 500, 1500)];
        let mut karaoke = Karaoke::default();
        karaoke.sync(&lines, Some(1), Some((lines[1].id, 0)));
        assert_eq!(karaoke.lines.len(), 2);
        assert_eq!(karaoke.selected, Some(0));
        let held = Arc::as_ptr(&karaoke.lines[1].line);
        karaoke.sync(&lines, Some(1), Some((lines[1].id, 1)));
        assert_eq!(Arc::as_ptr(&karaoke.lines[1].line), held);
        // past the last boundary, or on another line: none picked
        assert_eq!(karaoke.selected, None);
        karaoke.sync(&lines, Some(1), Some((lines[0].id, 0)));
        assert_eq!(karaoke.selected, None);
        karaoke.sync(&lines, Some(0), None);
        assert!(karaoke.lines[0].is_current);
    }

    #[test]
    fn previews_move_the_dragged_boundary() {
        let lines = [line(r"{\k50}ka{\k50}ra", 0, 1000)];
        let mut karaoke = Karaoke::default();
        karaoke.sync(&lines, Some(0), None);
        karaoke.preview(0, 300);
        assert_eq!(karaoke.preview[0].end_ms, 300);
        karaoke.end_preview();
        assert!(karaoke.preview_key.is_none());
    }
}
