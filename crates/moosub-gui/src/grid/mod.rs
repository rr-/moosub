//! The subtitle grid: one row per line on show, with the field editor
//! inline over the edited cell. The rows are [`model`]'s.
//!
//! Differences from Python: there is no `QTableView`. The grid lays its
//! columns and rows out itself, as Qt's header and `apply_row_heights` did
//! (fixed `#`, times and CPS, 100-point style and actor, the text columns
//! sharing the rest; rows whole multiples of a plain row). Each row's
//! cells are laid out into galleys, relative to the row's top, when the
//! row changes or grows, or the layout or the colours do; a row that only
//! moves is painted where it went, and a frame on a steady screen only
//! paints.
//!
//! Furigana are drawn above the current line's Japanese cell, its `ja`
//! column or else its note ([`ruby`]); the
//! dictionary is downloaded the first time the setting is on, and the grid
//! flashes what it is doing, as Python flashes that it is not installed.

mod model;
mod ruby;
mod start;
mod text;

use std::ops::Range;
use std::sync::Arc;

use crate::lines::Lines;
use eframe::egui::text::{CCursor, LayoutJob, TextWrapping};
use eframe::egui::{
    Align, Color32, Event, FontId, Galley, MouseWheelSource, MouseWheelUnit, Painter, Pos2, Rect,
    Sense, Stroke, TextFormat, Ui, Vec2, pos2, vec2,
};
use moosub_core::changes::Topic;
use moosub_core::cmd::invoke::Invoke;
use moosub_core::field_edit::FieldName;
use moosub_core::session::Core;
use moosub_core::viewport_sync::notify_resize;

use crate::colors::ThemedColors;
use crate::editors::field::FieldEditor;
use crate::fonts::FONT_SIZE;
use crate::grid::model::{
    COLUMN_NUMBER, COLUMN_TEXT, GridModel, Row, WIDEST_CPS, WIDEST_DURATION, WIDEST_TIME,
    column_align,
};
use crate::grid::ruby::{FURIGANA_STARTING, Notice, Progress, Rubies};
use crate::grid::text::{CompactedText, Run, compact_tags, layout_lines, runs, wavy_points};
use crate::pane::{Pane, PaneCx, PaneSetup, refresh_if_stale};

/// A plain row's height, at least (Python's `ROW_HEIGHT`).
const ROW_HEIGHT: f32 = 18.0;
/// Room left and right of a cell's text.
const CELL_PADDING: f32 = 4.0;
/// Room above and below a header title.
const HEADER_PADDING: f32 = 1.0;
/// What `#`, the times and CPS get past their widest text.
const FIXED_PADDING: f32 = 12.0;
/// The style and actor columns' width (Qt's default section size).
const NAME_WIDTH: f32 = 100.0;
/// Narrow columns (actor, style) get at least this much room to edit in;
/// the text columns' editors stay inside their column.
const INLINE_EDITOR_MIN_WIDTH: f32 = 240.0;
/// The most lines of a field edit shown at once.
const MAX_FIELD_EDIT_LINES: usize = 4;
/// The lines one wheel notch scrolls.
const LINES_PER_WHEEL_NOTCH: i64 = 2;
/// The points of a trackpad's scroll that make one notch (egui's own
/// points per line).
const POINTS_PER_NOTCH: f32 = 50.0;
/// What the grid flashes while furigana are on and this build has none
/// (Python's, without its install hint).
const FURIGANA_MISSING: &str = "furigana: not installed";

/// The field edit the grid hosts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Editing {
    /// The line edited.
    index: usize,
    field: FieldName,
    /// How many lines of the edit show.
    lines: usize,
}

/// Where the field edit's cell is on show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EditedCell {
    row: usize,
    column: usize,
    lines: usize,
}

/// A line to stroke, relative to its row's top.
#[derive(Debug, Clone, Copy)]
struct Segment {
    from: Pos2,
    to: Pos2,
    color: Color32,
}

/// One cell as painted, relative to its row's top.
#[derive(Debug)]
struct CellPaint {
    rect: Rect,
    text_rect: Rect,
    background: Option<Color32>,
    /// The text and where it goes; none in the edited cell, which the
    /// field editor draws.
    galley: Option<(Pos2, Arc<Galley>)>,
    /// The spell-check and problem underlines.
    segments: Vec<Segment>,
}

impl Default for CellPaint {
    fn default() -> Self {
        Self {
            rect: Rect::NOTHING,
            text_rect: Rect::NOTHING,
            background: None,
            galley: None,
            segments: Vec::new(),
        }
    }
}

/// One row as painted.
#[derive(Debug, Default)]
struct RowPaint {
    top: f32,
    bottom: f32,
    cells: Vec<CellPaint>,
}

/// What the painted rows were laid out for: when it changes, all of them
/// are laid out again.
#[derive(Debug)]
struct Laid {
    unit: f32,
    colors: ThemedColors,
    thresholds: (f64, f64),
    edges: Vec<f32>,
}

/// The widths of `#`, start, end and CPS, with what they were measured
/// for.
#[derive(Debug)]
struct FixedWidths {
    /// The model's `shows_hours`.
    hours: bool,
    /// The widest number.
    number: String,
    widths: [f32; 4],
}

/// The buffers a cell is laid out with, kept between cells.
#[derive(Debug, Default)]
struct Scratch {
    matches: Vec<(usize, usize)>,
    underlined: Vec<(usize, usize)>,
    runs: Vec<(Range<usize>, Run)>,
    points: Vec<(f32, f32)>,
}

/// The grid pane.
#[derive(Debug)]
pub(crate) struct Grid {
    field_editor: FieldEditor,
    model: GridModel,
    editing: Option<Editing>,
    /// The edited cell as the rows were laid out for it.
    laid_edited: Option<EditedCell>,
    rows: Vec<RowPaint>,
    header: Vec<Arc<Galley>>,
    laid: Option<Laid>,
    fixed: Option<FixedWidths>,
    hovered: Option<usize>,
    /// The columns' edges as this frame measures them, before they're
    /// compared with what the rows were laid out for.
    edges: Vec<f32>,
    scratch: Scratch,
    /// The settings changed since furigana were last checked for.
    check_furigana: bool,
    rubies: Rubies,
}

impl Grid {
    pub(crate) fn new(setup: &mut PaneSetup<'_>) -> Self {
        Self {
            field_editor: FieldEditor::new(setup),
            model: GridModel::default(),
            editing: None,
            laid_edited: None,
            rows: Vec::new(),
            header: Vec::new(),
            laid: None,
            fixed: None,
            hovered: None,
            edges: Vec::new(),
            scratch: Scratch::default(),
            check_furigana: true,
            rubies: Rubies::new(),
        }
    }

    /// The field editor, an input method's seat in insert mode.
    pub(crate) const fn field_editor(&mut self) -> &mut FieldEditor {
        &mut self.field_editor
    }

    /// The widths of `#`, start, end and CPS: their widest text and some.
    fn fixed_widths(&mut self, ui: &Ui, font: &FontId) -> [f32; 4] {
        let hours = self.model.shows_hours;
        if let Some(fixed) = &self.fixed
            && fixed.hours == hours
            && fixed.number == self.model.widest_number
        {
            return fixed.widths;
        }
        let width = |text: &str| {
            ui.painter()
                .layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE)
                .size()
                .x
                + FIXED_PADDING
        };
        let time = width(WIDEST_TIME[usize::from(hours)]);
        let widths = [
            width(&self.model.widest_number),
            time,
            width(WIDEST_DURATION),
            width(WIDEST_CPS),
        ];
        let fixed = self.fixed.get_or_insert_with(|| FixedWidths {
            hours,
            number: String::new(),
            widths,
        });
        fixed.hours = hours;
        self.model.widest_number.clone_into(&mut fixed.number);
        fixed.widths = widths;
        widths
    }

    /// The field edit's cell, if it is on show.
    fn edited_cell(&self) -> Option<EditedCell> {
        let editing = self.editing?;
        Some(EditedCell {
            row: self.model.row_of(editing.index)?,
            column: self.model.column_for_field(editing.field)?,
            lines: editing.lines,
        })
    }

    /// Lays out the rows that changed or grew, or all of them when `laid`
    /// did; moves the rest.
    fn lay_out(&mut self, ui: &Ui, font: &FontId, all: bool, body_top: f32) {
        let Some(laid) = &self.laid else {
            return;
        };
        if all || self.model.header_dirty {
            self.header.clear();
            for column in 0..self.model.column_count() {
                let (title, mark) = self.model.title(column);
                self.header.push(ui.painter().layout_no_wrap(
                    format!("{title}{mark}"),
                    font.clone(),
                    laid.colors.window_fg,
                ));
            }
            self.model.header_dirty = false;
        }
        // entering, leaving or moving an edit lays out only the rows it
        // leaves and enters, as Python's `_set_editing_cell` repaints them
        let edited = self.edited_cell();
        if edited != self.laid_edited {
            for cell in [self.laid_edited, edited].into_iter().flatten() {
                if let Some(row) = self.model.rows.get_mut(cell.row) {
                    row.dirty = true;
                }
            }
            self.laid_edited = edited;
        }
        let text_column = self.model.column_for_field(FieldName::Text);
        self.rows
            .resize_with(self.model.rows.len(), RowPaint::default);
        let mut cells = CellLayout {
            painter: ui.painter(),
            font,
            laid,
            scratch: &mut self.scratch,
        };
        let mut top = body_top;
        for (at, (row, paint)) in self.model.rows.iter_mut().zip(&mut self.rows).enumerate() {
            let edited = edited.filter(|cell| cell.row == at);
            let units = edited.map_or(row.units, |cell| row.units.max(cell.lines));
            #[expect(clippy::cast_precision_loss, reason = "a few rows")]
            let height = laid.unit * units as f32;
            #[expect(clippy::float_cmp, reason = "the very same products as last frame")]
            let grew = paint.bottom - paint.top != height;
            paint.top = top;
            paint.bottom = top + height;
            top = paint.bottom;
            if !(all || row.dirty || grew) {
                continue;
            }
            let columns = laid.edges.len().saturating_sub(1);
            paint.cells.resize_with(columns, CellPaint::default);
            for (column, (pair, cell)) in laid.edges.windows(2).zip(&mut paint.cells).enumerate() {
                cell.rect = Rect::from_x_y_ranges(pair[0]..=pair[1], 0.0..=height);
                cell.text_rect = cell.rect.shrink2(vec2(CELL_PADDING, 0.0));
                cell.background = row.background(column, &laid.colors, laid.thresholds);
                cell.segments.clear();
                cell.galley = if edited.is_some_and(|edited| edited.column == column) {
                    None
                } else {
                    let underlined = Some(column) == text_column;
                    Some(cells.lay_out(row, column, cell.text_rect, underlined, &mut cell.segments))
                };
            }
            row.dirty = false;
        }
    }

    /// The row under `pos`, if any.
    fn row_at(&self, pos: Pos2) -> Option<usize> {
        row_at(self.rows.iter().map(|row| (row.top, row.bottom)), pos.y)
    }

    fn paint(&self, ui: &Ui, colors: &ThemedColors, header: Rect) {
        let painter = ui.painter();
        painter.rect_filled(ui.max_rect(), 0.0, colors.window_bg);
        painter.rect_filled(header, 0.0, colors.alternate_bg);
        let edges = self.laid.as_ref().map_or(&[][..], |laid| &laid.edges);
        for (column, (galley, pair)) in self.header.iter().zip(edges.windows(2)).enumerate() {
            let room = Rect::from_x_y_ranges(pair[0]..=pair[1], header.y_range())
                .shrink2(vec2(CELL_PADDING, HEADER_PADDING));
            let pos = aligned(room, galley.size(), column_align(column));
            painter
                .with_clip_rect(room.intersect(painter.clip_rect()))
                .galley(pos, Arc::clone(galley), colors.window_fg);
        }
        let lines = Lines::of(painter);
        lines.bottom(painter, header, colors.grid_sep);
        for (at, row) in self.rows.iter().enumerate() {
            let hovered = self.hovered == Some(at);
            let offset = vec2(0.0, row.top);
            for cell in &row.cells {
                let rect = cell.rect.translate(offset);
                if let Some(background) = cell.background {
                    painter.rect_filled(rect, 0.0, background);
                }
                if let Some((pos, galley)) = &cell.galley {
                    let text_rect = cell.text_rect.translate(offset);
                    let clipped = painter.with_clip_rect(text_rect.intersect(painter.clip_rect()));
                    clipped.galley(*pos + offset, Arc::clone(galley), colors.window_fg);
                    for segment in &cell.segments {
                        clipped.line_segment(
                            [segment.from + offset, segment.to + offset],
                            Stroke::new(1.0, segment.color),
                        );
                    }
                    if hovered {
                        painter.rect_filled(rect, 0.0, colors.grid_hover_bg);
                    }
                }
            }
            lines.hline(
                painter,
                header.x_range(),
                row.bottom - lines.width(),
                colors.grid_sep,
            );
        }
    }

    /// Where the field editor goes, if a field edit's cell is on show.
    fn editor_rect(&self, pane: Rect, line_height: f32) -> Option<Rect> {
        let edited = self.edited_cell()?;
        let row = self.rows.get(edited.row)?;
        let cell = row.cells.get(edited.column)?;
        let offset = vec2(0.0, row.top);
        Some(inline_editor_rect(
            cell.rect.translate(offset),
            cell.text_rect.translate(offset),
            pane,
            line_height,
            edited.lines,
            if edited.column >= COLUMN_TEXT {
                0.0
            } else {
                INLINE_EDITOR_MIN_WIDTH
            },
        ))
    }

    /// Runs the clicks and the wheel over the rows.
    fn handle_pointer(&mut self, ui: &Ui, cx: &mut PaneCx<'_>, body: Rect) {
        let response = ui.interact(body, ui.scope_id().with("grid rows"), Sense::click());
        let hover = response.hover_pos();
        self.hovered = hover.and_then(|pos| self.row_at(pos));
        let edges = self.laid.as_ref().map_or(&[][..], |laid| &laid.edges);
        let over_number = hover.is_some_and(|pos| {
            edges
                .get(COLUMN_NUMBER..=COLUMN_NUMBER + 1)
                .is_some_and(|pair| pair[0] <= pos.x && pos.x < pair[1])
        });
        let marks = self
            .hovered
            .and_then(|at| self.model.rows.get(at))
            .map_or("", |row| row.marks.as_str());
        let response = if over_number && !marks.is_empty() {
            response.on_hover_text_at_pointer(marks)
        } else {
            response
        };
        // a press selects at once, as Python's `mousePressEvent` does
        let (pressed, toggle) = ui.input(|input| {
            let pointer = &input.pointer;
            let pressed = pointer.primary_pressed().then(|| pointer.press_origin());
            (pressed.flatten(), input.modifiers.command)
        });
        if response.contains_pointer()
            && let Some(at) = pressed.and_then(|pos| self.row_at(pos))
            && let Some(row) = self.model.rows.get(at)
        {
            let number = row.index + 1;
            cx.invoke(Invoke::SelectSubtitleNumber { number, toggle });
        }
        if response.contains_pointer() {
            let notches = ui.input(|input| {
                input
                    .events
                    .iter()
                    .filter_map(|event| match event {
                        Event::MouseWheel {
                            unit,
                            delta,
                            source,
                            ..
                        } => wheel_notches(*unit, delta.y, *source),
                        _ => None,
                    })
                    .sum::<i64>()
            });
            if notches != 0 {
                let lines = -notches * LINES_PER_WHEEL_NOTCH;
                cx.invoke(Invoke::ScrollGrid { lines });
            }
        }
    }

    /// Gets the dictionary going and flashes what is worth knowing, once
    /// per change of the settings while furigana are on (Python's
    /// `_apply_grid_style`), and again when a try fails; then keeps that
    /// message up with the download and clears it when the dictionary is
    /// ready.
    fn check_furigana(&mut self, cx: &mut PaneCx<'_>) {
        let changed = std::mem::take(&mut self.check_furigana);
        if !cx.core().editor.settings.furigana {
            return;
        }
        let notice = if changed {
            self.rubies.ensure()
        } else if Rubies::pending() {
            None
        } else {
            self.rubies
                .ensure()
                .filter(|n| matches!(n, Notice::Failed(_)))
        };
        let editor = &mut cx.core_mut().editor;
        match notice {
            Some(Notice::NotInstalled) => editor.flash(FURIGANA_MISSING),
            Some(Notice::Starting) => editor.flash(FURIGANA_STARTING),
            Some(Notice::Failed(why)) => editor.flash(format!("furigana: {why}")),
            None => {}
        }
        match self.rubies.progress(editor.flash.as_deref()) {
            Some(Progress::Say(message)) => editor.flash(message),
            Some(Progress::Clear) => editor.clear_flash(),
            None => {}
        }
    }

    /// Draws the readings of the current line's Japanese (its `ja`
    /// column, else its note) over the row above's cell in that column,
    /// when there are any.
    fn paint_furigana(&mut self, ui: &Ui, cx: &PaneCx<'_>, font: &FontId, unit: f32) {
        let settings = &cx.core().editor.settings;
        if !settings.furigana {
            return;
        }
        if Rubies::pending() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(250));
        }
        if !self.rubies.available() {
            return;
        }
        let Some(note) = self.model.furigana_column() else {
            return;
        };
        let Some(at) = self.model.rows.iter().position(|row| row.current.is_some()) else {
            return;
        };
        // none, or the top row: no row above to use
        let (Some(above), Some(row)) = (
            at.checked_sub(1).and_then(|n| self.rows.get(n)),
            self.rows.get(at),
        ) else {
            return;
        };
        let (Some(cell), Some(above_cell)) = (row.cells.get(note), above.cells.get(note)) else {
            return;
        };
        let Some((galley_pos, galley)) = &cell.galley else {
            return;
        };
        let text = self.model.rows[at].cell(note);
        if !self.rubies.lay_out(ui, text, font, settings.furigana_size) {
            return;
        }
        // half a row's height at the bottom of the row above's cell
        let height = (unit / 2.0).min(above.bottom - above.top);
        let strip = Rect::from_min_max(
            pos2(above_cell.rect.left(), above.bottom - height),
            pos2(above_cell.rect.right(), above.bottom),
        );
        self.rubies.paint(
            ui.painter(),
            &self.laid.as_ref().expect("laid out").colors,
            strip,
            cell.background,
            cell.text_rect.left(),
            row.top + galley_pos.y,
            galley
                .rows
                .first()
                .map_or(galley.size().y, |row| row.height()),
        );
    }
}

/// The row of `rows` (top and bottom of each) at height `y`.
fn row_at(rows: impl Iterator<Item = (f32, f32)>, y: f32) -> Option<usize> {
    rows.enumerate()
        .find(|(_, (top, bottom))| *top <= y && y < *bottom)
        .map(|(at, _)| at)
}

/// The notches a wheel event scrolls by: at least one either way, none
/// for the system's coasting after a flick.
fn wheel_notches(unit: MouseWheelUnit, delta: f32, source: MouseWheelSource) -> Option<i64> {
    if source == MouseWheelSource::Momentum || delta == 0.0 {
        return None;
    }
    let notches = match unit {
        MouseWheelUnit::Point => delta / POINTS_PER_NOTCH,
        MouseWheelUnit::Line | MouseWheelUnit::Page => delta,
    };
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a wheel event's notches are few"
    )]
    let whole = notches.trunc() as i64;
    Some(if whole != 0 {
        whole
    } else if delta > 0.0 {
        1
    } else {
        -1
    })
}

/// Where a `size` text goes in `room`: aligned across, centred down.
fn aligned(room: Rect, size: Vec2, align: Align) -> Pos2 {
    let x = match align {
        Align::Min => room.left(),
        Align::Center => room.center().x - size.x / 2.0,
        Align::Max => room.right() - size.x,
    };
    pos2(x, room.top() + (room.height() - size.y) / 2.0)
}

/// The columns' edges from `left`: `#`, start, end (`fixed[..3]`), style
/// and actor, CPS (`fixed[3]`), then `text_columns` sharing what's left.
fn column_edges(left: f32, width: f32, fixed: [f32; 4], text_columns: usize, out: &mut Vec<f32>) {
    out.clear();
    let widths = [
        fixed[0], fixed[1], fixed[2], NAME_WIDTH, NAME_WIDTH, fixed[3],
    ];
    let mut x = left;
    out.push(x);
    for width in widths {
        x += width;
        out.push(x);
    }
    let rest = (left + width - x).max(0.0);
    #[expect(clippy::cast_precision_loss, reason = "a few columns")]
    let share = rest / text_columns.max(1) as f32;
    for _ in 0..text_columns {
        x += share;
        out.push(x);
    }
}

/// The rows that fit in `height` points, one at least; a partly shown
/// row doesn't count.
fn rows_that_fit(height: f32, unit: f32) -> usize {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a positive count of rows on a screen"
    )]
    let rows = (height / unit).floor().max(1.0) as usize;
    rows
}

/// The field editor's rect over the edited `cell`: its text at
/// `text_rect`'s left, in a block of `lines` centred down the cell, as
/// wide as the cell (with `min_width` as the least, at most what is left
/// of the pane).
fn inline_editor_rect(
    cell: Rect,
    text_rect: Rect,
    pane: Rect,
    line_height: f32,
    lines: usize,
    min_width: f32,
) -> Rect {
    #[expect(clippy::cast_precision_loss, reason = "a few lines")]
    let height = line_height * lines as f32;
    let top = text_rect.top() + (text_rect.height() - height) / 2.0;
    let room = pane.right() - text_rect.left();
    let width = (cell.right() - text_rect.left()).max(min_width).min(room);
    Rect::from_min_size(pos2(text_rect.left(), top), vec2(width, height + 1.0))
}

/// The characters of `text` before byte `at` (floored to a character
/// boundary), as egui's cursors count.
fn char_index(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    text[..at].chars().count()
}

/// What a cell is laid out with.
struct CellLayout<'a> {
    painter: &'a Painter,
    font: &'a FontId,
    laid: &'a Laid,
    scratch: &'a mut Scratch,
}

impl CellLayout<'_> {
    /// Lays out a cell's text in `text_rect`: its search matches and, but
    /// in the current row, its override blocks as glyphs; with
    /// `underlined`, the misspellings and problems under it, into
    /// `segments`.
    fn lay_out(
        &mut self,
        row: &Row,
        column: usize,
        text_rect: Rect,
        underlined: bool,
        segments: &mut Vec<Segment>,
    ) -> (Pos2, Arc<Galley>) {
        let colors = &self.laid.colors;
        let scratch = &mut *self.scratch;
        let text = row.cell(column);
        let compacted = if column >= COLUMN_TEXT && row.current.is_none() {
            compact_tags(text)
        } else {
            None
        };
        let shown = compacted.as_ref().map_or(text, |c| c.shown.as_str());
        remap(
            compacted.as_ref(),
            row.matches(column),
            &mut scratch.matches,
        );
        let foreground = row
            .foreground(column, colors, self.laid.thresholds)
            .unwrap_or(colors.window_fg);
        let single = !shown.contains('\n');
        let mut job = LayoutJob {
            wrap: if single {
                // as Qt elides a cell too narrow for its text
                TextWrapping {
                    max_width: text_rect.width().max(0.0),
                    max_rows: 1,
                    break_anywhere: true,
                    overflow_character: Some('\u{2026}'),
                }
            } else {
                TextWrapping::no_max_width()
            },
            ..LayoutJob::default()
        };
        let format = |color: Color32, background: Color32| TextFormat {
            font_id: self.font.clone(),
            color,
            background,
            ..TextFormat::default()
        };
        let is_glyph = |at: usize| compacted.as_ref().is_some_and(|c| c.is_glyph(at));
        runs(shown, &scratch.matches, is_glyph, &mut scratch.runs);
        for (range, run) in &scratch.runs {
            let format = match run {
                Run::Plain => format(foreground, Color32::TRANSPARENT),
                Run::Glyph => format(colors.grid_tag_fg, Color32::TRANSPARENT),
                Run::Match if row.active_matches == column => {
                    format(colors.grid_match_fg, colors.grid_match_bg)
                }
                Run::Match => format(colors.grid_match_fg, colors.grid_match_other_bg),
            };
            job.append(&shown[range.clone()], 0.0, format);
        }
        let galley = self.painter.layout_job(job);
        let pos = aligned(text_rect, galley.size(), column_align(column));
        if !underlined {
            return (pos, galley);
        }
        for (spans, color, wavy) in [
            (&row.misspellings, colors.spellcheck_underline, true),
            (&row.problems, colors.problem_underline, false),
        ] {
            remap(compacted.as_ref(), spans, &mut scratch.underlined);
            for (offset, piece) in layout_lines(shown) {
                for &(start, end) in &scratch.underlined {
                    let start = start.saturating_sub(offset);
                    let end = end.saturating_sub(offset).min(piece.len());
                    if end <= start {
                        continue;
                    }
                    let at = |byte: usize| {
                        galley.pos_from_cursor(CCursor::new(char_index(shown, offset + byte)))
                    };
                    let (from, to) = (at(start), at(end));
                    let (x, y) = (pos.x + from.left(), pos.y + from.bottom() - 1.0);
                    let width = to.left() - from.left();
                    if wavy {
                        scratch.points.clear();
                        wavy_points(x, y, width, &mut scratch.points);
                        segments.extend(scratch.points.windows(2).map(|pair| Segment {
                            from: pos2(pair[0].0, pair[0].1),
                            to: pos2(pair[1].0, pair[1].1),
                            color,
                        }));
                    } else {
                        // dotted: a point on, a point off
                        let mut dot = x;
                        while dot < x + width {
                            segments.push(Segment {
                                from: pos2(dot, y + 1.0),
                                to: pos2(dot + 1.0, y + 1.0),
                                color,
                            });
                            dot += 2.0;
                        }
                    }
                }
            }
        }
        (pos, galley)
    }
}

/// `spans` of a cell's text as spans of what it shows, into `out`.
fn remap(
    compacted: Option<&CompactedText>,
    spans: &[(usize, usize)],
    out: &mut Vec<(usize, usize)>,
) {
    if let Some(compacted) = compacted {
        compacted.remap(spans, out);
    } else {
        out.clear();
        out.extend_from_slice(spans);
    }
}

/// The field edit the grid shows, if any.
fn editing_of(core: &Core) -> Option<Editing> {
    let edit = core.editor.modal.field_edit.as_ref()?;
    let subs = &core.documents.active()?.document.subs;
    subs.current_sub()?;
    Some(Editing {
        index: subs.clamp_index(edit.subtitle_index),
        field: edit.field,
        lines: edit.visible_region(MAX_FIELD_EDIT_LINES).rows.max(1),
    })
}

impl Pane for Grid {
    fn topics(&self) -> Topic {
        Topic::DOCUMENT
            | Topic::CURSOR
            | Topic::MODE
            | Topic::VIEWPORT
            | Topic::OVERLAY
            | Topic::SETTINGS
            | Topic::MEDIA
    }

    fn refresh(&mut self, topics: Topic, core: &Core) {
        // the rows hold the lines, the cursor and selection marks, the
        // window, the matches and the misspellings; a mode only recolours
        // the current line; a popup or the text being typed only moves the
        // field editor over a row
        if topics.intersects(
            Topic::DOCUMENT | Topic::CURSOR | Topic::VIEWPORT | Topic::SETTINGS | Topic::MEDIA,
        ) {
            self.model.update(core);
        } else if topics.contains(Topic::MODE) {
            self.model.update_mode(core);
        }
        if topics.intersects(Topic::OVERLAY | Topic::CURSOR | Topic::DOCUMENT) {
            self.editing = editing_of(core);
        }
        self.check_furigana |= topics.contains(Topic::SETTINGS);
        refresh_if_stale(&mut self.field_editor, topics, core);
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        self.check_furigana(cx);
        let rect = ui.max_rect();
        let colors = cx.colors;
        let font = FontId::monospace(FONT_SIZE);
        let line_height = ui.fonts_mut(|fonts| fonts.row_height(&font));
        let unit = ROW_HEIGHT.max(line_height.ceil() + 2.0);
        let header = Rect::from_min_size(
            rect.min,
            vec2(
                rect.width(),
                line_height.ceil() + 2.0 * HEADER_PADDING + 1.0,
            ),
        );
        let body = Rect::from_min_max(pos2(rect.left(), header.bottom()), rect.max);

        // the core scrolls by the rows that fit
        let fit = rows_that_fit(body.height(), unit);
        if fit != cx.core().editor.viewport.height {
            let core = cx.core_mut();
            let document = core.documents.active().map(|open| &open.document);
            notify_resize(&mut core.editor, document, fit);
            cx.touch(Topic::VIEWPORT | Topic::MEDIA);
        }

        let fixed = self.fixed_widths(ui, &font);
        column_edges(
            rect.left(),
            rect.width(),
            fixed,
            self.model.columns.len(),
            &mut self.edges,
        );
        let settings = &cx.core().editor.settings;
        let thresholds = (settings.cps_ok_threshold, settings.cps_hot_threshold);
        let all = match &mut self.laid {
            Some(laid)
                if laid.unit.to_bits() == unit.to_bits()
                    && laid.colors == *colors
                    && laid.thresholds == thresholds
                    && laid.edges == self.edges =>
            {
                false
            }
            Some(laid) => {
                laid.unit = unit;
                if laid.colors != *colors {
                    laid.colors = colors.clone();
                }
                laid.thresholds = thresholds;
                // this frame's edges become the laid ones; the old buffer
                // is measured into next frame
                std::mem::swap(&mut laid.edges, &mut self.edges);
                true
            }
            None => {
                self.laid = Some(Laid {
                    unit,
                    colors: colors.clone(),
                    thresholds,
                    edges: std::mem::take(&mut self.edges),
                });
                true
            }
        };
        self.lay_out(ui, &font, all, body.top());

        self.handle_pointer(ui, cx, body);
        self.paint(ui, colors, header);
        if cx.core().documents.is_empty() {
            start::paint_start_screen(ui.painter(), colors, &font, unit, body, cx.core());
        }
        self.paint_furigana(ui, cx, &font, unit);
        if let Some(editor_rect) = self.editor_rect(rect, line_height) {
            self.field_editor.show(ui, cx, editor_rect);
        }
    }
}

#[cfg(test)]
mod tests;
