//! The text list popup: the editor's overlay (`:help`, `:bindings`,
//! `:themes`, `:set`, problems, `:metadata`...), a title, a filtered list
//! of rows and a hint row. Port of `bubblesub2_qt/text_list_popup.py`
//! with the styles editor's `_title_label`, `_content_list` and
//! `_hint_label` it is built from, and of what `presenter.py`'s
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
use eframe::egui::{Color32, FontId, Galley, Rect, TextFormat, Ui, pos2, vec2};
use visub_core::changes::Topic;
use visub_core::editor::Overlay;
use visub_core::session::Core;

use crate::colors::ThemedColors;
use crate::pane::{Pane, PaneCx, PaneSetup, Popup};

/// The popup's font size (Python inherited the system's monospace).
const FONT_SIZE: f32 = 13.0;
/// The title's, the list's and the hint's padding (Python's `padding: 4px`).
const PADDING: f32 = 4.0;
/// The list's top and bottom border (Python's `2px solid window_fg`).
const LIST_BORDER: f32 = 2.0;

const HINT: &str = "j/k/gg/G:move  <pgup/dn>:page  /:filter  esc:close";
const HINT_ENTER: &str = "j/k/gg/G:move  <pgup/dn>:page  /:filter  enter:apply  esc:close";

fn font() -> FontId {
    FontId::monospace(FONT_SIZE)
}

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
            self.selected = None;
            return was_open;
        };
        let list = &overlay.list;
        let hint = if overlay.enter.is_some() {
            HINT_ENTER
        } else {
            HINT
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
            || self.rows != self.next_rows;
        if changed {
            self.open = true;
            overlay.title.clone_into(&mut self.title);
            list.filter_text.clone_into(&mut self.filter);
            self.filtering = list.filtering;
            self.hint = hint;
            self.selected = selected;
            std::mem::swap(&mut self.rows, &mut self.next_rows);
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

/// How many rows of `row_height` fit in `height`, at least one.
fn rows_that_fit(height: f32, row_height: f32) -> usize {
    if row_height <= 0.0 {
        return 1;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a screenful of rows, floored at 0 first"
    )]
    let rows = (height / row_height).max(0.0).floor() as usize;
    rows.max(1)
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
        Topic::MODE | Topic::INPUT | Topic::SETTINGS
    }

    fn refresh(&mut self, _topics: Topic, core: &Core) {
        if self.view.update(core.editor.overlay.as_ref()) {
            self.galleys = None;
        }
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        let colors = cx.colors;
        let rect = ui.max_rect();
        let Some(overlay) = cx.core().editor.overlay.as_ref() else {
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
        // the title bar: the window's colours swapped
        let title = Rect::from_min_size(
            rect.min,
            vec2(rect.width(), galleys.title.size().y + 2.0 * PADDING),
        );
        painter.rect_filled(title, 0.0, colors.window_fg);
        painter.galley(
            title.min + vec2(PADDING, PADDING),
            Arc::clone(&galleys.title),
            colors.window_bg,
        );
        // the hint bar, styled as the footer
        let hint_height = galleys.hint.size().y + 2.0 * PADDING;
        let hint = Rect::from_min_max(pos2(rect.left(), rect.bottom() - hint_height), rect.max);
        painter.rect_filled(hint, 0.0, colors.footer_bg);
        painter.galley(
            hint.min + vec2(PADDING, PADDING),
            Arc::clone(&galleys.hint),
            colors.footer_fg,
        );
        // the list between, bordered above and below
        let list = Rect::from_min_max(
            pos2(rect.left(), title.bottom()),
            pos2(rect.right(), hint.top()),
        );
        let border =
            |y: f32| Rect::from_min_size(pos2(list.left(), y), vec2(list.width(), LIST_BORDER));
        painter.rect_filled(border(list.top()), 0.0, colors.window_fg);
        painter.rect_filled(border(list.bottom() - LIST_BORDER), 0.0, colors.window_fg);
        let content = list.shrink2(vec2(PADDING, LIST_BORDER + PADDING));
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
        let Some(overlay) = cx.core_mut().editor.overlay.as_mut() else {
            return;
        };
        if overlay.list.visible_rows != fit || skip > 0 {
            overlay.list.visible_rows = fit;
            overlay.list.viewport_offset += skip;
            cx.touch(Topic::MODE);
            cx.repaint.now();
        }
    }
}

impl Popup for TextListPopup {
    fn is_open(&self, core: &Core) -> bool {
        core.editor.overlay.is_some()
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use eframe::egui::{Context, RawInput};
    use visub_core::app_setup::load_bundled_keymap;
    use visub_core::cmd::{Registry, builtin};
    use visub_core::session::Session;
    use visub_core::settings::{Settings, SettingsStore};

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
            editor.keymap = Rc::new(load_bundled_keymap(&registry).0);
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
            self.popup.refresh(Topic::INPUT, &self.session.core);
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
            self.popup.refresh(Topic::INPUT, &self.session.core);
        }

        fn list(&self) -> &visub_core::list_popup::ListPopup {
            &self.session.core.editor.overlay.as_ref().unwrap().list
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
        fixture.popup.refresh(Topic::MODE, &fixture.session.core);
        assert_eq!(fixture.popup.view.hint, HINT_ENTER);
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

    #[test]
    fn only_so_many_fit() {
        assert_eq!(rows_that_fit(100.0, 20.0), 5);
        assert_eq!(rows_that_fit(10.0, 20.0), 1);
        assert_eq!(rows_that_fit(100.0, 0.0), 1);
    }
}
