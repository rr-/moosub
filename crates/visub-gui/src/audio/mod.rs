//! The media row's right column, from `bubblesub2_qt/spectrogram.py` and
//! `timeline.py`: the spectrogram (bins on wgpu, `gpu`) with the ruler,
//! the scene cuts, the lines' overlays, the time selection and the
//! playhead; under it the video band and the subtitle snapshot strip.
//! The spectrogram's bin manager is this pane's, following the session's
//! events; the video band is the core's (`media.video_band()`), only read.
//!
//! Not ported: the karaoke syllables and their dragging (the core keeps
//! `selected_boundary` private and has no `karaoke_play_syllable`), the
//! keyframe marks (the core has no keyframes), and the spectrogram's
//! audio track: its bins are always track 1's, as the manager builds
//! from a path alone.

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "pixel and millisecond maths: times stay far below 2^52 ms, widths below 2^23 px"
)]

mod gpu;
mod paint;
mod view;

use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use eframe::egui::{Event, Modifiers, MouseWheelUnit, PointerButton, Rect, Sense, Ui, pos2, vec2};
use visub_core::changes::Topic;
use visub_core::media::bin_cache::{BinCache, BinStore, cache_path};
use visub_core::media::managers::{BinManager, audio_entry, follow};
use visub_core::media::spectrogram::{
    BIN_DURATION_MS, CORE_COLUMNS_PER_BIN, Geometry, SpectrogramBins, cache_suffix, viewport_bins,
};
use visub_core::media::video_band::BAND_HEIGHT;
use visub_core::session::{Core, SessionEvent};
use visub_core::state::VimMode;
use visub_ffmpeg::FfmpegSource;

use crate::audio::gpu::{BinsInView, Gpu};
use crate::audio::paint::{BandImage, Run, Texts};
use crate::audio::view::{
    Aim, LineIn, Overlay, View, band_frames, build_overlays, dragged_selection, nearest_frame,
};
use crate::pane::{Pane, PaneCx, PaneSetup};

/// What the snapshot strip's runs follow: the lines' revision, the
/// current line, the video's length and the strip's width.
type RunsKey = (u64, Option<(i64, i64)>, i64, u32);

/// The snapshot strip's height.
const SNAPSHOT_H: f32 = 24.0;
/// How often to look for new bins while the spectrogram fills.
const FILL_REFRESH: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragKind {
    ResizeStart,
    ResizeEnd,
    Split,
    SelStart,
    SelEnd,
}

#[derive(Debug)]
struct Drag {
    kind: DragKind,
    pts_ms: i64,
    /// The lines the drag works on (their lanes show the preview).
    indices: Vec<usize>,
}

/// The spectrogram, video band and snapshot strip column.
pub(crate) struct Audio {
    /// The session's events, which the bin manager follows (an inbox, as
    /// a bus callback cannot borrow the pane).
    session_events: Receiver<SessionEvent>,
    bins: BinManager<BinCache>,
    gpu: Option<Gpu>,
    view: View,
    document: Option<u64>,
    source: Option<String>,
    pts_ms: Option<i64>,
    delay_ms: i64,
    timing: bool,
    current: Option<(i64, i64)>,
    time_selection: Option<(i64, i64)>,
    overlays: Vec<Overlay>,
    lane_ends: Vec<i64>,
    /// Counts the changes to the overlays' times and texts.
    lines_rev: u64,
    /// The bins last asked for: (cache address, first, last).
    requested: Option<(usize, usize, usize)>,
    drag: Option<Drag>,
    hover_ms: Option<i64>,
    texts: Texts,
    band: BandImage,
    runs: Vec<Run>,
    runs_key: Option<RunsKey>,
}

impl std::fmt::Debug for Audio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Audio")
            .field("view", &self.view)
            .finish_non_exhaustive()
    }
}

/// The spectrogram of each document's `Audio File`, filled on its worker
/// and saved in `cache_dir`.
fn spectrogram_bins(cache_dir: Option<std::path::PathBuf>) -> BinManager<BinCache> {
    BinManager::new(audio_entry, move |path: &Path| {
        let file = cache_dir
            .as_deref()
            .and_then(|dir| cache_path(dir, path, &cache_suffix(1)).ok());
        let path = path.to_path_buf();
        SpectrogramBins::spawn(
            move || FfmpegSource::open(&path),
            1,
            Geometry::default(),
            file,
        )
        .map_err(|error| error.to_string())
    })
}

impl Audio {
    pub(crate) fn new(setup: &mut PaneSetup<'_>) -> Self {
        let (to_pane, session_events) = mpsc::channel();
        // an eviction has no topic, so nothing else asks for the frame
        // that drains it
        let wake = setup.repaint.waker();
        setup.buses.session.subscribe(move |_, event| {
            if to_pane.send(*event).is_ok() {
                wake();
            }
        });
        let cache_dir = setup
            .core
            .paths
            .as_ref()
            .map(|paths| paths.cache_dir().to_path_buf());
        let mut bins = spectrogram_bins(cache_dir);
        let active = setup
            .core
            .documents
            .active()
            .map(|open| (open.key, &open.document));
        let _ = bins.set_active_document(active);
        Self {
            session_events,
            bins,
            gpu: setup.render_state.as_ref().map(Gpu::new),
            view: View::default(),
            document: None,
            source: None,
            pts_ms: None,
            delay_ms: 0,
            timing: false,
            current: None,
            time_selection: None,
            overlays: Vec::new(),
            lane_ends: Vec::new(),
            lines_rev: 0,
            requested: None,
            drag: None,
            hover_ms: None,
            texts: Texts::default(),
            band: BandImage::default(),
            runs: Vec::new(),
            runs_key: None,
        }
    }

    /// Put the bins in view ahead of the sweep, once per view.
    fn request_viewport(&mut self) {
        let Some(cache) = self.bins.active_cache() else {
            return;
        };
        let (first, last) = viewport_bins(
            self.view.start_ms - self.delay_ms,
            self.view.end_ms - self.delay_ms,
        );
        let wanted = (std::ptr::from_ref(cache) as usize, first, last);
        if self.requested != Some(wanted) {
            self.requested = Some(wanted);
            cache.request_range(first, last);
        }
    }

    /// Whether the spectrogram is still filling, so worth looking again.
    fn filling(&self) -> bool {
        self.bins.current_path().is_some()
            && self.bins.error().is_none()
            && self
                .bins
                .active_cache()
                .is_none_or(|cache| !cache.complete())
    }

    fn ruler_h(&self) -> f32 {
        self.texts.row_h + 2.0
    }

    /// A time under the pointer at `x`, on the nearest frame.
    fn aligned_ms(&self, core: &Core, x: f32, rect: Rect) -> i64 {
        let raw = self.view.ms_for_x(x - rect.left(), rect.width());
        nearest_frame(core.editor.media.frame_times(), raw).unwrap_or(raw)
    }

    fn input(&mut self, ui: &Ui, cx: &mut PaneCx<'_>, rect: Rect) {
        let response = ui.interact(
            rect,
            ui.scope_id().with("spectrogram"),
            Sense::click_and_drag(),
        );
        let pointer = ui.input(|input| input.pointer.latest_pos());
        let inside = pointer.filter(|pos| rect.contains(*pos));
        if let Some(drag) = &mut self.drag {
            if let Some(pos) = pointer {
                let pts = self.view.ms_for_x(pos.x - rect.left(), rect.width());
                drag.pts_ms =
                    nearest_frame(cx.core().editor.media.frame_times(), pts).unwrap_or(pts);
            }
            if ui.input(|input| input.pointer.any_released()) {
                self.release(cx);
            }
            return;
        }
        self.hover_ms = inside
            .filter(|_| response.hovered())
            .map(|pos| self.aligned_ms(cx.core(), pos.x, rect));
        let Some(pos) = inside else {
            return;
        };
        let (modifiers, pressed) = ui.input(|input| {
            let pressed = [
                PointerButton::Primary,
                PointerButton::Secondary,
                PointerButton::Middle,
            ]
            .into_iter()
            .find(|&button| input.pointer.button_pressed(button));
            (input.modifiers, pressed)
        });
        if let Some(button) = pressed {
            self.press(cx, button, modifiers, pos, rect);
        }
        let mut wheel = 0.0;
        let mut zoom = false;
        ui.input(|input| {
            for event in &input.events {
                if let Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                    ..
                } = event
                {
                    wheel += match unit {
                        MouseWheelUnit::Line => delta.y,
                        MouseWheelUnit::Point => delta.y / 50.0,
                        MouseWheelUnit::Page => delta.y * 3.0,
                    };
                    zoom |= modifiers.ctrl || modifiers.command;
                }
            }
        });
        if wheel != 0.0 {
            self.wheel(
                cx,
                f64::from(wheel),
                zoom,
                pos.x - rect.left(),
                rect.width(),
            );
        }
    }

    fn press(
        &mut self,
        cx: &mut PaneCx<'_>,
        button: PointerButton,
        modifiers: Modifiers,
        pos: eframe::egui::Pos2,
        rect: Rect,
    ) {
        let Some(open) = cx.core().documents.active() else {
            return;
        };
        let subs = &open.document.subs;
        let pts = self.aligned_ms(cx.core(), pos.x, rect);
        let (ctrl, shift) = (modifiers.ctrl || modifiers.command, modifiers.shift);
        // as in bubblesub1: a plain drag moves the time selection's start
        // (left) or end (right); with Shift, or in timing mode, the line's
        let resize = shift || self.timing;
        let marked = || match &subs.selection {
            Some(selection) => selection.ordered_indices().to_vec(),
            None => subs.current_sub().into_iter().collect(),
        };
        let drag = match (button, ctrl) {
            (PointerButton::Primary, false) => {
                let top = rect.top() + self.ruler_h();
                let hit = self
                    .overlays
                    .iter()
                    .find(|o| {
                        paint::badge_rect(rect, top, &self.view, o, &self.texts).contains(pos)
                    })
                    .map(|o| o.number);
                if let (Some(number), false) = (hit, shift) {
                    cx.run(&format!(":select_subtitle_number {number}"));
                    return;
                }
                let kind = if resize {
                    DragKind::ResizeStart
                } else {
                    DragKind::SelStart
                };
                Drag {
                    kind,
                    pts_ms: pts,
                    indices: marked(),
                }
            }
            (PointerButton::Secondary, false) => {
                let kind = if resize {
                    DragKind::ResizeEnd
                } else {
                    DragKind::SelEnd
                };
                Drag {
                    kind,
                    pts_ms: pts,
                    indices: marked(),
                }
            }
            (PointerButton::Primary, true) => {
                cx.run(&format!(":new_sub_at_pts {pts} --anchor"));
                return;
            }
            (PointerButton::Secondary, true) => {
                cx.run(&format!(":new_sub_at_pts {pts} --anchor --by-end"));
                return;
            }
            (PointerButton::Middle, true) => {
                let indices = subs
                    .lines()
                    .iter()
                    .enumerate()
                    .filter(|(_, line)| line.start_time_ms < pts && pts < line.end_time_ms)
                    .map(|(index, _)| index)
                    .collect();
                Drag {
                    kind: DragKind::Split,
                    pts_ms: pts,
                    indices,
                }
            }
            (PointerButton::Middle, false) => {
                let media = &mut cx.core_mut().editor.media;
                let paused = media.playback.paused();
                if media.seek(pts, paused) {
                    cx.touch(Topic::PLAYBACK);
                }
                return;
            }
            _ => return,
        };
        self.drag = Some(drag);
    }

    fn release(&mut self, cx: &mut PaneCx<'_>) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        let pts = drag.pts_ms;
        match drag.kind {
            DragKind::SelStart | DragKind::SelEnd => {
                let selection = dragged_selection(
                    self.time_selection.or(self.current),
                    drag.kind == DragKind::SelStart,
                    pts,
                );
                cx.core_mut().editor.select_time(Some(selection));
            }
            DragKind::ResizeStart => cx.run(&format!(":resize_sub --start {pts}")),
            DragKind::ResizeEnd => cx.run(&format!(":resize_sub --end {pts}")),
            DragKind::Split => cx.run(&format!(":split_sub --pts {pts}")),
        }
    }

    fn wheel(&mut self, cx: &mut PaneCx<'_>, notches: f64, zoom: bool, mouse_x: f32, width: f32) {
        if !zoom {
            cx.run(&format!(":scroll_waveform {}", -0.1 * notches));
            return;
        }
        let mouse_ms = self.view.ms_for_x(mouse_x, width);
        let fraction = self.view.fraction(mouse_ms);
        let step = self.view.zoom_step_cs(notches);
        cx.run(&format!(":zoom_waveform {step} --centiseconds"));
        if cx.core().documents.active().is_none() {
            return;
        }
        // keep the time under the mouse there: the move rides on the
        // scroll offset, which the next refresh applies to the view
        let new_span = cx.core().editor.settings.waveform_span_ms.max(1);
        let offset = self.view.zoom_offset(mouse_ms, fraction, new_span);
        cx.core_mut()
            .editor
            .settings
            .edit(|settings| settings.waveform_scroll_offset_ms = offset);
    }

    fn paint_spectrogram(&mut self, ui: &Ui, cx: &PaneCx<'_>, rect: Rect) {
        let colors = cx.colors;
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, colors.window_bg);
        let delay = self.delay_ms;
        let view = &self.view;
        let width = rect.width().max(1.0);
        let x_of_bin = |bin: usize| {
            let ms = i64::try_from(bin).unwrap_or(i64::MAX / 2) * BIN_DURATION_MS + delay;
            view.x_for_ms(ms, width) / width
        };
        let cache = self.bins.active_cache();
        let visible = view.visible_bins(delay);
        let bins_in_view = cache.zip(visible).map(|(cache, (first, last))| BinsInView {
            cache,
            first,
            last,
            x_of_bin: &x_of_bin,
            texels_per_px: (CORE_COLUMNS_PER_BIN as f32 * view.span_ms as f32
                / BIN_DURATION_MS as f32
                / (width * ui.ctx().pixels_per_point())),
        });
        if let Some(gpu) = &mut self.gpu {
            let count = gpu.prepare(bins_in_view.as_ref(), colors.window_bg, colors.window_fg);
            if count > 0 {
                painter.add(gpu::shape(rect, count));
            }
        }
        if let Some(error) = self.bins.error().filter(|_| self.document.is_some()) {
            paint::message(&painter, rect, error, colors.placeholder_fg);
        }
        let top = rect.top() + self.ruler_h();
        paint::marks(
            &painter,
            rect,
            top,
            view,
            cx.core().editor.media.scene_cuts(),
            true,
            colors.scene_change,
        );
        let selection = match &self.drag {
            Some(drag) if matches!(drag.kind, DragKind::SelStart | DragKind::SelEnd) => {
                let (a, b) = dragged_selection(
                    self.time_selection.or(self.current),
                    drag.kind == DragKind::SelStart,
                    drag.pts_ms,
                );
                Some((a.min(b), a.max(b)))
            }
            _ => self.time_selection,
        };
        if let Some(selection) = selection {
            paint::selection(&painter, rect, top, view, selection, colors);
        }
        let key = (self.lines_rev, view.span_ms, rect.width() as u32);
        self.texts.begin(ui, key, self.overlays.len());
        paint::overlays(
            ui,
            &mut self.texts,
            rect,
            top,
            &self.view,
            &self.overlays,
            colors,
        );
        paint::ruler(ui, &mut self.texts, rect, &self.view, colors);
        let under_ruler = painter.with_clip_rect(
            rect.intersect(Rect::from_min_max(pos2(rect.left(), top + 1.0), rect.max)),
        );
        self.paint_drag(&under_ruler, rect, top, cx);
        if let (Some(hover), None) = (self.hover_ms, &self.drag)
            && self.view.contains(hover)
        {
            let x = rect.left() + self.view.x_for_ms(hover, rect.width());
            paint::dashed_vline(&under_ruler, x, top, rect.bottom(), false, colors.hover);
        }
        if let Some(pts) = self.pts_ms {
            paint::playhead(
                &painter,
                rect,
                self.ruler_h(),
                &self.view,
                pts,
                colors.playhead,
            );
        }
    }

    fn paint_drag(&self, painter: &eframe::egui::Painter, rect: Rect, top: f32, cx: &PaneCx<'_>) {
        let Some(drag) = &self.drag else {
            return;
        };
        let colors = cx.colors;
        let x = rect.left() + self.view.x_for_ms(drag.pts_ms, rect.width());
        match drag.kind {
            DragKind::SelStart | DragKind::SelEnd => {}
            DragKind::Split => {
                paint::dashed_vline(painter, x, top, rect.bottom(), false, colors.playhead);
            }
            DragKind::ResizeStart | DragKind::ResizeEnd => {
                let lane_h = self.texts.lane_h;
                for overlay in drag
                    .indices
                    .iter()
                    .filter_map(|&index| self.overlays.get(index))
                {
                    let y0 = top + overlay.lane as f32 * lane_h;
                    paint::vline(painter, x, y0, y0 + lane_h - 1.0, colors.lane_edge_current);
                }
            }
        }
    }

    fn paint_band(&mut self, ui: &Ui, cx: &PaneCx<'_>, rect: Rect) {
        let colors = cx.colors;
        let painter = ui.painter_at(rect);
        let media = &cx.core().editor.media;
        let times = media.frame_times();
        let band = media.video_band().and_then(BinManager::active_cache);
        let width = rect.width().max(0.0) as usize;
        let (Some(band), false, true) = (band, times.is_empty(), width > 0) else {
            painter.rect_filled(rect, 0.0, colors.video_band_loading_bg);
            paint::bottom_separator(&painter, rect, colors.window_fg);
            return;
        };
        let done = band.cache().with_store(BinStore::done).unwrap_or(0);
        let key = (
            self.view.start_ms,
            self.view.end_ms,
            width,
            done,
            std::ptr::from_ref(band) as usize,
        );
        if self.band.key != Some(key) {
            let view_moved = self
                .band
                .key
                .is_none_or(|old| (old.0, old.1, old.2, old.4) != (key.0, key.1, key.2, key.4));
            self.band.key = Some(key);
            band_frames(
                times,
                band.n_frames(),
                self.view.start_ms,
                self.view.end_ms,
                width,
                &mut self.band.frames,
            );
            if view_moved
                && let (Some(&first), Some(&last)) =
                    (self.band.frames.first(), self.band.frames.last())
            {
                band.request_frames(first, last);
            }
            band.stripes(
                &self.band.frames,
                &mut self.band.stripes,
                &mut self.band.computed,
            );
            self.band
                .upload(ui, BAND_HEIGHT, colors.video_band_loading_bg);
        }
        if let Some(texture) = &self.band.texture {
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            painter.image(texture.id(), rect, uv, eframe::egui::Color32::WHITE);
        }
        if let Some(pts) = self.pts_ms.filter(|&pts| self.view.contains(pts)) {
            let span = (self.view.end_ms - self.view.start_ms).max(1) as f32;
            let x = ((pts - self.view.start_ms) as f32 / span * rect.width())
                .clamp(0.0, rect.width() - 1.0);
            paint::vline(
                &painter,
                rect.left() + x.floor(),
                rect.top(),
                rect.bottom(),
                colors.playhead,
            );
        }
        paint::bottom_separator(&painter, rect, colors.window_fg);
    }

    fn paint_snapshot(&mut self, ui: &Ui, cx: &PaneCx<'_>, rect: Rect) {
        let total = cx
            .core()
            .editor
            .media
            .frame_times()
            .last()
            .copied()
            .unwrap_or(0);
        if total <= 0 {
            return;
        }
        let key = (self.lines_rev, self.current, total, rect.width() as u32);
        if self.runs_key != Some(key) {
            self.runs_key = Some(key);
            paint::snapshot_runs(&self.overlays, total, rect.width(), &mut self.runs);
        }
        let x = |ms: i64| (ms as f64 / total as f64 * f64::from(rect.width())).floor() as f32;
        let vx0 = x(self.view.start_ms);
        let vx1 = x(self.view.end_ms).max(vx0 + 2.0);
        paint::snapshot(
            &ui.painter_at(rect),
            rect,
            &self.runs,
            (vx0, vx1),
            cx.colors,
        );
    }
}

impl Pane for Audio {
    fn topics(&self) -> Topic {
        Topic::MEDIA
            | Topic::PLAYBACK
            | Topic::DOCUMENT
            | Topic::CURSOR
            | Topic::MODE
            | Topic::VIEWPORT
            | Topic::SETTINGS
    }

    fn refresh(&mut self, topics: Topic, core: &Core) {
        let active = core.documents.active();
        let key = active.map(|open| open.key);
        let path_changed = self.bins.current_path() != self.source.as_deref();
        if path_changed {
            self.source = self.bins.current_path().map(str::to_owned);
        }
        let document_changed = key != self.document;
        self.document = key;
        let old_pts = self.pts_ms;
        self.pts_ms = core.editor.media.position_ms();
        let settings = &core.editor.settings;
        self.delay_ms = settings.audio_delay;
        self.timing = core.editor.mode == VimMode::Timing;
        self.time_selection = core.editor.time_selection;
        let Some(open) = active else {
            self.current = None;
            if !self.overlays.is_empty() {
                self.overlays.clear();
                self.lines_rev += 1;
            }
            return;
        };
        let subs = &open.document.subs;
        let lines = subs.lines();
        let current = subs.current_sub().filter(|&index| index < lines.len());
        let current_line =
            current.map(|index| (index, lines[index].start_time_ms, lines[index].end_time_ms));
        self.current = current_line.map(|(_, start, end)| (start, end));
        self.view.sync(&Aim {
            span_ms: settings.waveform_span_ms,
            scroll_offset_ms: settings.waveform_scroll_offset_ms,
            current: current_line,
            pts_ms: self.pts_ms,
            old_pts_ms: old_pts,
            paused: core.editor.media.playback.paused(),
            reset: document_changed || path_changed,
        });
        if topics.intersects(Topic::DOCUMENT | Topic::CURSOR | Topic::MODE) || document_changed {
            let selection = subs.selection.as_ref();
            let changed = build_overlays(
                lines.iter().map(|line| LineIn {
                    start_ms: line.start_time_ms,
                    end_ms: line.end_time_ms,
                    text: &line.text,
                }),
                |index| {
                    (
                        Some(index) == current,
                        selection.is_some_and(|s| s.contains(index)),
                    )
                },
                &mut self.lane_ends,
                &mut self.overlays,
            );
            if changed {
                self.lines_rev += 1;
            }
        }
        self.request_viewport();
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        // drained here, not in refresh: an eviction has no topic
        let mut changed = false;
        for event in self.session_events.try_iter() {
            let _ = follow(&mut self.bins, event, &cx.session.core.documents);
            changed = true;
        }
        changed |= !self.bins.poll().is_empty();
        if changed {
            self.requested = None;
            self.refresh(Topic::ALL, cx.core());
        }
        if self.filling() {
            cx.repaint.after(FILL_REFRESH);
        }
        let rect = ui.max_rect();
        let snapshot = Rect::from_min_size(
            pos2(rect.left(), rect.bottom() - SNAPSHOT_H),
            vec2(rect.width(), SNAPSHOT_H),
        );
        let band_h = BAND_HEIGHT as f32;
        let band = Rect::from_min_size(
            pos2(rect.left(), snapshot.top() - band_h),
            vec2(rect.width(), band_h),
        );
        let spectrogram = Rect::from_min_max(rect.min, pos2(rect.right(), band.top()));
        if spectrogram.height() > 0.0 {
            self.input(ui, cx, spectrogram);
            self.paint_spectrogram(ui, cx, spectrogram);
        }
        self.paint_band(ui, cx, band);
        self.paint_snapshot(ui, cx, snapshot);
    }
}
