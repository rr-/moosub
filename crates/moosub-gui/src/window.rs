//! The main window's layout: the tab bar, the media row (video beside the
//! spectrogram column) over the grid, the footer, and the popups floating
//! over the middle. The window's layout and title; its event loop half is
//! in [`crate::app`].
//!
//! Differences from Python: the body splitter, which holds only the grid
//! since the field editor moved into it, is not a splitter here (its
//! setting is left alone), and the window's geometry is not saved.

use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use crate::lines::Lines;
use eframe::egui::{
    Align2, FontId, Galley, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, ViewportCommand,
    pos2, vec2,
};
use moosub_core::changes::Topic;
use moosub_core::editor::PaneResize;
use moosub_core::session::Core;
use moosub_core::state::VimMode;

use crate::audio::Audio;
use crate::editors::ime::Ime;
use crate::editors::metadata::MetadataEditor;
use crate::editors::text_list::TextListPopup;
use crate::fonts::FONT_SIZE;
use crate::footer::{Footer, write_time_counter};
use crate::grid::Grid;
use crate::layout::{self, Axis, Splitter};
use crate::pane::{Pane, PaneCx, PaneSetup, Popup, refresh_if_stale};
use crate::styles::StylesEditor;
use crate::video::Video;
use crate::which_key::WhichKey;
use moosub_core::timing::timed;

const MARGIN: f32 = 6.0;
const TAB_HEIGHT: f32 = 24.0;
const TAB_PADDING: f32 = 10.0;
/// Python's `STYLES_EDITOR_BORDER_WIDTH`, which every popup's frame used.
const POPUP_BORDER: f32 = 2.0;
const APP_NAME: &str = "moosub";
const TABS_REFUSED: &str = "Exit the popup before switching tabs";

/// The window title: the app's name, `[+]` before it while the active
/// document has unsaved changes, and the playhead after it.
pub(crate) fn write_title(out: &mut String, dirty: bool, pts_ms: Option<i64>) {
    out.clear();
    if dirty {
        out.push_str("[+] ");
    }
    out.push_str(APP_NAME);
    if let Some(pts) = pts_ms {
        out.push_str("  ");
        write_time_counter(out, pts);
    }
}

/// A tab's label: the file's name, or `[No Name]`, after `[+]` while it
/// has unsaved changes.
pub(crate) fn write_tab_label(out: &mut String, path: Option<&Path>, dirty: bool) {
    out.clear();
    if dirty {
        out.push_str("[+] ");
    }
    match path.and_then(Path::file_name) {
        Some(name) => {
            let _ = write!(out, "{}", name.to_string_lossy());
        }
        None => out.push_str("[No Name]"),
    }
}

/// The window's panes and layout state.
#[derive(Debug)]
pub(crate) struct Window {
    grid: Grid,
    video: Video,
    audio: Audio,
    footer: Footer,
    which_key: WhichKey,
    ime: Ime,
    text_list: TextListPopup,
    metadata: MetadataEditor,
    styles: StylesEditor,
    main_split: Splitter,
    media_split: Splitter,
    /// The tabs' labels, one per open document; shown with two or more.
    tabs: Vec<String>,
    /// The labels laid out, at `tab_ppp`; rebuilt after the labels or the
    /// scale change, not per frame.
    tab_galleys: Vec<Arc<Galley>>,
    tab_ppp: f32,
    active_tab: Option<usize>,
    title: String,
    /// Where the next title is written, swapped with `title` when it
    /// differs, so neither allocates on a steady title.
    next_title: String,
    title_sent: bool,
}

impl Window {
    pub(crate) fn new(setup: &mut PaneSetup<'_>) -> Self {
        let ui = &setup.core.editor.settings.ui;
        let main_split = Splitter::new(
            "main_split",
            Axis::Vertical,
            &ui.main_splitter_sizes,
            layout::HANDLE,
        );
        let media_split = Splitter::new(
            "media_split",
            Axis::Horizontal,
            &ui.media_splitter_sizes,
            layout::HANDLE,
        );
        Self {
            grid: timed("making the grid", || Grid::new(setup)),
            video: timed("making the video pane", || Video::new(setup)),
            audio: timed("making the audio pane", || Audio::new(setup)),
            footer: Footer::default(),
            which_key: WhichKey::default(),
            ime: Ime::default(),
            text_list: timed("making the text list", || TextListPopup::new(setup)),
            metadata: timed("making the metadata editor", || MetadataEditor::new(setup)),
            styles: timed("making the styles editor", || StylesEditor::new(setup)),
            main_split,
            media_split,
            tabs: Vec::new(),
            tab_galleys: Vec::new(),
            tab_ppp: 0.0,
            active_tab: None,
            title: String::new(),
            next_title: String::new(),
            title_sent: false,
        }
    }

    fn panes(&mut self) -> [&mut dyn Pane; 8] {
        [
            &mut self.grid,
            &mut self.video,
            &mut self.audio,
            &mut self.footer,
            &mut self.which_key,
            &mut self.text_list,
            &mut self.metadata,
            &mut self.styles,
        ]
    }

    /// Refreshes the panes, the tabs and the title after `topics`.
    pub(crate) fn refresh(&mut self, topics: Topic, core: &Core) {
        for pane in self.panes() {
            refresh_if_stale(pane, topics, core);
        }
        if topics.intersects(Topic::DOCUMENT) {
            self.tabs.resize_with(core.documents.len(), String::new);
            for (label, open) in self.tabs.iter_mut().zip(core.documents.iter()) {
                let path = open.document.source_path.as_deref();
                write_tab_label(label, path, open.history.is_modified());
            }
            self.active_tab = core.documents.active_index();
            self.tab_galleys.clear();
        }
        if topics.intersects(Topic::DOCUMENT | Topic::PLAYBACK | Topic::MEDIA) {
            let dirty = core
                .documents
                .active()
                .is_some_and(|open| open.history.is_modified());
            write_title(
                &mut self.next_title,
                dirty,
                core.editor.services.media.position_ms(),
            );
            if self.next_title != self.title {
                std::mem::swap(&mut self.title, &mut self.next_title);
                self.title_sent = false;
            }
        }
    }

    /// The popup the editor has open, if any.
    fn open_popup(&mut self, core: &Core) -> Option<&mut dyn Popup> {
        if self.styles.is_open(core) {
            Some(&mut self.styles)
        } else if self.metadata.is_open(core) {
            Some(&mut self.metadata)
        } else if self.text_list.is_open(core) {
            Some(&mut self.text_list)
        } else {
            None
        }
    }

    pub(crate) fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        if !self.title_sent {
            cx.repaint
                .ctx()
                .send_viewport_cmd(ViewportCommand::Title(self.title.clone()));
            self.title_sent = true;
        }
        self.ime
            .take_events(ui, cx, &mut self.footer, self.grid.field_editor());
        let colors = cx.colors;
        let full = ui.max_rect();
        ui.painter().rect_filled(full, 0.0, colors.window_bg);
        let footer_height = Footer::height(ui);
        let footer_rect =
            Rect::from_min_max(pos2(full.left(), full.bottom() - footer_height), full.max);
        let mut middle =
            Rect::from_min_max(full.min, pos2(full.right(), footer_rect.top())).shrink(MARGIN);
        if self.tabs.len() > 1 {
            let tabs = Rect::from_min_size(middle.min, vec2(middle.width(), TAB_HEIGHT));
            self.tab_bar(ui, cx, tabs);
            middle.min.y = tabs.bottom() + MARGIN;
        }
        let [media, body] = self.main_split.show(middle, [2.0, 5.0]);
        #[expect(clippy::cast_precision_loss, reason = "a border of a few pixels")]
        let video_border = cx.core().editor.settings.ui.video_border_width as f32;
        if std::mem::take(&mut cx.core_mut().editor.fit_video_requested) {
            self.fit_video(
                cx,
                media.size(),
                video_border * Lines::of(ui.painter()).width(),
            );
        }
        let default = layout::video_16_9(media.size());
        let [video, audio] = self.media_split.show(media, default);
        bordered(
            ui,
            cx,
            &mut self.video,
            video,
            video_border,
            colors.window_fg,
        );
        bordered(ui, cx, &mut self.audio, audio, 1.0, colors.window_fg);
        bordered(ui, cx, &mut self.grid, body, 1.0, colors.grid_sep);
        let resize = std::mem::take(&mut cx.core_mut().editor.pane_resize_requested);
        if resize != PaneResize::default() {
            // the panes move from the next frame, as after a drag
            ui.ctx().request_repaint();
        }
        if resize.media != 0 {
            let sizes = self.main_split.nudge(resize.media);
            cx.core_mut()
                .editor
                .settings
                .edit(|s| s.ui.main_splitter_sizes = layout::format_sizes(sizes));
        }
        if resize.video != 0 {
            let sizes = self.media_split.nudge(resize.video);
            cx.core_mut()
                .editor
                .settings
                .edit(|s| s.ui.media_splitter_sizes = layout::format_sizes(sizes));
        }
        if let Some(sizes) = self.main_split.drag(ui, colors.grid_sep) {
            cx.core_mut()
                .editor
                .settings
                .edit(|s| s.ui.main_splitter_sizes = layout::format_sizes(sizes));
        }
        if let Some(sizes) = self.media_split.drag(ui, colors.grid_sep) {
            cx.core_mut()
                .editor
                .settings
                .edit(|s| s.ui.media_splitter_sizes = layout::format_sizes(sizes));
        }
        child(ui, cx, &mut self.footer, footer_rect);
        child(ui, cx, &mut self.which_key, middle);
        let core = &cx.session.core;
        if let Some(popup) = self.open_popup(core) {
            let width = layout::popup_rect(middle, 0.0).width() - 2.0 * POPUP_BORDER;
            let rect = layout::popup_rect(middle, popup.extra_height(width));
            // the popup is modal: the panes under it get no clicks
            ui.interact(rect, ui.scope_id().with("popup"), Sense::click_and_drag());
            ui.painter().rect(
                rect,
                0.0,
                colors.mode_overlay_bg,
                Stroke::new(POPUP_BORDER, colors.window_fg),
                StrokeKind::Inside,
            );
            child(ui, cx, popup, rect.shrink(POPUP_BORDER));
        }
        self.ime.place(ui, &self.footer, self.grid.field_editor());
    }

    /// Sizes the video pane to the shown picture (`:fit_video`) and saves
    /// the split, as a drag of the handle would.
    fn fit_video(&mut self, cx: &mut PaneCx<'_>, row: Vec2, border: f32) {
        let Some(aspect) = self.video.aspect else {
            cx.core_mut().editor.flash("No video is shown.");
            return;
        };
        let sizes = layout::video_fit(row, aspect, border, self.media_split.gap());
        self.media_split.set(sizes);
        cx.core_mut()
            .editor
            .settings
            .edit(|s| s.ui.media_splitter_sizes = layout::format_sizes(sizes));
    }

    fn tab_bar(&mut self, ui: &Ui, cx: &mut PaneCx<'_>, rect: Rect) {
        let colors = cx.colors;
        let ppp = ui.ctx().pixels_per_point();
        if self.tab_galleys.len() != self.tabs.len() || (self.tab_ppp - ppp).abs() > f32::EPSILON {
            let font = FontId::proportional(FONT_SIZE);
            self.tab_galleys.clear();
            self.tab_galleys.extend(self.tabs.iter().map(|label| {
                ui.painter()
                    .layout_no_wrap(label.clone(), font.clone(), colors.window_fg)
            }));
            self.tab_ppp = ppp;
        }
        let mut left = rect.left();
        for (index, galley) in self.tab_galleys.iter().enumerate() {
            let tab = Rect::from_min_size(
                pos2(left, rect.top()),
                vec2(galley.size().x + 2.0 * TAB_PADDING, rect.height()),
            );
            left = tab.right();
            let response = ui.interact(tab, ui.scope_id().with(("tab", index)), Sense::click());
            let active = self.active_tab == Some(index);
            if active {
                ui.painter().rect_filled(tab, 0.0, colors.grid_current_bg);
            } else if response.hovered() {
                ui.painter().rect_filled(tab, 0.0, colors.grid_hover_bg);
            }
            let pos = Align2::CENTER_CENTER
                .anchor_size(tab.center(), galley.size())
                .min;
            ui.painter()
                .galley(pos, Arc::clone(galley), colors.window_fg);
            if response.clicked() && !active {
                switch_tab(cx, index);
            }
        }
    }
}

/// Makes document `index` the active one, unless a popup is open: it
/// edits a copy of the active document's, which the switch would lose.
fn switch_tab(cx: &mut PaneCx<'_>, index: usize) {
    let core = cx.core_mut();
    if core.editor.modal.mode == VimMode::Overlay {
        core.editor.flash(TABS_REFUSED);
    } else if let Err(error) = core.documents.set_active(Some(index)) {
        core.editor.flash(error.to_string());
    }
    cx.touch(Topic::ALL);
}

/// Runs `pane`'s ui in `rect`.
fn child(ui: &mut Ui, cx: &mut PaneCx<'_>, pane: &mut (impl Pane + ?Sized), rect: Rect) {
    let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    pane.ui(&mut child, cx);
}

/// Runs `pane`'s ui inside a `width` border of `color` around `rect`.
fn bordered(
    ui: &mut Ui,
    cx: &mut PaneCx<'_>,
    pane: &mut impl Pane,
    rect: Rect,
    width: f32,
    color: eframe::egui::Color32,
) {
    let lines = Lines::of(ui.painter());
    if width > 0.0 {
        lines.outline(ui.painter(), rect, width, color);
    }
    child(ui, cx, pane, lines.inside(rect, width));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_shows_unsaved_changes_and_the_playhead() {
        let mut title = String::from("stale");
        write_title(&mut title, false, None);
        assert_eq!(title, "moosub");
        write_title(&mut title, true, Some(61_500));
        assert_eq!(title, "[+] moosub  00:01:01.500");
    }

    #[test]
    fn tabs_are_named_after_their_files() {
        let mut label = String::new();
        write_tab_label(&mut label, Some(Path::new("/subs/ep01.bsub")), false);
        assert_eq!(label, "ep01.bsub");
        write_tab_label(&mut label, None, true);
        assert_eq!(label, "[+] [No Name]");
    }
}
