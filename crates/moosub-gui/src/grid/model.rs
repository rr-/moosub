//! The grid's rows: the grid's `LineState`, `ColumnView` and its lines and
//! columns.
//!
//! Differences from Python: there is no `AppState` to diff. [`GridModel`]
//! keeps one [`Row`] per line on show and updates it in place from the
//! core, field by field, so a refresh on a steady screen neither
//! allocates nor marks anything changed; a row whose fields changed is
//! marked [`Row::dirty`], which is what `set_lines`'s `dataChanged` told
//! Qt. The search, spell-check and problem spans of a row are found again
//! only when what they depend on changed. Spans are byte offsets, as the
//! core gives them.

use std::fmt::Write as _;

use eframe::egui::{Align, Color32};
use moosub_core::burned::is_burned_in;
use moosub_core::document::Document;
use moosub_core::document::SearchField;
use moosub_core::document::languages::{NOTE, column_keys, shows_neutral, text_of};
use moosub_core::document::subs_query::{
    Column, SearchOptions, compile_query, extend_spans, parse_search,
};
use moosub_core::document::subtitle::{LineKind, SubtitleLine};
use moosub_core::editor::{Editor, Modal};
use moosub_core::field_edit::FieldName;
use moosub_core::problems::{Environment, checking_language};
use moosub_core::session::Core;
use moosub_core::viewport_sync::line_units;
use regex::Regex;

use crate::colors::ThemedColors;

pub(crate) const COLUMN_NUMBER: usize = 0;
pub(crate) const COLUMN_START: usize = 1;
pub(crate) const COLUMN_DURATION: usize = 2;
pub(crate) const COLUMN_STYLE: usize = 3;
pub(crate) const COLUMN_ACTOR: usize = 4;
pub(crate) const COLUMN_CPS: usize = 5;
/// The first of the text columns: the text and the note, or every
/// language shown.
pub(crate) const COLUMN_TEXT: usize = 6;

pub(crate) const HEADERS: [&str; COLUMN_TEXT] = ["#", "Start", "Dur", "Style", "Actor", "CPS"];

/// The glyph `#` shows for a line a script makes.
const POSTPROCESS_GLYPH: char = '\u{2726}';
/// The glyph `#` shows for a line the video already shows.
const BURNED_GLYPH: char = '\u{1f4fa}';
/// The widest start time, without and with hours.
pub(crate) const WIDEST_TIME: [&str; 2] = ["00:00.000", "0:00:00.000"];
/// The widest CPS.
pub(crate) const WIDEST_CPS: &str = "99.9";
/// The widest duration the column is sized for: a line of under 100 s.
pub(crate) const WIDEST_DURATION: &str = "99.99";
/// A column's title when it's the language the video and the CPS follow.
/// The language furigana are read from when the document has it.
const JAPANESE: &str = "ja";
const EDITED_MARK: &str = " \u{25cf}";
const HOUR_MS: i64 = 3_600_000;

/// Pseudo-actors that mark structure rather than speech, by the palette
/// colours their lines get.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Accent {
    Chapter,
    Karaoke,
}

impl Accent {
    fn of(actor: &str) -> Option<Self> {
        match actor {
            "[chapter]" => Some(Self::Chapter),
            "[karaoke]" => Some(Self::Karaoke),
            _ => None,
        }
    }

    const fn fg(self, colors: &ThemedColors) -> Color32 {
        match self {
            Self::Chapter => colors.grid_chapter_fg,
            Self::Karaoke => colors.grid_karaoke_fg,
        }
    }

    const fn bg(self, colors: &ThemedColors) -> Color32 {
        match self {
            Self::Chapter => colors.grid_chapter_bg,
            Self::Karaoke => colors.grid_karaoke_bg,
        }
    }
}

/// A line's duration as the grid shows it: seconds to two places, so a
/// negative one (the end before the start) shows its sign.
fn write_duration(out: &mut String, duration_ms: i64) {
    let sign = if duration_ms < 0 { "-" } else { "" };
    let duration_ms = duration_ms.unsigned_abs();
    let _ = write!(
        out,
        "{sign}{}.{:02}",
        duration_ms / 1_000,
        duration_ms % 1_000 / 10
    );
}

/// A start time as the grid shows it: `MM:SS.mmm`, with the hours
/// in front only past the first one.
pub(crate) fn write_grid_time(out: &mut String, value_ms: i64) {
    let value_ms = value_ms.max(0);
    let hours = value_ms / HOUR_MS;
    let minutes = value_ms % HOUR_MS / 60_000;
    let seconds = value_ms % 60_000 / 1_000;
    let millis = value_ms % 1_000;
    if hours > 0 {
        let _ = write!(out, "{hours}:");
    }
    let _ = write!(out, "{minutes:02}:{seconds:02}.{millis:03}");
}

fn write_marks(out: &mut String, postprocess: bool, burned: bool) {
    if postprocess {
        out.push(POSTPROCESS_GLYPH);
    }
    if burned {
        out.push(BURNED_GLYPH);
    }
    if postprocess || burned {
        out.push(' ');
    }
}

/// The `#` cell: the line's marks, then its number on three digits.
fn write_number(out: &mut String, index: usize, postprocess: bool, burned: bool) {
    write_marks(out, postprocess, burned);
    let _ = write!(out, "{:03}", index + 1);
}

/// The widest `#`: the marks any line on show has, and as many digits as
/// the last one's number (three at least).
fn write_widest_number(out: &mut String, postprocess: bool, burned: bool, last: usize) {
    write_marks(out, postprocess, burned);
    let digits = last.checked_ilog10().map_or(1, |log| log + 1).max(3);
    out.extend((0..digits).map(|_| '0'));
}

/// Characters for the CPS: override tags aren't read aloud and line
/// breaks aren't spoken (`\h`, a hard space, still is).
pub(crate) fn visible_char_count(text: &str) -> usize {
    let mut count = 0;
    let mut rest = text;
    while !rest.is_empty() {
        if rest.starts_with('{')
            && let Some(close) = rest.find(['}', '\n'])
            && rest.as_bytes()[close] == b'}'
        {
            rest = &rest[close + 1..];
            continue;
        }
        if let Some(after) = rest
            .strip_prefix("\\N")
            .or_else(|| rest.strip_prefix("\\n"))
            .or_else(|| rest.strip_prefix('\n'))
        {
            rest = after;
            continue;
        }
        if let Some(after) = rest.strip_prefix("\\h") {
            count += 1;
            rest = after;
            continue;
        }
        let mut chars = rest.chars();
        chars.next();
        count += 1;
        rest = chars.as_str();
    }
    count
}

/// Characters per second of `line`'s text; 0 for a line without length.
pub(crate) fn characters_per_second(line: &SubtitleLine) -> f64 {
    let duration_ms = line.end_time_ms - line.start_time_ms;
    if duration_ms <= 0 {
        return 0.0;
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "a line's characters and milliseconds are far below 2^52"
    )]
    let cps = visible_char_count(&line.text) as f64 * 1000.0 / duration_ms as f64;
    cps
}

/// One past the last line from `top` that fits in `height` grid rows
/// (always at least the one at `top`, even if it's taller): port of
/// `viewport_sync.visible_end`.
pub(crate) fn visible_end(
    lines: &[std::sync::Arc<SubtitleLine>],
    top: usize,
    height: usize,
    keys: Option<&[&str]>,
) -> usize {
    let mut used = 0;
    let mut end = top;
    while end < lines.len() {
        used += line_units(&lines[end], keys);
        if used > height && end > top {
            break;
        }
        end += 1;
        if used >= height {
            break;
        }
    }
    end
}

/// How a column's text sits in it.
pub(crate) const fn column_align(column: usize) -> Align {
    match column {
        COLUMN_NUMBER | COLUMN_DURATION | COLUMN_CPS => Align::Max,
        // the field normal mode edits in place lines up with its cursor
        COLUMN_START => Align::Center,
        _ => Align::Min,
    }
}

/// One of the grid's text columns: its title, and the field normal mode
/// edits in it (the text, the note; `None`: shown only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ColumnView {
    /// The language it shows, or `text`/`note` in a single-language
    /// document.
    pub(crate) key: String,
    pub(crate) title: String,
    pub(crate) field: Option<FieldName>,
    /// The language the video and the CPS follow (`:language`).
    pub(crate) edited: bool,
}

/// What one line on show looks like.
#[derive(Debug, Default)]
pub(crate) struct Row {
    /// The line's index in the document.
    pub(crate) index: usize,
    pub(crate) number: String,
    pub(crate) start: String,
    pub(crate) duration: String,
    pub(crate) style: String,
    pub(crate) actor: String,
    pub(crate) cps: f64,
    pub(crate) cps_text: String,
    /// What each text column shows.
    pub(crate) texts: Vec<String>,
    pub(crate) comment: bool,
    pub(crate) accent: Option<Accent>,
    /// How the current line is highlighted, `None` on the others.
    pub(crate) current: Option<CurrentMode>,
    pub(crate) selected: bool,
    /// The most lines any of its texts has: how many grid rows it takes.
    pub(crate) units: usize,
    /// The marks in words, for the `#` cell's tooltip; empty without.
    pub(crate) marks: String,
    pub(crate) style_matches: Vec<(usize, usize)>,
    pub(crate) actor_matches: Vec<(usize, usize)>,
    /// The search matches in each text column.
    pub(crate) text_matches: Vec<Vec<(usize, usize)>>,
    /// The column whose matches are the search's own, in the column being
    /// edited; the others' are painted fainter.
    pub(crate) active_matches: usize,
    pub(crate) misspellings: Vec<(usize, usize)>,
    pub(crate) problems: Vec<(usize, usize)>,
    /// What the row shows changed since it was last painted.
    pub(crate) dirty: bool,
}

/// How strongly the current line is highlighted: strongly while the keys
/// work on the grid, palely while they work on the timing, so which pane
/// they go to shows at a glance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CurrentMode {
    Focused,
    Unfocused,
}

impl CurrentMode {
    pub(crate) fn of(modal: &Modal) -> Self {
        if modal.is_timing() {
            Self::Unfocused
        } else {
            Self::Focused
        }
    }

    const fn bg(self, colors: &ThemedColors) -> Color32 {
        match self {
            Self::Focused => colors.grid_current_bg,
            Self::Unfocused => colors.grid_current_unfocused_bg,
        }
    }
}

impl Row {
    /// The cell's background, if it has one: the selection first (a
    /// one-line V selection is also the current line), then a fast CPS,
    /// the current line, an accent.
    pub(crate) fn background(
        &self,
        column: usize,
        colors: &ThemedColors,
        thresholds: (f64, f64),
    ) -> Option<Color32> {
        if self.selected {
            return Some(colors.grid_selected_bg);
        }
        if column == COLUMN_CPS
            && let Some(background) = cps_background(colors, self.cps, thresholds)
        {
            return Some(background);
        }
        if let Some(mode) = self.current {
            return Some(mode.bg(colors));
        }
        self.accent.map(|accent| accent.bg(colors))
    }

    /// The cell's text colour, `None` for the plain one.
    pub(crate) fn foreground(
        &self,
        column: usize,
        colors: &ThemedColors,
        (ok, hot): (f64, f64),
    ) -> Option<Color32> {
        if column == COLUMN_CPS {
            return if self.cps >= hot {
                // plain text reads on the full red background
                None
            } else if self.cps <= ok {
                // faint, no hue
                Some(colors.grid_cps_fg_ok)
            } else {
                Some(colors.grid_cps_fg_medium)
            };
        }
        if self.comment {
            return Some(colors.grid_comment_fg);
        }
        self.accent.map(|accent| accent.fg(colors))
    }

    /// The cell's text.
    pub(crate) fn cell(&self, column: usize) -> &str {
        match column {
            COLUMN_NUMBER => &self.number,
            COLUMN_START => &self.start,
            COLUMN_DURATION => &self.duration,
            COLUMN_STYLE => &self.style,
            COLUMN_ACTOR => &self.actor,
            COLUMN_CPS => &self.cps_text,
            _ => self
                .texts
                .get(column - COLUMN_TEXT)
                .map_or("", String::as_str),
        }
    }

    /// The search matches in the cell.
    pub(crate) fn matches(&self, column: usize) -> &[(usize, usize)] {
        match column {
            COLUMN_STYLE => &self.style_matches,
            COLUMN_ACTOR => &self.actor_matches,
            _ if column >= COLUMN_TEXT => self
                .text_matches
                .get(column - COLUMN_TEXT)
                .map_or(&[], Vec::as_slice),
            _ => &[],
        }
    }
}

/// The CPS cell's background: none up to the ok threshold, then
/// `grid_cps_bg_warm` blending into `grid_cps_bg_hot` up to the hot one,
/// Both ends are theme fields, so `:theme` controls the
/// whole ramp.
pub(crate) fn cps_background(
    colors: &ThemedColors,
    cps: f64,
    (ok, hot): (f64, f64),
) -> Option<Color32> {
    if cps <= ok {
        return None;
    }
    let ratio = if hot <= ok {
        1.0
    } else {
        (cps - ok) / (hot - ok)
    };
    if ratio >= 1.0 {
        return Some(colors.grid_cps_bg_hot);
    }
    let warm = colors.grid_cps_bg_warm.to_srgba_unmultiplied();
    let hot = colors.grid_cps_bg_hot.to_srgba_unmultiplied();
    let channel = |at: usize| {
        let (from, to) = (f64::from(warm[at]), f64::from(hot[at]));
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a blend of two bytes stays in 0..=255"
        )]
        let value = (from + (to - from) * ratio).round() as u8;
        value
    };
    Some(Color32::from_rgba_unmultiplied(
        channel(0),
        channel(1),
        channel(2),
        channel(3),
    ))
}

/// The lines on show, as the grid shows them.
#[derive(Default)]
pub(crate) struct GridModel {
    pub(crate) rows: Vec<Row>,
    pub(crate) columns: Vec<ColumnView>,
    /// Whether a line on show is an hour in or more: the time columns are
    /// then wider.
    pub(crate) shows_hours: bool,
    /// The widest `#` on show, glyphs included.
    pub(crate) widest_number: String,
    /// The columns' count or titles changed since the header was painted.
    pub(crate) header_dirty: bool,
    query: String,
    search: Search,
    document_key: Option<u64>,
    spell_version: Option<u64>,
    problems_key: Option<ProblemsKey>,
    scratch: String,
}

impl std::fmt::Debug for GridModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GridModel")
            .field("rows", &self.rows.len())
            .field("columns", &self.columns)
            .finish_non_exhaustive()
    }
}

/// What the problems on show depend on besides the lines' texts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProblemsKey {
    document: u64,
    content_version: u64,
    top: usize,
    end: usize,
    scene_cuts: usize,
    frame_times: usize,
}

/// Copies `src` into `dst` if it differs; whether it did.
fn put(dst: &mut String, src: &str) -> bool {
    if dst == src {
        return false;
    }
    dst.clear();
    dst.push_str(src);
    true
}

fn put_spans(dst: &mut Vec<(usize, usize)>, src: &[(usize, usize)]) -> bool {
    if dst == src {
        return false;
    }
    dst.clear();
    dst.extend_from_slice(src);
    true
}

/// The title, field and edited mark of the column showing `key`, with
/// `view` the languages edited and shown beside (none: the text and note).
fn column_of<'k>(
    key: &'k str,
    view: Option<&(String, String)>,
) -> (&'k str, Option<FieldName>, bool) {
    match view {
        None if key == "text" => ("Text", Some(FieldName::Text), false),
        None => ("Note", Some(FieldName::Note), false),
        Some((editing, side)) => {
            let field = if key == editing {
                Some(FieldName::Text)
            } else if key == side {
                Some(FieldName::Note)
            } else {
                None
            };
            (title_of(key), field, key == editing)
        }
    }
}

/// The language a column shows as its title.
fn title_of(key: &str) -> &str {
    if key == NOTE { "Note" } else { key }
}

impl GridModel {
    /// The text column normal mode edits `field` in, if one shows it.
    pub(crate) fn column_for_field(&self, field: FieldName) -> Option<usize> {
        match field {
            FieldName::Style => Some(COLUMN_STYLE),
            FieldName::Actor => Some(COLUMN_ACTOR),
            _ => self
                .columns
                .iter()
                .position(|column| column.field == Some(field))
                .map(|offset| COLUMN_TEXT + offset),
        }
    }

    /// The column furigana read: the Japanese one when the document has
    /// one on show, else the note's (never another language's, though
    /// normal mode edits that one as the note).
    pub(crate) fn furigana_column(&self) -> Option<usize> {
        let at = |key: &str| self.columns.iter().position(|column| column.key == key);
        at(JAPANESE)
            .or_else(|| at(NOTE))
            .map(|offset| COLUMN_TEXT + offset)
    }

    pub(crate) fn column_count(&self) -> usize {
        COLUMN_TEXT + self.columns.len()
    }

    /// A column's title, with whether it carries the edited mark (only
    /// when more than the text and the side column show).
    pub(crate) fn title(&self, column: usize) -> (&str, &'static str) {
        let Some(offset) = column.checked_sub(COLUMN_TEXT) else {
            return (HEADERS[column], "");
        };
        // past the last column: no title, as Qt's header has none there
        let Some(view) = self.columns.get(offset) else {
            return ("", "");
        };
        let marked = view.edited && self.columns.iter().any(|c| c.field.is_none());
        (&view.title, if marked { EDITED_MARK } else { "" })
    }

    /// The row of line `index`, if it is on show.
    pub(crate) fn row_of(&self, index: usize) -> Option<usize> {
        self.rows.iter().position(|row| row.index == index)
    }

    /// Shows the text columns of `document` (`AppState.columns`).
    fn update_columns(&mut self, document: &Document, keys: Option<&[&str]>) {
        let wanted: (&[&str], Option<&(String, String)>) = match (&document.view, keys) {
            (None, _) => (&[], None),
            (Some(view), Some(keys)) => (keys, Some(&**view)),
            (Some(view), None) => (&[], Some(&**view)),
        };
        let (keys, view) = wanted;
        let pair;
        let keys: &[&str] = match view {
            None => &["text", "note"],
            Some((editing, side)) if keys.is_empty() => {
                pair = [editing.as_str(), side.as_str()];
                &pair
            }
            Some(_) => keys,
        };
        let column = |key| column_of(key, view);
        let same = self.columns.len() == keys.len()
            && self.columns.iter().zip(keys).all(|(have, key)| {
                let (title, field, edited) = column(key);
                have.key == *key
                    && have.title == title
                    && have.field == field
                    && have.edited == edited
            });
        if same {
            return;
        }
        self.columns.clear();
        self.columns.extend(keys.iter().map(|key| {
            let (title, field, edited) = column(key);
            ColumnView {
                key: (*key).to_owned(),
                title: title.to_owned(),
                field,
                edited,
            }
        }));
        self.header_dirty = true;
        for row in &mut self.rows {
            row.dirty = true;
        }
    }

    /// Compiles `query` (a column and offset taken off) if it changed, and
    /// takes the columns it is looked for in; whether any of that did.
    fn update_query(&mut self, editor: &Editor) -> bool {
        let typed = editor.search.highlighted();
        let backward = editor.search.backward;
        let mut changed = false;
        if self.search.backward != backward || self.search.typed != typed {
            self.search.typed.clear();
            self.search.typed.push_str(typed);
            self.search.backward = backward;
            // a bad suffix is the search command's to report: highlight as is
            let (column, query) = parse_search(typed, backward)
                .map_or((None, typed.to_owned()), |spec| (spec.column, spec.pattern));
            self.search.column = column;
            if put(&mut self.query, &query) {
                self.search.pattern = (!self.query.is_empty()).then(|| compile_query(&self.query));
                changed = true;
            }
        }
        let active = editor.modal.normal_field.search_field();
        let all_columns = editor.settings.search_all_columns;
        let searched = SearchOptions::for_columns(self.search.column.as_ref(), all_columns, active);
        let columns = Some((searched, active));
        changed |= self.search.columns != columns;
        self.search.columns = columns;
        changed
    }

    /// Updates the rows from `core`; whether any changed.
    /// Recolours the current line for the mode the editor is now in: all
    /// a mode change touches.
    pub(crate) fn update_mode(&mut self, core: &Core) {
        let mode = CurrentMode::of(&core.editor.modal);
        for row in &mut self.rows {
            if let Some(current) = &mut row.current
                && *current != mode
            {
                *current = mode;
                row.dirty = true;
            }
        }
    }

    pub(crate) fn update(&mut self, core: &Core) -> bool {
        let Some(open) = core.documents.active() else {
            let changed = !self.rows.is_empty();
            self.rows.clear();
            self.document_key = None;
            return changed;
        };
        let document = &open.document;
        let editor = &core.editor;
        let subs = &document.subs;
        let keys = column_keys(document);
        let mode = CurrentMode::of(&editor.modal);
        self.update_columns(document, keys.as_deref());

        let top = editor.viewport.top.min(subs.count());
        let end = visible_end(subs.lines(), top, editor.viewport.height, keys.as_deref());
        // one more row, partly clipped, below the viewport as a preview
        let shown_end = (end + 1).min(subs.count());

        let query_changed = self.update_query(editor);
        let document_changed = self.document_key != Some(open.key);
        self.document_key = Some(open.key);

        let view = document.view.as_deref();
        let edited_column = keys
            .as_ref()
            .zip(view)
            .and_then(|(keys, (editing, _))| keys.iter().position(|key| key == editing))
            .unwrap_or(0);
        self.rows.truncate(shown_end - top);
        self.rows.resize_with(shown_end - top, Row::default);
        let mut texts_changed = Flags::default();
        let mut changed = false;
        let mut hours = false;
        let (mut any_postprocess, mut any_burned) = (false, false);
        let scratch = &mut self.scratch;
        for (at, (row, index)) in self.rows.iter_mut().zip(top..shown_end).enumerate() {
            let line = subs.line(index);
            let extras = line.extras();
            let postprocess = !extras.postprocess.is_empty();
            let burned = view.is_some_and(|(editing, _)| is_burned_in(document, line, editing));
            any_postprocess |= postprocess;
            any_burned |= burned;
            hours |= line.start_time_ms >= HOUR_MS;
            let mut dirty = row.index != index;
            row.index = index;

            scratch.clear();
            write_number(scratch, index, postprocess, burned);
            dirty |= put(&mut row.number, scratch);
            scratch.clear();
            write_grid_time(scratch, line.start_time_ms);
            dirty |= put(&mut row.start, scratch);
            scratch.clear();
            write_duration(scratch, line.end_time_ms - line.start_time_ms);
            dirty |= put(&mut row.duration, scratch);
            let mut text_dirty = put(&mut row.style, &line.style);
            text_dirty |= put(&mut row.actor, &line.actor);
            let cps = characters_per_second(line);
            scratch.clear();
            let _ = write!(scratch, "{cps:.1}");
            dirty |= put(&mut row.cps_text, scratch);
            if row.cps.to_bits() != cps.to_bits() {
                row.cps = cps;
                dirty = true;
            }

            row.texts.resize_with(self.columns.len(), String::new);
            text_dirty |= fill_texts(row, line, keys.as_deref(), view, edited_column, scratch);
            let units = row
                .texts
                .iter()
                .map(|text| text.matches('\n').count() + 1)
                .max();
            row.units = units.unwrap_or(1);

            let comment = line.kind == LineKind::Comment;
            let accent = Accent::of(&line.actor);
            let current = (subs.current_sub() == Some(index)).then_some(mode);
            let selected = subs
                .selection
                .as_ref()
                .is_some_and(|selection| selection.contains(index));
            dirty |= (row.comment, row.accent, row.current, row.selected)
                != (comment, accent, current, selected);
            (row.comment, row.accent, row.current, row.selected) =
                (comment, accent, current, selected);

            scratch.clear();
            write_marks_tooltip(scratch, &extras.postprocess, burned);
            put(&mut row.marks, scratch);

            if text_dirty || query_changed || document_changed {
                update_matches(row, line, &self.columns, &self.search);
                dirty = true;
            }
            texts_changed.push_at(at, text_dirty || document_changed);
            row.dirty |= dirty || text_dirty;
            changed |= dirty || text_dirty;
        }

        // the header refits `#` and the time columns on this
        let last = self.rows.last().map_or(0, |row| row.index + 1);
        scratch.clear();
        write_widest_number(scratch, any_postprocess, any_burned, last);
        if hours != self.shows_hours || put(&mut self.widest_number, scratch) {
            self.shows_hours = hours;
            self.header_dirty = true;
        }

        changed |= self.update_misspellings(core, document, &texts_changed);
        changed |= self.update_problems(core, document, top, end, &texts_changed);
        changed
    }

    /// Spell-checks the rows whose text changed, or all of them when the
    /// dictionary answers differently now (it loaded, a word was added).
    fn update_misspellings(&mut self, core: &Core, document: &Document, texts: &Flags) -> bool {
        let editor = &core.editor;
        let mut spell = editor.services.spell.borrow_mut();
        if texts.any() {
            spell.for_document(document);
        }
        let version = spell
            .get()
            .map(moosub_core::spellcheck::SpellChecker::version);
        let all = version != self.spell_version;
        self.spell_version = version;
        let enabled = editor.settings.spellcheck_enabled;
        let mut changed = false;
        for (at, row) in self.rows.iter_mut().enumerate() {
            if !all && !texts.get(at) {
                continue;
            }
            let line = document.subs.line(row.index);
            // a neutral text is in no language to check it in
            let found = match spell.get() {
                Some(checker) if enabled && !shows_neutral(line) => {
                    checker.find_misspellings(&line.text)
                }
                _ => Vec::new(),
            };
            if put_spans(&mut row.misspellings, &found) {
                row.dirty = true;
                changed = true;
            }
        }
        changed
    }

    /// What the text and line checkers flag in the lines on show (not the
    /// preview row), found again only when something they read changed.
    fn update_problems(
        &mut self,
        core: &Core,
        document: &Document,
        top: usize,
        end: usize,
        texts: &Flags,
    ) -> bool {
        let editor = &core.editor;
        let media = &editor.services.media;
        let key = ProblemsKey {
            document: self.document_key.unwrap_or(0),
            content_version: editor.content_version,
            top,
            end,
            scene_cuts: media.scene_cuts().len(),
            frame_times: media.frame_times().len(),
        };
        if Some(key) == self.problems_key && !texts.any() {
            return false;
        }
        self.problems_key = Some(key);
        let language = checking_language(document);
        let environment = Environment::for_editor(document, &language, editor);
        let found = editor.services.problems.borrow_mut().line_problems(
            document.subs.lines(),
            top..end,
            &environment,
        );
        let mut changed = false;
        let mut spans = Vec::new();
        for row in &mut self.rows {
            spans.clear();
            if let Some((_, problems)) = found.iter().find(|(index, _)| *index == row.index) {
                spans.extend(
                    problems
                        .iter()
                        .map(|problem| (problem.start, problem.end.max(problem.start + 1))),
                );
            }
            if put_spans(&mut row.problems, &spans) {
                row.dirty = true;
                changed = true;
            }
        }
        changed
    }
}

/// Which rows' texts changed in an update, without allocating for the
/// common case of none.
#[derive(Debug, Default)]
struct Flags {
    bits: u128,
    overflow: bool,
}

impl Flags {
    fn push_at(&mut self, at: usize, value: bool) {
        if !value {
            return;
        }
        if at < 128 {
            self.bits |= 1 << at;
        } else {
            self.overflow = true;
        }
    }

    fn get(&self, at: usize) -> bool {
        if at < 128 {
            self.bits & (1 << at) != 0
        } else {
            self.overflow
        }
    }

    const fn any(&self) -> bool {
        self.bits != 0 || self.overflow
    }
}

/// What each text column of `row` shows for `line`; whether any changed.
fn fill_texts(
    row: &mut Row,
    line: &SubtitleLine,
    keys: Option<&[&str]>,
    view: Option<&(String, String)>,
    edited_column: usize,
    scratch: &mut String,
) -> bool {
    let extras = line.extras();
    let mut changed = false;
    for (offset, slot) in row.texts.iter_mut().enumerate() {
        let shown = if !extras.include.is_empty() && line.text.is_empty() && offset == edited_column
        {
            // a line standing for another file's: say which
            scratch.clear();
            let _ = write!(scratch, "\u{2937} {}", extras.include);
            if !extras.snap.is_empty() {
                let _ = write!(scratch, "  (snap {})", extras.snap);
            }
            scratch.as_str()
        } else {
            column_text(line, keys, view, offset)
        };
        changed |= put(slot, shown);
    }
    changed
}

/// The `#` cell's tooltip: the marks in words.
fn write_marks_tooltip(out: &mut String, postprocess: &str, burned: bool) {
    if !postprocess.is_empty() {
        let _ = write!(out, "Made by a script: {postprocess}");
    }
    if burned {
        if !postprocess.is_empty() {
            out.push('\n');
        }
        out.push_str("On screen already: left out of this language");
    }
}

/// The text of the `offset`th text column of `line`.
fn column_text<'a>(
    line: &'a SubtitleLine,
    keys: Option<&[&str]>,
    view: Option<&(String, String)>,
    offset: usize,
) -> &'a str {
    match (keys, view) {
        (Some(keys), Some((editing, side))) => match keys.get(offset) {
            Some(key) if key == editing => &line.text,
            Some(key) if key == side => &line.note,
            Some(key) => text_of(line, key),
            None => "",
        },
        _ => match offset {
            0 => &line.text,
            1 => &line.note,
            _ => "",
        },
    }
}

/// The search the grid highlights.
#[derive(Default)]
struct Search {
    /// The query, compiled once per query.
    pattern: Option<Regex>,
    /// The columns it looks in, and the one being edited, whose matches
    /// stand out.
    columns: Option<(SearchOptions, SearchField)>,
    /// The query as typed, its direction, and the column it names: what
    /// `pattern` was made from.
    typed: String,
    backward: bool,
    column: Option<Column>,
}

/// Finds the search matches of `row` again, in the columns searched.
fn update_matches(row: &mut Row, line: &SubtitleLine, columns: &[ColumnView], search: &Search) {
    let everywhere = (SearchOptions::ALL, SearchField::Text);
    let (searched, active) = search.columns.as_ref().unwrap_or(&everywhere);
    let active = *active;
    let find = |field: SearchField, text: &str, out: &mut Vec<(usize, usize)>| {
        out.clear();
        if let Some(pattern) = search.pattern.as_ref().filter(|_| searched.includes(field)) {
            extend_spans(pattern, text, out);
        }
    };
    find(SearchField::Style, &line.style, &mut row.style_matches);
    find(SearchField::Actor, &line.actor, &mut row.actor_matches);
    row.text_matches.resize_with(columns.len(), Vec::new);
    for ((spans, column), text) in row.text_matches.iter_mut().zip(columns).zip(&row.texts) {
        match column.field {
            // the matches of the field the column edits, in what it shows
            Some(field @ (FieldName::Text | FieldName::Note)) => {
                find(field.search_field(), text, spans);
            }
            _ => spans.clear(),
        }
    }
    row.active_matches = match active {
        SearchField::Style => COLUMN_STYLE,
        SearchField::Actor => COLUMN_ACTOR,
        active => columns
            .iter()
            .position(|column| column.field.map(FieldName::search_field) == Some(active))
            .map_or(usize::MAX, |at| COLUMN_TEXT + at),
    };
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use moosub_core::document::SubsNamespace;
    use moosub_core::settings::{Settings, SettingsStore};

    use super::*;

    const THRESHOLDS: (f64, f64) = (15.0, 30.0);

    fn colors() -> ThemedColors {
        ThemedColors::new(&Settings::default().palette.ui)
    }

    /// A core on one document of `lines`, a second long each, shown on a
    /// tall enough grid.
    fn core_with(lines: Vec<SubtitleLine>, document: Document) -> Core {
        let mut core = Core::new(SettingsStore::new(Settings::default()));
        let lines = lines
            .into_iter()
            .map(|mut line| {
                line.end_time_ms = line.start_time_ms + 1000;
                line
            })
            .collect();
        core.open(Document {
            subs: SubsNamespace::new(lines),
            ..document
        });
        core.editor.viewport.height = 20;
        core
    }

    fn model_for(texts: &[&str]) -> (GridModel, Core) {
        let lines = texts
            .iter()
            .map(|text| SubtitleLine::with_text(text))
            .collect();
        let core = core_with(lines, Document::default());
        let mut model = GridModel::default();
        model.update(&core);
        (model, core)
    }

    #[test]
    fn the_cps_column_shows_one_decimal_right_aligned() {
        let (model, _core) = model_for(&["hello"]);
        assert_eq!(model.rows[0].cell(COLUMN_CPS), "5.0");
        assert_eq!(column_align(COLUMN_CPS), Align::Max);
    }

    #[test]
    fn the_number_column_marks_a_postprocessed_line() {
        let mut line = SubtitleLine::with_text("hello");
        "water_ripple(amp=0.6)".clone_into(&mut line.extras_mut().postprocess);
        let core = core_with(vec![line], Document::default());
        let mut model = GridModel::default();
        model.update(&core);
        let row = &model.rows[0];
        assert_eq!(row.cell(COLUMN_NUMBER), "\u{2726} 001");
        assert_eq!(row.marks, "Made by a script: water_ripple(amp=0.6)");
        // the CPS stays: a script's line is still read
        assert!(!row.cell(COLUMN_CPS).is_empty());
        assert_eq!(model.widest_number, "\u{2726} 000");
    }

    #[test]
    fn the_number_column_marks_a_burned_in_line() {
        let view: Arc<(String, String)> = Arc::new(("ja".to_owned(), "pl".to_owned()));
        let mut document = Document::new();
        document.languages = vec!["ja".to_owned(), "pl".to_owned()];
        document.view = Some(Arc::clone(&view));
        document
            .script_info
            .insert("Burned In ja", "[series title]".to_owned());
        let mut line = SubtitleLine::with_text("\u{30de}\u{30b3}");
        "[series title]".clone_into(&mut line.actor);
        "Mako".clone_into(&mut line.note);
        line.view = Some(view);
        let core = core_with(vec![line], document);
        let mut model = GridModel::default();
        model.update(&core);
        let row = &model.rows[0];
        assert_eq!(row.cell(COLUMN_NUMBER), "\u{1f4fa} 001");
        assert_eq!(row.marks, "On screen already: left out of this language");
    }

    #[test]
    fn the_cps_colour_follows_the_thresholds() {
        let colors = colors();
        let (model, _core) = model_for(&["x", &"x".repeat(20), &"x".repeat(31)]);
        let fg = |row: usize| model.rows[row].foreground(COLUMN_CPS, &colors, THRESHOLDS);
        assert_eq!(fg(0), Some(colors.grid_cps_fg_ok));
        assert_eq!(fg(1), Some(colors.grid_cps_fg_medium));
        // plain text reads on the full red background
        assert_eq!(fg(2), None);
    }

    #[test]
    fn the_cps_background_blends_from_warm_to_hot() {
        let colors = colors();
        let background = |cps: f64| cps_background(&colors, cps, THRESHOLDS);
        let (ok, hot) = THRESHOLDS;
        assert_eq!(background(ok), None);
        let warm = colors.grid_cps_bg_warm.to_srgba_unmultiplied();
        let just_past = background(ok + 1e-9).unwrap().to_srgba_unmultiplied();
        let close = just_past.iter().zip(warm).all(|(a, b)| a.abs_diff(b) <= 1);
        assert!(close, "{just_past:?} vs {warm:?}");
        let medium = background(f64::midpoint(ok, hot)).unwrap();
        let at_hot = background(hot).unwrap();
        assert!(colors.grid_cps_bg_warm.a() < medium.a() && medium.a() < at_hot.a());
        assert_eq!(at_hot, colors.grid_cps_bg_hot);
        assert_eq!(background(hot + 10.0), Some(at_hot));
    }

    #[test]
    fn the_note_column_shows_the_note_left_aligned() {
        let mut line = SubtitleLine::with_text("hello");
        "check this".clone_into(&mut line.note);
        let core = core_with(vec![line], Document::default());
        let mut model = GridModel::default();
        model.update(&core);
        assert_eq!(model.rows[0].cell(COLUMN_TEXT + 1), "check this");
        assert_eq!(column_align(COLUMN_TEXT + 1), Align::Min);
    }

    #[test]
    fn a_matched_line_keeps_its_foreground_and_marks_the_match() {
        let (mut model, mut core) = model_for(&["hello world", "goodbye"]);
        let colors = colors();
        "hello".clone_into(&mut core.editor.search.query);
        assert!(model.update(&core));
        let row = &model.rows[0];
        assert_eq!(row.foreground(COLUMN_TEXT, &colors, THRESHOLDS), None);
        assert_eq!(row.matches(COLUMN_TEXT), [(0, 5)]);
        assert!(model.rows[1].matches(COLUMN_TEXT).is_empty());
    }

    #[test]
    fn matches_follow_the_columns_searched_and_mark_the_edited_one() {
        let mut line = SubtitleLine::with_text("mako");
        "Mako".clone_into(&mut line.actor);
        let mut core = core_with(vec![line], Document::default());
        let mut model = GridModel::default();
        "mako".clone_into(&mut core.editor.search.query);
        model.update(&core);
        let row = &model.rows[0];
        assert_eq!(row.matches(COLUMN_ACTOR), [(0, 4)]);
        assert_eq!(row.matches(COLUMN_TEXT), [(0, 4)]);
        assert_eq!(row.active_matches, COLUMN_TEXT);
        core.editor.modal.normal_field = FieldName::Actor;
        assert!(model.update(&core));
        assert_eq!(model.rows[0].active_matches, COLUMN_ACTOR);
        "mako/@t".clone_into(&mut core.editor.search.query);
        assert!(model.update(&core));
        let row = &model.rows[0];
        assert!(row.matches(COLUMN_ACTOR).is_empty());
        assert_eq!(row.matches(COLUMN_TEXT), [(0, 4)]);
        core.editor.search.query = "mako".to_owned();
        core.editor
            .settings
            .edit(|settings| settings.search_all_columns = false);
        assert!(model.update(&core));
        let row = &model.rows[0];
        assert_eq!(row.matches(COLUMN_ACTOR), [(0, 4)]);
        assert!(row.matches(COLUMN_TEXT).is_empty());
    }

    #[test]
    fn chapter_and_karaoke_lines_get_accent_colours() {
        let lines = [("Opening", "[chapter]"), ("la la", "[karaoke]"), ("hi", "")]
            .map(|(text, actor)| {
                let mut line = SubtitleLine::with_text(text);
                actor.clone_into(&mut line.actor);
                line
            })
            .to_vec();
        let core = core_with(lines, Document::default());
        let mut model = GridModel::default();
        model.update(&core);
        let colors = colors();
        let fg = |row: usize| model.rows[row].foreground(COLUMN_TEXT, &colors, THRESHOLDS);
        assert_eq!(fg(0), Some(colors.grid_chapter_fg));
        assert_eq!(fg(1), Some(colors.grid_karaoke_fg));
        assert_eq!(fg(2), None);
        assert_eq!(
            model.rows[1].background(COLUMN_TEXT, &colors, THRESHOLDS),
            Some(colors.grid_karaoke_bg)
        );
    }

    #[test]
    fn a_multilingual_document_titles_its_columns_by_language() {
        let mut document = Document::new();
        document.languages = vec!["ja".to_owned(), "pl".to_owned()];
        document.view = Some(Arc::new(("pl".to_owned(), "ja".to_owned())));
        let core = core_with(vec![SubtitleLine::with_text("a")], document);
        let mut model = GridModel::default();
        model.update(&core);
        assert_eq!(model.title(COLUMN_TEXT), ("pl", ""));
        assert_eq!(model.title(COLUMN_TEXT + 1), ("ja", ""));
    }

    #[test]
    fn furigana_read_the_japanese_column_else_the_note() {
        let lines = || vec![SubtitleLine::with_text("a")];
        let mut model = GridModel::default();
        model.update(&core_with(lines(), Document::new()));
        assert_eq!(model.furigana_column(), Some(COLUMN_TEXT + 1));

        let mut document = Document::new();
        document.languages = vec!["en".to_owned(), "pl".to_owned()];
        document.view = Some(Arc::new(("en".to_owned(), "pl".to_owned())));
        model.update(&core_with(lines(), document));
        assert_eq!(model.furigana_column(), None);

        let mut document = Document::new();
        document.languages = vec!["en".to_owned(), "ja".to_owned()];
        document.view = Some(Arc::new(("en".to_owned(), "ja".to_owned())));
        model.update(&core_with(lines(), document));
        assert_eq!(model.furigana_column(), Some(COLUMN_TEXT + 1));
    }

    #[test]
    fn every_language_shown_gets_a_column_the_edited_one_marked() {
        let view = Arc::new(("en".to_owned(), "note".to_owned()));
        let mut document = Document::new();
        document.languages = ["ja", "pl", "en"].map(str::to_owned).to_vec();
        document.view = Some(Arc::clone(&view));
        document.columns = Some(vec!["all".to_owned()]);
        let mut line = SubtitleLine::with_text("Mako!");
        line.view = Some(view);
        line.texts = vec![
            ("ja".to_owned(), "\u{30de}\u{30b3}".to_owned()),
            ("pl".to_owned(), "Mako!".to_owned()),
        ];
        "shout".clone_into(&mut line.note);
        let core = core_with(vec![line], document);
        let mut model = GridModel::default();
        model.update(&core);
        let columns = COLUMN_TEXT..model.column_count();
        let titles: Vec<String> = columns
            .clone()
            .map(|column| {
                let (title, mark) = model.title(column);
                format!("{title}{mark}")
            })
            .collect();
        let cells: Vec<&str> = columns.map(|column| model.rows[0].cell(column)).collect();
        assert_eq!(titles, ["ja", "pl", "en \u{25cf}", "Note"]);
        assert_eq!(cells, ["\u{30de}\u{30b3}", "Mako!", "Mako!", "shout"]);
        assert_eq!(
            model.column_for_field(FieldName::Text),
            Some(COLUMN_TEXT + 2)
        );
        assert_eq!(
            model.column_for_field(FieldName::Note),
            Some(COLUMN_TEXT + 3)
        );
        assert_eq!(model.furigana_column(), Some(COLUMN_TEXT));
    }

    #[test]
    fn rows_resolve_to_the_lines_they_show_when_scrolled() {
        let texts: Vec<String> = (0..10).map(|n| n.to_string()).collect();
        let lines = texts
            .iter()
            .map(|text| SubtitleLine::with_text(text))
            .collect();
        let mut core = core_with(lines, Document::default());
        core.editor.viewport.top = 4;
        core.editor.viewport.height = 3;
        let mut model = GridModel::default();
        model.update(&core);
        let shown: Vec<usize> = model.rows.iter().map(|row| row.index).collect();
        // three on show and one more as a preview
        assert_eq!(shown, [4, 5, 6, 7]);
        assert_eq!(model.rows[0].cell(COLUMN_NUMBER), "005");
        assert_eq!(model.row_of(6), Some(2));
    }

    #[test]
    fn a_steady_core_changes_nothing() {
        let (mut model, core) = model_for(&["one", "two"]);
        for row in &mut model.rows {
            row.dirty = false;
        }
        assert!(!model.update(&core));
        assert!(model.rows.iter().all(|row| !row.dirty));
    }

    // what a refresh marks dirty

    fn subs(core: &mut Core) -> &mut SubsNamespace {
        &mut core.documents.active_mut().unwrap().document.subs
    }

    /// A model of `count` lines in an 8-row viewport, freshly painted.
    fn shown(count: usize) -> (GridModel, Core) {
        let texts: Vec<String> = (0..count).map(|n| format!("line {n}")).collect();
        let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
        let (mut model, mut core) = model_for(&texts);
        core.editor.viewport.height = 8;
        model.update(&core);
        painted(&mut model);
        (model, core)
    }

    fn painted(model: &mut GridModel) {
        model.header_dirty = false;
        for row in &mut model.rows {
            row.dirty = false;
        }
    }

    fn dirty(model: &GridModel) -> Vec<usize> {
        let rows = model.rows.iter().enumerate();
        rows.filter(|(_, row)| row.dirty)
            .map(|(at, _)| at)
            .collect()
    }

    #[test]
    fn a_refresh_dirties_only_the_rows_that_changed() {
        /// A case's name, its change to the core, the rows it dirties.
        type Case = (&'static str, fn(&mut Core), &'static [usize]);
        let cases: [Case; 4] = [
            (
                "typing",
                |core| "line 0 edited".clone_into(&mut subs(core).line_mut(0).text),
                &[0],
            ),
            (
                "a note",
                |core| "hmm".clone_into(&mut subs(core).line_mut(3).note),
                &[3],
            ),
            ("nothing new", |_| {}, &[]),
            (
                "rows apart",
                |core| {
                    for (index, text) in [(1, "a"), (4, "b"), (5, "c")] {
                        text.clone_into(&mut subs(core).line_mut(index).text);
                    }
                },
                &[1, 4, 5],
            ),
        ];
        for (name, change, expected) in cases {
            let (mut model, mut core) = shown(12);
            change(&mut core);
            model.update(&core);
            assert_eq!(dirty(&model), expected, "{name}");
            assert!(!model.header_dirty, "{name}");
        }
    }

    #[test]
    fn moving_the_cursor_dirties_the_old_and_the_new_row() {
        let (mut model, mut core) = shown(12);
        subs(&mut core).set_current(Some(2));
        model.update(&core);
        painted(&mut model);
        subs(&mut core).set_current(Some(3));
        model.update(&core);
        assert_eq!(dirty(&model), [2, 3]);
    }

    #[test]
    fn a_shorter_window_drops_rows_at_the_tail() {
        let (mut model, mut core) = shown(12);
        let before = model.rows.len();
        core.editor.viewport.height = 5;
        model.update(&core);
        assert!(model.rows.len() < before);
        assert!(dirty(&model).is_empty());
    }

    #[test]
    fn scrolling_dirties_every_row() {
        let (mut model, mut core) = shown(30);
        core.editor.viewport.top = 1;
        model.update(&core);
        assert_eq!(dirty(&model), (0..model.rows.len()).collect::<Vec<_>>());
        assert_eq!(model.rows[0].index, 1);
    }

    #[test]
    fn undo_dirties_only_the_restored_row() {
        let (mut model, mut core) = shown(12);
        "typed".clone_into(&mut subs(&mut core).line_mut(2).text);
        model.update(&core);
        painted(&mut model);
        // what an undo puts back
        "line 2".clone_into(&mut subs(&mut core).line_mut(2).text);
        model.update(&core);
        assert_eq!(dirty(&model), [2]);
    }

    #[test]
    fn a_language_switch_dirties_every_row_and_the_header() {
        let (mut model, mut core) = shown(12);
        let count = subs(&mut core).count();
        for index in 0..count {
            let line = subs(&mut core).line_mut(index);
            line.text = format!("switched {}", line.text);
        }
        model.update(&core);
        assert_eq!(dirty(&model), (0..model.rows.len()).collect::<Vec<_>>());
        painted(&mut model);
        let document = &mut core.documents.active_mut().unwrap().document;
        document.languages = ["en", "ja"].map(str::to_owned).to_vec();
        document.view = Some(Arc::new(("en".to_owned(), "ja".to_owned())));
        model.update(&core);
        assert!(model.header_dirty);
        assert_eq!(dirty(&model), (0..model.rows.len()).collect::<Vec<_>>());
    }

    #[test]
    fn durations_show_seconds_to_two_places() {
        for (duration_ms, expected) in [
            (0, "0.00"),
            (2_345, "2.34"),
            (12_000, "12.00"),
            (99_999, WIDEST_DURATION),
            (-500, "-0.50"),
        ] {
            let mut out = String::new();
            write_duration(&mut out, duration_ms);
            assert_eq!(out, expected);
        }
    }

    #[test]
    fn the_widest_texts_are_as_long_as_any_shown() {
        let mut out = String::new();
        for (value_ms, widest) in [
            (HOUR_MS - 1, WIDEST_TIME[0]),
            (10 * HOUR_MS - 1, WIDEST_TIME[1]),
        ] {
            out.clear();
            write_grid_time(&mut out, value_ms);
            assert_eq!(out.chars().count(), widest.chars().count(), "{out}");
        }
        assert_eq!(format!("{:.1}", 99.94).len(), WIDEST_CPS.len());
    }

    #[test]
    fn grid_times_show_hours_only_past_the_first() {
        let format = |ms: i64| {
            let mut out = String::new();
            write_grid_time(&mut out, ms);
            out
        };
        assert_eq!(format(61_234), "01:01.234");
        assert_eq!(format(3_723_004), "1:02:03.004");
        assert_eq!(format(-5), "00:00.000");
    }

    #[test]
    fn the_cps_counts_what_is_read() {
        assert_eq!(visible_char_count(r"{\i1}ab\Ncd\hx"), 6);
        assert_eq!(visible_char_count("a {b\n} c"), 7);
        assert_eq!(visible_char_count("日本"), 2);
    }

    #[test]
    fn a_line_taller_than_the_viewport_still_shows() {
        let lines: Vec<Arc<SubtitleLine>> = ["a\nb\nc", "d", "e"]
            .map(|text| Arc::new(SubtitleLine::with_text(text)))
            .to_vec();
        assert_eq!(visible_end(&lines, 0, 2, None), 1);
        assert_eq!(visible_end(&lines, 1, 2, None), 3);
        assert_eq!(visible_end(&lines, 1, 1, None), 2);
    }
}
