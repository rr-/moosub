//! The styles editor popup (`:styles`): port of
//! `bubblesub2_qt/styles_editor.py` and `style_preview.py`.
//!
//! Two pages, as in Python: the list of styles, and one style's fields
//! over a live preview. Their state and keys are the core's
//! ([`PopupState`], `input::popup`: `a`, `x`, `D`, `J`, `K`, `r`,
//! `<enter>`, `<tab>`, `<c-a>`, `h`/`s`/`v`/`o`, `w`...), so the popup
//! works from the keyboard alone; the pane only paints that state, and
//! the mouse is an extra (a click selects, a double-click is `<enter>`).
//!
//! Differences from Python: `y`, `p` and `P` (yank and paste a style)
//! wait for the core's `style_yank` and `style_paste`. The preview is
//! drawn by libass, see [`preview`].

mod families;
mod model;
pub(crate) mod preview;

use std::fmt::Write as _;

use eframe::egui::{Align2, Color32, FontId, Rect, Sense, Stroke, TextStyle, Ui, pos2, vec2};
use moosub_core::ass::{ass_color_opacity_percent, ass_color_to_rgb_hex};
use moosub_core::changes::Topic;
use moosub_core::input::dispatch_key;
use moosub_core::overlay::PopupState;
use moosub_core::session::Core;
use moosub_core::style_edit::EditPage;
use moosub_core::style_edit::{Field, Kind};

use crate::colors::ThemedColors;
use crate::pane::{Pane, PaneCx, PaneSetup, Popup};
use families::Families;
use model::{colour_of, parse_hex};
use preview::{Preview, strip_height};

const PAD: f32 = 4.0;
const LINE: f32 = 2.0;
const LABEL_WIDTH: f32 = 130.0;

const LIST_HINT: &str = "j/k: move  a: add  x: delete  D: duplicate  y/p: yank/paste  J/K: reorder  r: rename  <enter>: edit  <esc>: close";
const EDIT_HINT: &str = "j/k <tab>: field  <enter>: type  <c-a>/<c-x>: nudge  h s v o / H S V O: colour  w: save  <esc>: back";
const TYPING_HINT: &str = "<enter>: set the field  <esc>: leave it as it was";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    List,
    Edit,
}

fn page(core: &Core) -> Option<Page> {
    match core.editor.modal.overlay.as_ref()?.popup.as_ref()? {
        PopupState::StylesList { .. } => Some(Page::List),
        PopupState::StyleEdit(_) => Some(Page::Edit),
        PopupState::MetadataEdit(_) | PopupState::Conflicts => None,
    }
}

/// The styles editor popup.
#[derive(Debug)]
pub(crate) struct StylesEditor {
    preview: Preview,
    families: Families,
    /// Whether the last frame drew the edit page, for `extra_height`
    /// (asked before the frame is drawn).
    shows_edit: bool,
}

impl StylesEditor {
    pub(crate) fn new(setup: &mut PaneSetup<'_>) -> Self {
        Self {
            preview: Preview::new(setup.repaint.clone()),
            families: Families::default(),
            shows_edit: false,
        }
    }
}

impl Pane for StylesEditor {
    fn topics(&self) -> Topic {
        Topic::DOCUMENT | Topic::OVERLAY
    }

    fn refresh(&mut self, _topics: Topic, core: &Core) {
        // the popup closed: the next opening draws its preview afresh
        if page(core).is_none() {
            self.shows_edit = false;
            self.preview.forget();
        }
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        let shown = page(cx.core());
        let edit_page = shown == Some(Page::Edit);
        if edit_page != self.shows_edit {
            self.shows_edit = edit_page;
            cx.repaint.now();
        }
        if shown.is_some() {
            self.hand_over_fonts(cx);
        }
        match shown {
            Some(Page::List) => list_page(ui, cx),
            Some(Page::Edit) => self.edit_page(ui, cx),
            None => {}
        }
    }
}

impl Popup for StylesEditor {
    fn is_open(&self, core: &Core) -> bool {
        page(core).is_some()
    }

    fn extra_height(&self, content_width: f32) -> f32 {
        if self.shows_edit {
            strip_height(content_width)
        } else {
            0.0
        }
    }
}

impl StylesEditor {
    /// Tells the core which fonts are installed, once they are known: the
    /// edit page's `<c-a>`/`<c-x>` cycle the font name through them.
    fn hand_over_fonts(&mut self, cx: &mut PaneCx<'_>) {
        let families = self.families.get(cx.repaint);
        let editor = &mut cx.session.core.editor;
        if families.is_empty() || editor.installed_fonts.len() == families.len() {
            return;
        }
        editor.installed_fonts = families.to_vec();
        if let Some(PopupState::StyleEdit(page)) =
            editor.modal.overlay.as_mut().and_then(|o| o.popup.as_mut())
        {
            page.edit
                .available_fonts
                .clone_from(&editor.installed_fonts);
        }
    }

    fn edit_page(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        let colors = cx.colors;
        let editor = &cx.session.core.editor;
        let Some(overlay) = editor.modal.overlay.as_ref() else {
            return;
        };
        let Some(PopupState::StyleEdit(page)) = overlay.popup.as_ref() else {
            return;
        };
        let [title, strip, body, bar] = split(ui, strip_height(ui.max_rect().width()));
        title_bar(ui, colors, title, &overlay.title);
        self.preview
            .show(&page.edit.working_copy, &editor.settings.fonts_dir);
        if let Some(texture) = self.preview.poll(cx.repaint.ctx()) {
            ui.painter().image(
                texture.id(),
                strip,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        dividers(ui, colors, body);
        let area = RowArea::new(ui, body);
        let (selected, offset) = (overlay.list.selected_index, overlay.list.viewport_offset);
        let mut click = Click::default();
        for (slot, at) in (offset..Field::ORDER.len()).take(area.fit).enumerate() {
            let rect = area.row(slot);
            let editing = page
                .entry
                .as_ref()
                .filter(|(field, _)| *field == Field::ORDER[at]);
            let response = row_background(ui, colors, rect, at == selected, editing.is_some(), at);
            click.note(at, &response);
            paint_field(ui, colors, rect, page, at, editing.map(|(_, line)| line));
        }
        let hint = if page.entry.is_some() {
            TYPING_HINT
        } else {
            EDIT_HINT
        };
        bar_hint(ui, colors, bar, hint);
        set_visible_rows(cx, area.fit);
        click.apply(cx);
    }
}

fn mono(ui: &Ui) -> FontId {
    TextStyle::Monospace.resolve(ui.style())
}

fn row_height(ui: &Ui) -> f32 {
    mono(ui).size + 2.0 * PAD
}

/// The page's rectangles: the title bar, the strip (`strip` tall, if
/// any), the body and the bottom bar with the hint.
fn split(ui: &Ui, strip: f32) -> [Rect; 4] {
    let area = ui.max_rect();
    let title = row_height(ui) + PAD;
    // two lines: the hints wrap
    let bar = 2.0 * row_height(ui);
    let strip_top = area.top() + title;
    let body_top = strip_top + strip;
    let bar_top = (area.bottom() - bar).max(body_top);
    let band = |top: f32, bottom: f32| {
        Rect::from_min_max(pos2(area.left(), top), pos2(area.right(), bottom))
    };
    [
        band(area.top(), strip_top),
        band(strip_top, body_top),
        band(body_top, bar_top),
        band(bar_top, area.bottom()),
    ]
}

fn title_bar(ui: &Ui, colors: &ThemedColors, rect: Rect, text: &str) {
    ui.painter().rect_filled(rect, 0.0, colors.window_fg);
    ui.painter().text(
        pos2(rect.left() + 2.0 * PAD, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        mono(ui),
        colors.window_bg,
    );
}

/// The list's divider lines, top and bottom, as Python's list border.
fn dividers(ui: &Ui, colors: &ThemedColors, rect: Rect) {
    let stroke = Stroke::new(LINE, colors.window_fg);
    ui.painter()
        .hline(rect.x_range(), rect.top() + LINE / 2.0, stroke);
    ui.painter()
        .hline(rect.x_range(), rect.bottom() - LINE / 2.0, stroke);
}

fn bar_hint(ui: &Ui, colors: &ThemedColors, rect: Rect, hint: &str) {
    ui.painter().rect_filled(rect, 0.0, colors.footer_bg);
    let galley = ui.painter().layout(
        hint.to_owned(),
        mono(ui),
        colors.footer_fg,
        rect.width() - 2.0 * PAD,
    );
    ui.painter().with_clip_rect(rect).galley(
        pos2(rect.left() + PAD, rect.top() + PAD),
        galley,
        colors.footer_fg,
    );
}

/// Where a page's rows go.
struct RowArea {
    inner: Rect,
    row_h: f32,
    /// How many rows fit.
    fit: usize,
}

impl RowArea {
    fn new(ui: &Ui, body: Rect) -> Self {
        let inner = body.shrink2(vec2(0.0, LINE)).shrink(PAD);
        let row_h = row_height(ui);
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a row count of a popup"
        )]
        let fit = ((inner.height() / row_h).floor().max(1.0)) as usize;
        Self { inner, row_h, fit }
    }

    fn row(&self, slot: usize) -> Rect {
        #[expect(clippy::cast_precision_loss, reason = "a row slot")]
        let top = self.inner.top() + slot as f32 * self.row_h;
        Rect::from_min_size(
            pos2(self.inner.left(), top),
            vec2(self.inner.width(), self.row_h),
        )
    }
}

/// Fills a row (selected, being typed into, under the mouse) and
/// returns its response, for the mouse extras.
fn row_background(
    ui: &Ui,
    colors: &ThemedColors,
    rect: Rect,
    selected: bool,
    typing: bool,
    at: usize,
) -> eframe::egui::Response {
    let response = ui.interact(rect, ui.scope_id().with(at), Sense::click());
    let fill = if typing {
        Some(colors.mode_op_pending_bg)
    } else if selected {
        Some(colors.grid_selected_bg)
    } else if response.hovered() {
        Some(colors.grid_hover_bg)
    } else {
        None
    };
    if let Some(fill) = fill {
        ui.painter().rect_filled(rect, 0.0, fill);
    }
    response
}

/// What the mouse did to the rows this frame: a click selects, a double
/// click is `<enter>`.
#[derive(Default)]
struct Click {
    selected: Option<usize>,
    enter: bool,
}

impl Click {
    fn note(&mut self, at: usize, response: &eframe::egui::Response) {
        if response.clicked() {
            self.selected = Some(at);
        }
        if response.double_clicked() {
            self.enter = true;
        }
    }

    fn apply(self, cx: &mut PaneCx<'_>) {
        if let Some(at) = self.selected
            && let Some(overlay) = cx.core_mut().editor.modal.overlay.as_mut()
            && overlay.popup.as_ref().is_some_and(|p| p.entry().is_none())
        {
            overlay.list.selected_index = at;
            cx.touch(Topic::OVERLAY);
        }
        if self.enter {
            let core = &mut cx.session.core;
            if let Err(error) = dispatch_key(core, cx.registry, "<enter>") {
                core.editor.flash(error.to_string());
            }
        }
    }
}

/// Tells the core how many rows the page shows (its page keys and
/// scrolling use it).
fn set_visible_rows(cx: &mut PaneCx<'_>, fit: usize) {
    if let Some(overlay) = cx.core_mut().editor.modal.overlay.as_mut()
        && overlay.list.visible_rows != fit
    {
        overlay.list.visible_rows = fit;
    }
}

/// The text cursor of the line being typed, `prefix` wide from `x`.
fn paint_cursor(ui: &Ui, colors: &ThemedColors, rect: Rect, x: f32, text: &str, cursor: usize) {
    let prefix = text.get(..cursor).unwrap_or(text);
    let width = ui
        .painter()
        .layout_no_wrap(prefix.to_owned(), mono(ui), colors.window_fg)
        .size()
        .x;
    let at = x + width;
    ui.painter().vline(
        at,
        rect.y_range().shrink(PAD / 2.0),
        Stroke::new(1.5, colors.window_fg),
    );
}

fn list_page(ui: &mut Ui, cx: &mut PaneCx<'_>) {
    let colors = cx.colors;
    let Some(overlay) = cx.session.core.editor.modal.overlay.as_ref() else {
        return;
    };
    let Some(PopupState::StylesList { rename }) = overlay.popup.as_ref() else {
        return;
    };
    let [title, _, body, bar] = split(ui, 0.0);
    title_bar(ui, colors, title, &overlay.title);
    dividers(ui, colors, body);
    let area = RowArea::new(ui, body);
    let (selected, offset) = (overlay.list.selected_index, overlay.list.viewport_offset);
    let mut click = Click::default();
    for (slot, at) in (offset..overlay.rows.len()).take(area.fit).enumerate() {
        let rect = area.row(slot);
        let typing = rename.as_ref().filter(|_| at == selected);
        let response = row_background(ui, colors, rect, at == selected, typing.is_some(), at);
        click.note(at, &response);
        let x = rect.left() + PAD;
        let text = typing.map_or(overlay.rows[at].as_str(), |line| line.buffer());
        ui.painter().text(
            pos2(x, rect.center().y),
            Align2::LEFT_CENTER,
            text,
            mono(ui),
            colors.window_fg,
        );
        if let Some(line) = typing {
            paint_cursor(ui, colors, rect, x, text, line.cursor());
        }
    }
    let hint = if rename.is_some() {
        TYPING_HINT
    } else {
        LIST_HINT
    };
    bar_hint(ui, colors, bar, hint);
    set_visible_rows(cx, area.fit);
    click.apply(cx);
}

/// One field's row: its label, then its value (a swatch and the opacity
/// for a colour), or the line being typed.
fn paint_field(
    ui: &Ui,
    colors: &ThemedColors,
    rect: Rect,
    page: &EditPage,
    at: usize,
    typing: Option<&moosub_core::command_line::CommandLineState>,
) {
    let field = Field::ORDER[at];
    let font = mono(ui);
    let middle = rect.center().y;
    ui.painter().text(
        pos2(rect.left() + PAD, middle),
        Align2::LEFT_CENTER,
        field.label(),
        font.clone(),
        colors.window_fg,
    );
    let mut x = rect.left() + LABEL_WIDTH + 2.0 * PAD;
    let colour = colour_of(&page.edit.working_copy, field);
    if let Some(colour) = colour {
        let [r, g, b] = parse_hex(&ass_color_to_rgb_hex(colour)).unwrap_or_default();
        let swatch = Rect::from_min_size(
            pos2(x, rect.top() + PAD),
            vec2(rect.height(), rect.height() - 2.0 * PAD),
        );
        ui.painter()
            .rect_filled(swatch, 2.0, Color32::from_rgb(r, g, b));
        x = swatch.right() + PAD;
    }
    if let Some(line) = typing {
        let text = line.buffer();
        ui.painter().text(
            pos2(x, middle),
            Align2::LEFT_CENTER,
            text,
            font,
            colors.window_fg,
        );
        paint_cursor(ui, colors, rect, x, text, line.cursor());
        return;
    }
    let mut text = page.edit.field_text(field);
    if let Some(colour) = colour {
        let _ = write!(text, "  {}%", ass_color_opacity_percent(colour));
    } else if field.kind() == Kind::Toggle {
        (if text == "0" { "off" } else { "on" }).clone_into(&mut text);
    }
    ui.painter().text(
        pos2(x, middle),
        Align2::LEFT_CENTER,
        text,
        font,
        colors.window_fg,
    );
}
