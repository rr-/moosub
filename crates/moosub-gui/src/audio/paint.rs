//! What the column paints with egui, from `spectrogram.py`'s `_draw_*` and
//! `timeline.py`'s `paintEvent`s: the ruler, the marks, the lines'
//! overlays, the selection, the playhead, and the band and snapshot
//! strips. Text is laid out once per change and kept (`Texts`).

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "pixel and millisecond maths: times stay far below 2^52 ms, widths below 2^23 px"
)]

use std::fmt::Write as _;
use std::ops::Range;
use std::sync::Arc;

use eframe::egui::text::{LayoutJob, TextWrapping};
use eframe::egui::{
    Align2, Color32, ColorImage, FontId, Galley, Painter, Rect, Stroke, StrokeKind, TextFormat,
    TextureHandle, TextureOptions, Ui, pos2, vec2,
};

use crate::audio::view::{Overlay, View, ruler_intervals, tick_label};
use crate::colors::ThemedColors;

/// Dashed marks' dash and gap.
const MARK_DASH: f32 = 3.0;
const FONT_SIZE: f32 = 12.0;

pub(crate) fn font() -> FontId {
    FontId::proportional(FONT_SIZE)
}

/// A crisp one-point vertical line at `x`.
pub(crate) fn vline(painter: &Painter, x: f32, top: f32, bottom: f32, color: Color32) {
    let x = x.floor() + 0.5;
    painter.line_segment([pos2(x, top), pos2(x, bottom)], Stroke::new(1.0, color));
}

/// A dashed vertical line; `offset` starts it with a gap.
pub(crate) fn dashed_vline(
    painter: &Painter,
    x: f32,
    top: f32,
    bottom: f32,
    offset: bool,
    color: Color32,
) {
    let x = x.floor() + 0.5;
    let mut y = top + if offset { MARK_DASH } else { 0.0 };
    while y < bottom {
        let end = (y + MARK_DASH).min(bottom);
        painter.line_segment([pos2(x, y), pos2(x, end)], Stroke::new(1.0, color));
        y += 2.0 * MARK_DASH;
    }
}

/// Text laid out for the current lines and zoom.
#[derive(Default)]
pub(crate) struct Texts {
    key: Option<(u64, i64, u32)>,
    badges: Vec<Option<Arc<Galley>>>,
    /// Each line's text, elided to the width (in whole points) it was
    /// laid out for.
    lines: Vec<Option<(u32, Arc<Galley>)>>,
    /// The scale the metrics were measured at.
    pixels_per_point: f32,
    ruler_key: Option<(i64, i64, u32)>,
    ruler: Vec<(i64, Arc<Galley>)>,
    label: String,
    /// The spectrogram's message, laid out for the scale it was at.
    message: Option<(String, u32, Arc<Galley>)>,
    /// The badge's width ("000. ") and the lane's height.
    pub(crate) badge_w: f32,
    pub(crate) lane_h: f32,
    pub(crate) row_h: f32,
}

impl std::fmt::Debug for Texts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Texts")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl Texts {
    /// Forget the laid out lines unless `key` (the lines' revision, the
    /// span and the width) is what they were laid out for.
    pub(crate) fn begin(&mut self, ui: &Ui, key: (u64, i64, u32), count: usize) {
        let pixels_per_point = ui.ctx().pixels_per_point();
        if self.pixels_per_point.to_bits() != pixels_per_point.to_bits() {
            self.pixels_per_point = pixels_per_point;
            self.ruler_key = None;
            self.key = None;
            self.row_h = ui.fonts_mut(|fonts| fonts.row_height(&font()));
            self.lane_h = self.row_h + 6.0;
            self.badge_w = ui
                .painter()
                .layout_no_wrap("000. ".to_owned(), font(), Color32::PLACEHOLDER)
                .size()
                .x;
        }
        if self.key != Some(key) {
            self.key = Some(key);
            self.badges.clear();
            self.lines.clear();
        }
        self.badges.resize(count, None);
        self.lines.resize(count, None);
    }

    /// `text` centred in `rect`, for the spectrogram's errors.
    pub(crate) fn message(
        &mut self,
        ui: &Ui,
        painter: &Painter,
        rect: Rect,
        text: &str,
        color: Color32,
    ) {
        let scale = ui.ctx().pixels_per_point().to_bits();
        let galley = match &self.message {
            Some((laid_out, at, galley)) if laid_out == text && *at == scale => Arc::clone(galley),
            _ => {
                let galley = painter.layout_no_wrap(text.to_owned(), font(), Color32::PLACEHOLDER);
                self.message = Some((text.to_owned(), scale, Arc::clone(&galley)));
                galley
            }
        };
        let pos = Align2::CENTER_CENTER
            .align_size_within_rect(galley.size(), rect)
            .min;
        painter.galley(pos, galley, color);
    }

    fn badge(&mut self, ui: &Ui, index: usize, number: usize) -> Arc<Galley> {
        let label = &mut self.label;
        Arc::clone(self.badges[index].get_or_insert_with(|| {
            label.clear();
            let _ = write!(label, "{number}.");
            ui.painter()
                .layout_no_wrap(label.clone(), font(), Color32::PLACEHOLDER)
        }))
    }

    fn line(&mut self, ui: &Ui, index: usize, text: &str, width: f32) -> Arc<Galley> {
        let points = width.max(1.0).round() as u32;
        let slot = &mut self.lines[index];
        match slot {
            Some((laid_out, galley)) if *laid_out == points => Arc::clone(galley),
            _ => {
                let galley = elided(ui, text, points as f32);
                *slot = Some((points, Arc::clone(&galley)));
                galley
            }
        }
    }
}

/// `text` on one row of at most `width`, cut short with an ellipsis.
pub(crate) fn elided(ui: &Ui, text: &str, width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(
        text.to_owned(),
        TextFormat::simple(font(), Color32::PLACEHOLDER),
    );
    job.wrap = TextWrapping {
        max_width: width.max(1.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('\u{2026}'),
    };
    ui.fonts_mut(|fonts| fonts.layout_job(job))
}

/// The ruler along the top, `height` tall.
pub(crate) fn ruler(ui: &Ui, texts: &mut Texts, rect: Rect, view: &View, colors: &ThemedColors) {
    let painter = ui.painter();
    let (w, height) = (rect.width(), texts.row_h + 2.0);
    let top = rect.top();
    painter.rect_filled(
        Rect::from_min_size(rect.min, vec2(w, height)),
        0.0,
        colors.ruler_bg,
    );
    let span = (view.end_ms - view.start_ms).max(1);
    let (small, label_interval) = ruler_intervals(span, w);
    let key = (view.start_ms, view.end_ms, w as u32);
    let first = view.start_ms.div_euclid(small) * small
        + if view.start_ms.rem_euclid(small) == 0 {
            0
        } else {
            small
        };
    if texts.ruler_key != Some(key) {
        texts.ruler_key = Some(key);
        texts.ruler.clear();
        let mut tick = first;
        while tick < view.end_ms {
            if tick % label_interval == 0 {
                tick_label(tick, label_interval, &mut texts.label);
                let galley =
                    painter.layout_no_wrap(texts.label.clone(), font(), Color32::PLACEHOLDER);
                texts.ruler.push((tick, galley));
            }
            tick += small;
        }
    }
    let mut tick = first;
    while tick < view.end_ms {
        let x = rect.left() + view.x_for_ms(tick, w).clamp(0.0, w - 1.0);
        let third = (height / 3.0).floor();
        let tick_top = if tick % label_interval == 0 {
            third
        } else {
            third * 2.0
        };
        vline(painter, x, top + tick_top, top + height, colors.ruler_fg);
        tick += small;
    }
    for (tick, galley) in &texts.ruler {
        let x = rect.left() + view.x_for_ms(*tick, w).clamp(0.0, w - 1.0);
        painter.galley(pos2(x + 4.0, top), Arc::clone(galley), colors.ruler_fg);
    }
    painter.hline(
        rect.x_range(),
        top + height + 0.5,
        Stroke::new(1.0, colors.lane_sep),
    );
}

/// The strip over the snapshot's (`rect`'s) bottom bar, painted on top
/// of it, over the stretches of the video the player keeps decoded: sorted `ranges` in ms of a video `total` ms long.
pub(crate) fn snapshot_warm(
    painter: &Painter,
    rect: Rect,
    total: i64,
    ranges: &[Range<i64>],
    color: Color32,
) {
    if total <= 0 {
        return;
    }
    let w = rect.width();
    let x = |ms: i64| (ms as f64 / total as f64 * f64::from(w)) as f32;
    for range in ranges {
        let x0 = x(range.start).clamp(0.0, w);
        let x1 = x(range.end).clamp(0.0, w).max(x0 + 1.0);
        let strip = Rect::from_min_max(
            pos2(rect.left() + x0, rect.bottom() - SNAPSHOT_BAR_H),
            pos2(rect.left() + x1, rect.bottom()),
        );
        painter.rect_filled(strip, 0.0, color);
    }
}

/// How tall the snapshot's viewport bars are.
const SNAPSHOT_BAR_H: f32 = 3.0;

/// Dashed lines at sorted `marks` (scene cuts) under the ruler.
pub(crate) fn marks(
    painter: &Painter,
    rect: Rect,
    top: f32,
    view: &View,
    marks: &[i64],
    offset: bool,
    color: Color32,
) {
    let first = marks.partition_point(|&ms| ms < view.start_ms);
    let last = marks.partition_point(|&ms| ms <= view.end_ms);
    let w = rect.width();
    let mut drawn = f32::NAN;
    for &ms in &marks[first..last] {
        let x = view.x_for_ms(ms, w).clamp(0.0, w - 1.0);
        if drawn.is_nan() || (x - drawn).abs() >= 0.5 {
            drawn = x;
            dashed_vline(painter, rect.left() + x, top, rect.bottom(), offset, color);
        }
    }
}

/// The time selection: a fill under the ruler and its two edges.
pub(crate) fn selection(
    painter: &Painter,
    rect: Rect,
    top: f32,
    view: &View,
    sel: (i64, i64),
    colors: &ThemedColors,
) {
    let (start, end) = sel;
    if end < view.start_ms || start > view.end_ms {
        return;
    }
    let w = rect.width();
    let (x0, x1) = (view.x_for_ms(start, w), view.x_for_ms(end, w));
    let fill = Rect::from_min_max(
        pos2(rect.left() + x0, top),
        pos2(rect.left() + x0 + (x1 - x0).max(1.0), rect.bottom()),
    );
    painter.rect_filled(fill.intersect(rect), 0.0, colors.spectrogram_selection_fill);
    for x in [x0, x1] {
        vline(
            painter,
            rect.left() + x,
            top,
            rect.bottom(),
            colors.spectrogram_selection_edge,
        );
    }
}

/// The badge of `overlay`, where it is drawn and clicked.
pub(crate) fn badge_rect(
    rect: Rect,
    top: f32,
    view: &View,
    overlay: &Overlay,
    texts: &Texts,
) -> Rect {
    let w = rect.width();
    let x0 = view.x_for_ms(overlay.start_ms, w);
    let x1 = view.x_for_ms(overlay.end_ms, w);
    let (vis0, vis1) = (x0.max(0.0), x1.min(w));
    let badge_w = texts.badge_w.min((vis1 - vis0).max(1.0));
    let y0 = top + overlay.lane as f32 * texts.lane_h;
    Rect::from_min_size(pos2(rect.left() + vis0, y0), vec2(badge_w, texts.lane_h))
}

/// The lines over the spectrogram: their ghosts across the height, then
/// a badge and the text in each line's lane.
#[expect(
    clippy::too_many_lines,
    reason = "one pass over the lanes, as in Python"
)]
pub(crate) fn overlays(
    ui: &Ui,
    texts: &mut Texts,
    rect: Rect,
    top: f32,
    view: &View,
    overlays: &[Overlay],
    colors: &ThemedColors,
) {
    let painter = ui.painter();
    let w = rect.width();
    let in_view = |o: &Overlay| o.end_ms >= view.start_ms && o.start_ms <= view.end_ms;
    for overlay in overlays.iter().filter(|o| in_view(o)) {
        let gx0 = view.x_for_ms(overlay.start_ms, w);
        let gx1 = view.x_for_ms(overlay.end_ms, w);
        let (v0, v1) = (gx0.max(0.0), gx1.min(w));
        if v1 - v0 <= 0.0 {
            continue;
        }
        let fill = if overlay.is_current {
            colors.sub_ghost_current_fill
        } else {
            colors.ghost_fill_other
        };
        painter.rect_filled(
            Rect::from_min_max(
                pos2(rect.left() + v0, top),
                pos2(rect.left() + v1, rect.bottom()),
            ),
            0.0,
            fill,
        );
        for x in [gx0, gx1] {
            if (0.0..=w).contains(&x) {
                dashed_vline(
                    painter,
                    rect.left() + x,
                    top,
                    rect.bottom(),
                    false,
                    colors.window_fg,
                );
            }
        }
    }
    for (index, overlay) in overlays.iter().enumerate().rev() {
        let start = overlay.start_ms.max(view.start_ms);
        let end = overlay.end_ms.min(view.end_ms);
        if end <= start {
            continue;
        }
        let x0 = view.x_for_ms(overlay.start_ms, w);
        let x1 = view.x_for_ms(overlay.end_ms, w);
        let badge = badge_rect(rect, top, view, overlay, texts);
        let (badge_fill, label_fg, border) = if overlay.is_current {
            (
                colors.lane_edge_current,
                colors.badge_fg_on_accent,
                colors.window_fg,
            )
        } else {
            (
                colors.window_bg,
                colors.lane_edge_current,
                colors.lane_edge_current,
            )
        };
        painter.rect(
            badge,
            0.0,
            badge_fill,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
        let edge = if overlay.is_current {
            colors.lane_edge_current
        } else {
            colors.lane_edge_normal
        };
        for x in [x0, x1] {
            if (0.0..=w).contains(&x) {
                vline(
                    painter,
                    rect.left() + x,
                    badge.top(),
                    badge.bottom() - 1.0,
                    edge,
                );
            }
        }
        let number = texts.badge(ui, index, overlay.number);
        let clip = badge.shrink(2.0);
        painter
            .with_clip_rect(clip.intersect(painter.clip_rect()))
            .galley(
                pos2(clip.left(), clip.center().y - number.size().y / 2.0),
                number,
                label_fg,
            );
        let vis_w = view.x_for_ms(end, w) - view.x_for_ms(start, w);
        if vis_w.max(1.0) - texts.badge_w > 8.0 {
            let color = if overlay.is_current {
                colors.window_fg
            } else {
                colors.overlay_text_fg_inactive
            };
            let galley = texts.line(ui, index, &overlay.text, vis_w - texts.badge_w - 4.0);
            let text_x = badge.left() + texts.badge_w + 5.0;
            let lane = Rect::from_min_max(
                pos2(text_x, badge.top() + 2.0),
                pos2(
                    rect.left() + view.x_for_ms(end, w) - 4.0,
                    badge.bottom() - 2.0,
                ),
            );
            painter
                .with_clip_rect(lane.intersect(painter.clip_rect()))
                .galley(
                    pos2(text_x, lane.center().y - galley.size().y / 2.0),
                    galley,
                    color,
                );
        }
    }
}

/// The playhead: a block over the ruler, an arrow and a line down.
pub(crate) fn playhead(
    painter: &Painter,
    rect: Rect,
    ruler_h: f32,
    view: &View,
    pts_ms: i64,
    color: Color32,
) {
    if !view.contains(pts_ms) {
        return;
    }
    let w = rect.width();
    let cx = rect.left() + view.x_for_ms(pts_ms, w).clamp(0.0, w - 1.0).floor();
    let top = rect.top();
    painter.rect_filled(
        Rect::from_min_size(pos2(cx - 2.0, top), vec2(5.0, ruler_h)),
        0.0,
        color,
    );
    // the arrow, row by row: no polygon to allocate every frame
    let tip = top + ruler_h + 5.0;
    for (row, inset) in [0.0, 0.0, 1.0, 1.0, 2.0].into_iter().enumerate() {
        let y = top + ruler_h + row as f32;
        painter.rect_filled(
            Rect::from_min_max(pos2(cx - 2.0 + inset, y), pos2(cx + 3.0 - inset, y + 1.0)),
            0.0,
            color,
        );
    }
    vline(painter, cx, tip, rect.bottom(), color);
}

/// The video band's picture, kept until its key changes.
#[derive(Default)]
pub(crate) struct BandImage {
    pub(crate) key: Option<(i64, i64, usize, usize, usize)>,
    pub(crate) texture: Option<TextureHandle>,
    pub(crate) frames: Vec<usize>,
    pub(crate) stripes: Vec<u8>,
    pub(crate) computed: Vec<bool>,
    /// The last upload's pixels, rewritten in place (the texture's copy
    /// is dropped by the end of the frame it went up in).
    image: Option<Arc<ColorImage>>,
}

impl std::fmt::Debug for BandImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BandImage")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl BandImage {
    /// Build the picture from `stripes` (`STRIPE_LEN` bytes a column,
    /// `height` rgb pixels top down), the loading colour where a column
    /// is not computed yet.
    pub(crate) fn upload(&mut self, ui: &Ui, height: usize, loading: Color32) {
        let width = self.frames.len();
        if width == 0 {
            return;
        }
        let mut image = self
            .image
            .take()
            .filter(|image| image.resolution() == [width, height])
            .unwrap_or_else(|| Arc::new(ColorImage::filled([width, height], loading)));
        let pixels = Arc::make_mut(&mut image).pixels_mut();
        pixels.fill(loading);
        let stride = height * 3;
        for (x, &done) in self.computed.iter().enumerate() {
            if !done {
                continue;
            }
            let column = &self.stripes[x * stride..(x + 1) * stride];
            for y in 0..height {
                let rgb = &column[y * 3..y * 3 + 3];
                pixels[y * width + x] = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
            }
        }
        match &mut self.texture {
            Some(texture) => texture.set(Arc::clone(&image), TextureOptions::NEAREST),
            None => {
                self.texture = Some(ui.ctx().load_texture(
                    "video band",
                    Arc::clone(&image),
                    TextureOptions::NEAREST,
                ));
            }
        }
        self.image = Some(image);
    }
}

/// The band's bottom separator.
pub(crate) fn bottom_separator(painter: &Painter, rect: Rect, color: Color32) {
    painter.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, color));
}

/// A snapshot run: `x0..x1` points across, whether current.
pub(crate) type Run = (f32, f32, bool);

/// The snapshot strip: every line's span over the whole video, and the
/// view's extent as bars on both edges.
pub(crate) fn snapshot(
    painter: &Painter,
    rect: Rect,
    runs: &[Run],
    viewport: (f32, f32),
    colors: &ThemedColors,
) {
    let vbar = SNAPSHOT_BAR_H;
    painter.rect_filled(rect, 0.0, colors.window_bg);
    let (top, bottom) = (rect.top() + vbar, rect.bottom() - vbar);
    for &(x0, x1, current) in runs {
        let color = if current {
            colors.snapshot_current_fill
        } else {
            colors.snapshot_other_fill
        };
        painter.rect_filled(
            Rect::from_min_max(pos2(rect.left() + x0, top), pos2(rect.left() + x1, bottom)),
            0.0,
            color,
        );
    }
    let (vx0, vx1) = viewport;
    let bar = |y: f32| Rect::from_min_size(pos2(rect.left() + vx0, y), vec2(vx1 - vx0, vbar));
    painter.rect_filled(bar(rect.top()), 0.0, colors.window_fg);
    painter.rect_filled(bar(rect.bottom() - vbar), 0.0, colors.window_fg);
}

/// The snapshot's runs: each line's span over `total` ms in `width`
/// points, neighbours of the same colour merged (thousands of lines make
/// a few hundred rectangles), the current line last so it shows on top.
pub(crate) fn snapshot_runs(overlays: &[Overlay], total: i64, width: f32, out: &mut Vec<Run>) {
    out.clear();
    if total <= 0 {
        return;
    }
    let x = |ms: i64| ((ms as f64 / total as f64) * f64::from(width)).floor() as f32;
    let mut current = None;
    for overlay in overlays {
        let x0 = x(overlay.start_ms);
        let x1 = x(overlay.end_ms).max(x0 + 1.0);
        if overlay.is_current {
            current = Some((x0, x1, true));
            continue;
        }
        match out.last_mut() {
            Some(last) if x0 <= last.1 && x0 >= last.0 => last.1 = last.1.max(x1),
            _ => out.push((x0, x1, false)),
        }
    }
    out.extend(current);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlay(start_ms: i64, end_ms: i64, is_current: bool) -> Overlay {
        Overlay {
            start_ms,
            end_ms,
            is_current,
            is_selected: false,
            text: String::new(),
            number: 1,
            lane: 0,
        }
    }

    #[test]
    fn snapshot_runs_merge_neighbours_and_put_the_current_last() {
        let lines = [
            overlay(0, 10, false),
            overlay(10, 20, true),
            overlay(5, 30, false),
            overlay(80, 90, false),
        ];
        let mut runs = Vec::new();
        snapshot_runs(&lines, 100, 100.0, &mut runs);
        assert_eq!(
            runs,
            [(0.0, 30.0, false), (80.0, 90.0, false), (10.0, 20.0, true)]
        );
    }

    #[test]
    fn a_short_line_still_gets_a_point() {
        let mut runs = Vec::new();
        snapshot_runs(&[overlay(50, 50, false)], 100, 100.0, &mut runs);
        assert_eq!(runs, [(50.0, 51.0, false)]);
    }
}
