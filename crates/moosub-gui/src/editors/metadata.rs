//! The metadata editor popup (`:metadata`): port of
//! `bubblesub2_qt/metadata_editor.py`, with what `presenter.py`'s
//! `_build_metadata_edit_view` made of the popup's state.
//!
//! Display only, as Python's: the state (a working copy of Script Info,
//! the field being typed, the field being added) and every key are the
//! core's (`PopupState::MetadataEdit`, `input::popup::metadata`). The
//! popup paints a row per field from the scroll position, `name: value`
//! with the names padded to the longest, the field being typed with its
//! line and a block cursor, then the `new field name:` row while one is
//! being added, and feeds back how many rows fit (`visible_rows`).
//!
//! Differences from Python: the row being typed shows its
//! `mode_op_pending_bg` band over the selection's (Qt's selection
//! highlight covered the item's background, so it never showed).

use std::fmt::Write as _;
use std::sync::Arc;

use eframe::egui::text::LayoutJob;
use eframe::egui::{Color32, Galley, Rect, TextFormat, Ui, pos2, vec2};
use moosub_core::changes::Topic;
use moosub_core::command_line::CommandLineState;
use moosub_core::editor::Overlay;
use moosub_core::metadata_page::{MetadataPage, TITLE};
use moosub_core::overlay::PopupState;
use moosub_core::session::Core;

use crate::colors::ThemedColors;
use crate::editors::list_frame::{PADDING, font, paint_frame, rows_that_fit};
use crate::pane::{Pane, PaneCx, PaneSetup, Popup};

const HINT: &str = "j/k/tab:field  enter:edit  a:add field  dd/x:remove custom field  \
                    w:commit  esc:cancel";
/// Where the line being typed has its cursor (Python's `_CURSOR_GLYPH`).
const CURSOR_GLYPH: char = '\u{2588}';

/// The open metadata popup's state and list, if it is open.
fn metadata_page(core: &Core) -> Option<(&Overlay, &MetadataPage)> {
    let overlay = core.editor.modal.overlay.as_ref()?;
    match overlay.popup.as_ref()? {
        PopupState::MetadataEdit(page) => Some((overlay, page)),
        _ => None,
    }
}

/// `line`'s text with the cursor glyph at its cursor (`_with_cursor`).
fn push_with_cursor(out: &mut String, line: &CommandLineState) {
    let buffer = line.buffer();
    let (before, after) = buffer.split_at(line.cursor().min(buffer.len()));
    out.push_str(before);
    out.push(CURSOR_GLYPH);
    out.push_str(after);
}

/// The slot `at` of `rows`, cleared, made if missing.
fn slot(rows: &mut Vec<String>, at: usize) -> &mut String {
    if rows.len() <= at {
        rows.resize_with(at + 1, String::new);
    }
    let row = &mut rows[at];
    row.clear();
    row
}

/// What the popup shows of the core's state, kept between refreshes so
/// one that changes nothing lays nothing out again.
#[derive(Debug, Default)]
struct MetadataView {
    open: bool,
    /// The rows shown, from the scroll position.
    rows: Vec<String>,
    /// Which of `rows` is the selected field, and which is being typed.
    selected: Option<usize>,
    typing: Option<usize>,
    /// The next `rows`, swapped in when they differ.
    next_rows: Vec<String>,
}

impl MetadataView {
    /// Takes in the core's popup; whether anything shown changed.
    fn update(&mut self, core: &Core) -> bool {
        let Some((overlay, page)) = metadata_page(core) else {
            let was_open = self.open;
            self.open = false;
            self.rows.clear();
            self.selected = None;
            self.typing = None;
            return was_open;
        };
        // the overlay's rows are the page's field names, kept in step
        let names = &overlay.rows;
        let width = names.iter().map(|name| name.chars().count()).max();
        let width = width.unwrap_or(0);
        let list = &overlay.list;
        let (mut selected, mut typing) = (None, None);
        // the rows that fit and one more, as Qt's list clipped the rest
        let shown = names
            .iter()
            .enumerate()
            .skip(list.viewport_offset)
            .take(list.visible_rows.max(1) + 1);
        let mut count = 0;
        for (at, name) in shown {
            let row = slot(&mut self.next_rows, count);
            // a `String` takes any width
            let _ = write!(row, "{name:<width$}: ");
            match page.entry.as_ref().filter(|(field, _)| field == name) {
                Some((_, line)) => {
                    push_with_cursor(row, line);
                    typing = Some(count);
                }
                None => row.push_str(page.value(name)),
            }
            if at == list.selected_index {
                selected = Some(count);
            }
            count += 1;
        }
        if let Some(line) = page.adding.as_ref() {
            let row = slot(&mut self.next_rows, count);
            row.push_str("new field name: ");
            push_with_cursor(row, line);
            count += 1;
        }
        self.next_rows.truncate(count);
        let changed = !self.open
            || self.selected != selected
            || self.typing != typing
            || self.rows != self.next_rows;
        if changed {
            self.open = true;
            self.selected = selected;
            self.typing = typing;
            std::mem::swap(&mut self.rows, &mut self.next_rows);
        }
        changed
    }
}

/// The texts laid out for one width and scale, in
/// [`Color32::PLACEHOLDER`], so a theme or the selection moving paints
/// them anew without laying them out.
#[derive(Debug)]
struct Galleys {
    pixels_per_point: f32,
    width: f32,
    title: Arc<Galley>,
    hint: Arc<Galley>,
    rows: Vec<Arc<Galley>>,
    /// One row's height, for how many fit.
    row_height: f32,
}

impl Galleys {
    fn is_fresh(&self, ui: &Ui, width: f32) -> bool {
        (self.pixels_per_point - ui.ctx().pixels_per_point()).abs() <= f32::EPSILON
            && (self.width - width).abs() <= f32::EPSILON
    }
}

/// The metadata editor popup, open while the core's popup is
/// `MetadataEdit`.
#[derive(Debug, Default)]
pub(crate) struct MetadataEditor {
    view: MetadataView,
    /// `None` when stale.
    galleys: Option<Galleys>,
}

impl MetadataEditor {
    pub(crate) fn new(setup: &mut PaneSetup<'_>) -> Self {
        let mut editor = Self::default();
        editor.refresh(Topic::ALL, setup.core);
        editor
    }

    fn lay_out(&self, ui: &Ui, width: f32) -> Galleys {
        let layout = |text: &str, wrap: f32| {
            let format = TextFormat::simple(font(), Color32::PLACEHOLDER);
            let mut job = LayoutJob::single_section(text.to_owned(), format);
            job.wrap.max_width = wrap;
            ui.painter().layout_job(job)
        };
        let rows = self.view.rows.iter();
        Galleys {
            pixels_per_point: ui.ctx().pixels_per_point(),
            width,
            title: layout(TITLE, f32::INFINITY),
            // the hint wraps, as Qt's label did; the rows don't
            hint: layout(HINT, (width - 2.0 * PADDING).max(1.0)),
            rows: rows.map(|row| layout(row, f32::INFINITY)).collect(),
            row_height: ui.fonts_mut(|fonts| fonts.row_height(&font())),
        }
    }

    /// Paints the rows into `content`, the selected one on the selection
    /// band, the one being typed on the pending operator's.
    fn paint_rows(&self, ui: &Ui, colors: &ThemedColors, content: Rect, galleys: &Galleys) {
        let painter = ui.painter_at(content);
        let mut y = content.top();
        for (at, row) in galleys.rows.iter().enumerate() {
            if y >= content.bottom() {
                break;
            }
            let height = row.size().y.max(galleys.row_height);
            let band = Rect::from_min_size(pos2(content.left(), y), vec2(content.width(), height));
            let color = if Some(at) == self.view.typing {
                painter.rect_filled(band, 0.0, colors.mode_op_pending_bg);
                colors.window_fg
            } else if Some(at) == self.view.selected {
                painter.rect_filled(band, 0.0, colors.lane_edge_current);
                colors.window_bg
            } else {
                colors.window_fg
            };
            painter.galley(band.min, Arc::clone(row), color);
            y += height;
        }
    }
}

impl Pane for MetadataEditor {
    fn topics(&self) -> Topic {
        Topic::OVERLAY | Topic::DOCUMENT
    }

    fn refresh(&mut self, _topics: Topic, core: &Core) {
        if self.view.update(core) {
            self.galleys = None;
        }
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        if !self.view.open {
            return;
        }
        let colors = cx.colors;
        let rect = ui.max_rect();
        if !self
            .galleys
            .as_ref()
            .is_some_and(|galleys| galleys.is_fresh(ui, rect.width()))
        {
            self.galleys = Some(self.lay_out(ui, rect.width()));
        }
        let Some(galleys) = &self.galleys else {
            return;
        };
        let painter = ui.painter_at(rect);
        let content = paint_frame(&painter, colors, rect, &galleys.title, &galleys.hint);
        self.paint_rows(ui, colors, content, galleys);
        // tell the core how many rows fit, so its pages and scrolloff match
        let fit = rows_that_fit(content.height(), galleys.row_height);
        let scrolloff = usize::try_from(cx.core().editor.settings.scrolloff).unwrap_or(0);
        let Some(overlay) = cx.core_mut().editor.modal.overlay.as_mut() else {
            return;
        };
        if overlay.list.visible_rows != fit {
            overlay.list.visible_rows = fit;
            let count = overlay.rows.len();
            overlay.list.scroll_to_selected(count, scrolloff);
            cx.touch(Topic::OVERLAY);
            cx.repaint.now();
        }
    }
}

impl Popup for MetadataEditor {
    fn is_open(&self, core: &Core) -> bool {
        metadata_page(core).is_some()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use eframe::egui::{Context, RawInput};
    use moosub_core::app_setup::load_bundled_keymap;
    use moosub_core::cmd::{Registry, builtin, ex};
    use moosub_core::document::Document;
    use moosub_core::input::dispatch_key;
    use moosub_core::session::Session;
    use moosub_core::settings::{Settings, SettingsStore};

    use super::*;
    use crate::pane::Repaint;

    struct Fixture {
        session: Session,
        registry: Registry,
        colors: ThemedColors,
        ctx: Context,
        editor: MetadataEditor,
    }

    impl Fixture {
        /// The popup open on Script Info `info`.
        fn new(info: &[(&str, &str)]) -> Self {
            let store = SettingsStore::new(Settings::default());
            let mut session = Session::new(Core::new(store));
            let mut registry = Registry::new();
            builtin::register(&mut registry).unwrap();
            session.core.editor.keymap = Arc::new(load_bundled_keymap(&registry).0);
            session.core.open(Document::default());
            let open = session.core.documents.active_mut().unwrap();
            for (key, value) in info {
                open.document.script_info.insert(key, (*value).to_owned());
            }
            ex::execute(&mut session.core, &registry, "metadata").unwrap();
            let colors = ThemedColors::new(&session.core.editor.settings.palette.ui);
            let editor = MetadataEditor::new(&mut PaneSetup {
                core: &mut session.core,
                buses: &mut session.buses,
                repaint: Repaint::new(Context::default()),
                render_state: None,
            });
            Self {
                session,
                registry,
                colors,
                ctx: Context::default(),
                editor,
            }
        }

        fn press(&mut self, keys: &[&str]) {
            for key in keys {
                dispatch_key(&mut self.session.core, &self.registry, key).unwrap();
            }
            self.editor.refresh(Topic::ALL, &self.session.core);
        }

        fn frame(&mut self, height: f32) {
            let repaint = Repaint::new(self.ctx.clone());
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, height))),
                ..RawInput::default()
            };
            let mut output = self.ctx.run_ui(input, |ui| {
                let mut cx = PaneCx {
                    session: &mut self.session,
                    registry: &self.registry,
                    colors: &self.colors,
                    repaint: &repaint,
                };
                self.editor.ui(ui, &mut cx);
            });
            // nothing uploads the font atlas, so drop it as a renderer would
            output.textures_delta.clear();
            self.editor.refresh(Topic::ALL, &self.session.core);
        }

        fn overlay(&self) -> &Overlay {
            self.session.core.editor.modal.overlay.as_ref().unwrap()
        }
    }

    #[test]
    fn it_shows_each_field_padded_with_its_value() {
        let fixture = Fixture::new(&[("Title", "Example"), ("Video File", "01.mp4")]);
        let view = &fixture.editor.view;
        assert_eq!(view.rows[0], "Title                : Example");
        assert_eq!(view.rows[1], "ScriptType           : ");
        assert_eq!(view.rows[8], "Video File           : 01.mp4");
        assert_eq!((view.selected, view.typing), (Some(0), None));
        assert!(fixture.editor.is_open(&fixture.session.core));
    }

    #[test]
    fn the_field_being_typed_shows_its_line_and_cursor() {
        let mut fixture = Fixture::new(&[("Title", "ab")]);
        fixture.press(&["<enter>", "<left>"]);
        let view = &fixture.editor.view;
        assert_eq!(view.rows[0], "Title                : a\u{2588}b");
        assert_eq!(view.typing, Some(0));
    }

    #[test]
    fn a_field_being_added_shows_its_name_last() {
        let mut fixture = Fixture::new(&[]);
        fixture.press(&["a", "K"]);
        let view = &fixture.editor.view;
        assert_eq!(view.rows.last().unwrap(), "new field name: K\u{2588}");
        assert_eq!(view.rows.len(), 9);
    }

    #[test]
    fn it_tells_the_core_how_many_rows_fit_and_scrolls_from_there() {
        let mut fixture = Fixture::new(&[]);
        fixture.frame(160.0);
        let fit = fixture.overlay().list.visible_rows;
        assert!((1..8).contains(&fit), "{fit} rows fit");
        fixture.press(&["G"]);
        let overlay = fixture.overlay();
        let offset = overlay.list.viewport_offset;
        assert!(offset > 0);
        let view = &fixture.editor.view;
        assert!(view.rows[0].starts_with(overlay.rows[offset].as_str()));
        assert!(view.rows.len() <= fit + 1);
    }

    #[test]
    fn a_refresh_that_changes_nothing_keeps_the_layout() {
        let mut fixture = Fixture::new(&[]);
        fixture.frame(400.0);
        let title = Arc::clone(&fixture.editor.galleys.as_ref().unwrap().title);
        fixture.editor.refresh(Topic::FLASH, &fixture.session.core);
        let galleys = fixture.editor.galleys.as_ref().expect("kept");
        assert!(Arc::ptr_eq(&title, &galleys.title));
    }

    #[test]
    fn closing_it_empties_the_view() {
        let mut fixture = Fixture::new(&[]);
        fixture.press(&["<esc>"]);
        assert!(!fixture.editor.is_open(&fixture.session.core));
        assert!(fixture.editor.view.rows.is_empty());
        assert!(fixture.editor.galleys.is_none());
    }
}
