//! The text list popup: the editor's overlay (`:help`, `:bindings`,
//! `:themes`, `:set`, problems, `:metadata`...), a title, a filtered list
//! of rows and a hint row. The styles editor's title label, content list
//! and `_hint_label` it is built from, and of what `presenter.py`'s
//! `_build_text_list_view` made of the overlay.
//!
//! Display only, as Python's: the keys go to the core, which moves the
//! selection and scrolls; the popup feeds back how many rows fit
//! (`visible_rows`), so a page is a page.
//!
//! Differences from Python: a row too long for the popup is wrapped by
//! egui's layout rather than by the core (`_wrap_row`), without the
//! bindings' continuation indent; the hint is one of two, since the
//! core's overlay knows only whether `<enter>` runs a command, not its
//! kind.

use std::sync::Arc;

use eframe::egui::text::LayoutJob;
use eframe::egui::{Color32, Galley, Rect, TextFormat, Ui, pos2, vec2};
use moosub_core::changes::Topic;
use moosub_core::editor::Overlay;
use moosub_core::overlay::PopupState;
use moosub_core::session::Core;

use crate::colors::ThemedColors;
use crate::editors::list_frame::{PADDING, font, paint_frame, rows_that_fit};
use crate::pane::{Pane, PaneCx, PaneSetup, Popup};

const HINT: &str = "j/k/gg/G:move  <pgup/dn>:page  /:filter  esc:close";
const HINT_ENTER: &str = "j/k/gg/G:move  <pgup/dn>:page  /:filter  enter:apply  esc:close";

/// What the popup shows of the overlay, kept between refreshes so one
/// that changes nothing (a flash, the cursor) lays nothing out again.
#[derive(Debug, Default)]
struct ListView {
    open: bool,
    /// The overlay's title and filter, as last shown.
    title: String,
    filter: String,
    filtering: bool,
    hint: &'static str,
    /// The overlay's rows shown, from the top: the visible ones and one
    /// more, to know when they overflow.
    rows: Vec<usize>,
    /// The text of each of `rows`, as last shown: a command may rewrite a
    /// row in place (`:theme` and `:audio_device` move the `*` mark).
    texts: Vec<String>,
    /// Which of `rows` is selected.
    selected: Option<usize>,
    /// The next `rows`, swapped in when they differ.
    next_rows: Vec<usize>,
}

impl ListView {
    /// Takes in `overlay`; whether anything shown changed.
    fn update(&mut self, overlay: Option<&Overlay>) -> bool {
        let Some(overlay) = overlay else {
            let was_open = self.open;
            self.open = false;
            self.rows.clear();
            self.texts.clear();
            self.selected = None;
            return was_open;
        };
        let list = &overlay.list;
        let hint = match overlay.popup.as_ref().and_then(PopupState::hint) {
            Some(hint) => hint,
            None if overlay.enter.is_some() => HINT_ENTER,
            None => HINT,
        };
        let row_selected = list.selected_row(&overlay.rows);
        let mut selected = None;
        self.next_rows.clear();
        let shown = list.visible(&overlay.rows).skip(list.viewport_offset);
        for index in shown.take(list.visible_rows.max(1) + 1) {
            if Some(index) == row_selected {
                selected = Some(self.next_rows.len());
            }
            self.next_rows.push(index);
        }
        let changed = !self.open
            || self.title != overlay.title
            || self.filter != list.filter_text
            || self.filtering != list.filtering
            || self.hint != hint
            || self.selected != selected
            || self.rows != self.next_rows
            || !self
                .next_rows
                .iter()
                .map(|&index| overlay.rows[index].as_str())
                .eq(self.texts.iter().map(String::as_str));
        if changed {
            self.open = true;
            overlay.title.clone_into(&mut self.title);
            list.filter_text.clone_into(&mut self.filter);
            self.filtering = list.filtering;
            self.hint = hint;
            self.selected = selected;
            std::mem::swap(&mut self.rows, &mut self.next_rows);
            self.texts.resize_with(self.rows.len(), String::new);
            for (text, &index) in self.texts.iter_mut().zip(&self.rows) {
                overlay.rows[index].clone_into(text);
            }
        }
        changed
    }

    /// The title bar's text: the overlay's title, then the filter.
    fn title_text(&self) -> String {
        if self.filtering || !self.filter.is_empty() {
            format!("{}  /{}", self.title, self.filter)
        } else {
            self.title.clone()
        }
    }
}

/// The texts laid out for one width, scale and theme.
#[derive(Debug)]
struct Galleys {
    pixels_per_point: f32,
    width: f32,
    /// The colours baked into the galleys.
    colors: [Color32; 3],
    title: Arc<Galley>,
    hint: Arc<Galley>,
    rows: Vec<Arc<Galley>>,
    /// One row's height, for how many fit.
    row_height: f32,
}

impl Galleys {
    fn is_fresh(&self, ui: &Ui, colors: &ThemedColors, width: f32) -> bool {
        (self.pixels_per_point - ui.ctx().pixels_per_point()).abs() <= f32::EPSILON
            && (self.width - width).abs() <= f32::EPSILON
            && self.colors == baked_colors(colors)
    }
}

fn baked_colors(colors: &ThemedColors) -> [Color32; 3] {
    [colors.window_fg, colors.window_bg, colors.footer_fg]
}

/// The text list popup, open while the editor has an overlay.
#[derive(Debug, Default)]
pub(crate) struct TextListPopup {
    view: ListView,
    /// `None` when stale.
    galleys: Option<Galleys>,
}

impl TextListPopup {
    pub(crate) fn new(setup: &mut PaneSetup<'_>) -> Self {
        let mut popup = Self::default();
        popup.refresh(Topic::ALL, setup.core);
        popup
    }

    fn lay_out(&self, ui: &Ui, colors: &ThemedColors, width: f32, overlay: &Overlay) -> Galleys {
        let inside = (width - 2.0 * PADDING).max(1.0);
        let layout = |text: String, color: Color32| {
            let mut job = LayoutJob::single_section(text, TextFormat::simple(font(), color));
            job.wrap.max_width = inside;
            ui.painter().layout_job(job)
        };
        let rows = self.view.rows.iter().enumerate().map(|(index, &row)| {
            let color = if Some(index) == self.view.selected {
                colors.window_bg
            } else {
                colors.window_fg
            };
            layout(overlay.rows[row].clone(), color)
        });
        Galleys {
            pixels_per_point: ui.ctx().pixels_per_point(),
            width,
            colors: baked_colors(colors),
            title: layout(self.view.title_text(), colors.window_bg),
            hint: layout(self.view.hint.to_owned(), colors.footer_fg),
            rows: rows.collect(),
            row_height: ui.fonts_mut(|fonts| fonts.row_height(&font())),
        }
    }
}

/// How many of the rows `heights` tall to scroll past so that the
/// `selected` one and `margin` rows after it (as many as there are) fit
/// in `height`; never past the selected one
/// (`_scroll_wrapped_list_into_view`).
fn rows_to_skip(
    heights: impl ExactSizeIterator<Item = f32> + Clone,
    selected: usize,
    margin: usize,
    height: f32,
) -> usize {
    let last = (selected + margin).min(heights.len().saturating_sub(1));
    let total: f32 = heights.clone().take(last + 1).sum();
    let mut skip = 0;
    let mut used = total;
    for row in heights.take(selected) {
        if used <= height {
            break;
        }
        used -= row;
        skip += 1;
    }
    skip
}

impl Pane for TextListPopup {
    fn topics(&self) -> Topic {
        Topic::OVERLAY | Topic::SETTINGS
    }

    fn refresh(&mut self, _topics: Topic, core: &Core) {
        if self.view.update(core.editor.modal.overlay.as_ref()) {
            self.galleys = None;
        }
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        let colors = cx.colors;
        let rect = ui.max_rect();
        let Some(overlay) = cx.core().editor.modal.overlay.as_ref() else {
            return;
        };
        if !self
            .galleys
            .as_ref()
            .is_some_and(|galleys| galleys.is_fresh(ui, colors, rect.width()))
        {
            self.galleys = Some(self.lay_out(ui, colors, rect.width(), overlay));
        }
        let Some(galleys) = &self.galleys else {
            return;
        };
        let painter = ui.painter_at(rect);
        let content = paint_frame(&painter, colors, rect, &galleys.title, &galleys.hint);
        let content_painter = painter.with_clip_rect(content);
        let height = |row: &Arc<Galley>| row.size().y.max(galleys.row_height);
        let mut y = content.top();
        for (index, row) in galleys.rows.iter().enumerate() {
            if y >= content.bottom() {
                break;
            }
            let selected = Some(index) == self.view.selected;
            let color = if selected {
                let band = Rect::from_min_size(
                    pos2(content.left(), y),
                    vec2(content.width(), height(row)),
                );
                content_painter.rect_filled(band, 0.0, colors.lane_edge_current);
                colors.window_bg
            } else {
                colors.window_fg
            };
            content_painter.galley(pos2(content.left(), y), Arc::clone(row), color);
            y += height(row);
        }
        // tell the core how many rows fit, so its pages and scrolloff
        // match; and when wrapped rows push the selection (or its
        // scrolloff) out, scroll in one step
        let fit = rows_that_fit(content.height(), galleys.row_height);
        let margin = usize::try_from(cx.core().editor.settings.scrolloff)
            .unwrap_or(0)
            .min(fit.saturating_sub(1) / 2);
        let skip = self.view.selected.map_or(0, |selected| {
            rows_to_skip(
                galleys.rows.iter().map(height),
                selected,
                margin,
                content.height(),
            )
        });
        let Some(overlay) = cx.core_mut().editor.modal.overlay.as_mut() else {
            return;
        };
        if overlay.list.visible_rows != fit || skip > 0 {
            overlay.list.visible_rows = fit;
            overlay.list.viewport_offset += skip;
            cx.touch(Topic::OVERLAY);
            cx.repaint.now();
        }
    }
}

impl Popup for TextListPopup {
    fn is_open(&self, core: &Core) -> bool {
        core.editor.modal.overlay.is_some()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use eframe::egui::{Context, RawInput};
    use moosub_core::app_setup::load_bundled_keymap;
    use moosub_core::cmd::{Registry, builtin};
    use moosub_core::session::Session;
    use moosub_core::settings::{Settings, SettingsStore};

    use super::*;
    use crate::keys::press;
    use crate::pane::Repaint;

    struct Fixture {
        session: Session,
        registry: Registry,
        colors: ThemedColors,
        ctx: Context,
        popup: TextListPopup,
    }

    impl Fixture {
        /// An editor showing an overlay of `rows`.
        fn new(rows: &[&str]) -> Self {
            let mut session = Session::new(Core::new(SettingsStore::new(Settings::default())));
            let mut registry = Registry::new();
            builtin::register(&mut registry).unwrap();
            let editor = &mut session.core.editor;
            editor.keymap = Arc::new(load_bundled_keymap(&registry).0);
            let rows = rows.iter().map(|&row| row.to_owned()).collect();
            editor.enter_overlay_mode(Overlay::new("Title".to_owned(), rows));
            let colors = ThemedColors::new(&session.core.editor.settings.palette.ui);
            let mut popup = TextListPopup::default();
            popup.refresh(Topic::ALL, &session.core);
            Self {
                session,
                registry,
                colors,
                ctx: Context::default(),
                popup,
            }
        }

        fn press(&mut self, keys: &[&str]) {
            for key in keys {
                press(&mut self.session.core, &self.registry, key);
            }
            self.popup.refresh(Topic::ALL, &self.session.core);
        }

        /// Paints a frame in a popup `size` big, then refreshes as the
        /// window would after it.
        fn frame(&mut self, width: f32, height: f32) {
            let repaint = Repaint::new(self.ctx.clone());
            let mut output = self.ctx.run_ui(RawInput::default(), |ui| {
                let mut cx = PaneCx {
                    session: &mut self.session,
                    registry: &self.registry,
                    colors: &self.colors,
                    repaint: &repaint,
                };
                let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(width, height));
                let mut child = ui.new_child(eframe::egui::UiBuilder::new().max_rect(rect));
                self.popup.ui(&mut child, &mut cx);
            });
            output.textures_delta.clear();
            self.popup.refresh(Topic::ALL, &self.session.core);
        }

        fn list(&self) -> &moosub_core::list_popup::ListPopup {
            &self
                .session
                .core
                .editor
                .modal
                .overlay
                .as_ref()
                .unwrap()
                .list
        }
    }

    fn rows(count: usize) -> Vec<String> {
        (0..count).map(|index| format!("row {index}")).collect()
    }

    #[test]
    fn it_shows_the_rows_from_the_scroll_position_with_the_selection() {
        let names = rows(30);
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut fixture = Fixture::new(&names);
        assert_eq!(fixture.popup.view.title_text(), "Title");
        assert_eq!(fixture.popup.view.hint, HINT);
        assert_eq!(fixture.popup.view.rows.len(), 11);
        assert_eq!(fixture.popup.view.selected, Some(0));
        fixture.press(&["j", "j"]);
        assert_eq!(fixture.popup.view.selected, Some(2));
    }

    #[test]
    fn the_filter_shows_in_the_title_and_narrows_the_rows() {
        let mut fixture = Fixture::new(&["apple", "banana", "apricot"]);
        fixture.press(&["/", "a", "p"]);
        assert_eq!(fixture.popup.view.title_text(), "Title  /ap");
        assert_eq!(fixture.popup.view.rows, [0, 2]);
    }

    #[test]
    fn it_tells_the_core_how_many_rows_fit() {
        let names = rows(100);
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut fixture = Fixture::new(&names);
        fixture.frame(400.0, 300.0);
        let fit = fixture.list().visible_rows;
        assert!(fit > 5 && fit < 30, "{fit}");
        assert_eq!(fixture.popup.view.rows.len(), fit + 1);
        // a page down moves by what fits
        fixture.press(&["<pagedown>"]);
        assert!(fixture.list().selected_index >= fit - 1);
        fixture.frame(400.0, 600.0);
        assert!(fixture.list().visible_rows > fit);
    }

    #[test]
    fn wrapped_rows_scroll_in_one_step_to_keep_the_selection_in_view() {
        let long = "word ".repeat(40);
        let names: Vec<&str> = std::iter::repeat_n(long.as_str(), 20).collect();
        let mut fixture = Fixture::new(&names);
        fixture.frame(200.0, 300.0);
        let fit = fixture.list().visible_rows;
        for _ in 0..fit - 1 {
            fixture.press(&["j"]);
        }
        fixture.frame(200.0, 300.0);
        let list = fixture.list();
        let offset = list.viewport_offset;
        assert!(offset > 0, "{list:?}");
        // the next frame finds it in view, with its scrolloff
        fixture.frame(200.0, 300.0);
        let list = fixture.list();
        assert_eq!(list.viewport_offset, offset);
        assert_eq!(
            fixture.popup.view.selected,
            Some(list.selected_index - list.viewport_offset)
        );
    }

    #[test]
    fn the_themes_hint_says_enter_applies() {
        let mut fixture = Fixture::new(&["x"]);
        let editor = &mut fixture.session.core.editor;
        editor.enter_overlay_mode(
            Overlay::new("Themes".to_owned(), vec!["dark".to_owned()]).on_enter("theme"),
        );
        fixture.popup.refresh(Topic::OVERLAY, &fixture.session.core);
        assert_eq!(fixture.popup.view.hint, HINT_ENTER);
    }

    #[test]
    fn a_row_rewritten_in_place_is_laid_out_again() {
        let mut fixture = Fixture::new(&["* a", "  b"]);
        fixture.frame(300.0, 300.0);
        assert!(fixture.popup.galleys.is_some());
        let overlay = fixture.session.core.editor.modal.overlay.as_mut().unwrap();
        overlay.rows[0].replace_range(..1, " ");
        overlay.rows[1].replace_range(..1, "*");
        fixture.popup.refresh(Topic::OVERLAY, &fixture.session.core);
        assert!(fixture.popup.galleys.is_none());
    }

    #[test]
    fn closing_it_empties_the_view() {
        let mut fixture = Fixture::new(&["x"]);
        fixture.press(&["<esc>"]);
        assert!(!fixture.popup.is_open(&fixture.session.core));
        assert!(fixture.popup.view.rows.is_empty());
    }

    #[test]
    fn a_refresh_that_changes_nothing_keeps_the_layout() {
        let mut fixture = Fixture::new(&["a", "b"]);
        fixture.frame(300.0, 300.0);
        let title = Arc::clone(&fixture.popup.galleys.as_ref().unwrap().title);
        fixture.popup.refresh(Topic::FLASH, &fixture.session.core);
        fixture.frame(300.0, 300.0);
        let galleys = fixture.popup.galleys.as_ref().expect("kept");
        assert!(Arc::ptr_eq(&title, &galleys.title));
        fixture.press(&["j"]);
        assert!(fixture.popup.galleys.is_none());
    }

    #[test]
    fn it_skips_rows_until_the_selection_and_its_margin_fit() {
        let rows = [10.0, 30.0, 30.0, 10.0, 10.0];
        let skip =
            |selected, margin, height| rows_to_skip(rows.iter().copied(), selected, margin, height);
        assert_eq!(skip(1, 0, 40.0), 0);
        assert_eq!(skip(2, 0, 40.0), 2);
        assert_eq!(skip(2, 1, 50.0), 2);
        assert_eq!(skip(2, 1, 70.0), 1);
        // a selection taller than the list still goes to the top
        assert_eq!(skip(1, 0, 5.0), 1);
    }
}
