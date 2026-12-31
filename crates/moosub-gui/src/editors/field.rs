//! The field editor: the current line's text, edited in place in the grid's
//! row. With the spell-check highlighter, and the window's
//! `_apply_field_edit`, which fed it core's field edit.
//!
//! The grid hosts it: it calls [`FieldEditor::show`] with the current
//! row's field rect each frame, as Python's grid hosts the editor widget.
//! It is display-only, as Python's was: the core owns the text, the cursor
//! and the selection, and keys go to the core. It shows them see-through,
//! so the row's own highlight shows behind the text: a block cursor (a
//! thin one in insert mode), visual mode's selection, misspelt words with
//! a wavy underline, the checkers' problems with a dotted one.
//!
//! It is also an input method's seat ([`ImeSeat`]) in insert mode: the
//! preedit shows inline at the caret, marked with a bar under it in the
//! cursor's colour, the cursor after it, where typing goes on; the
//! candidate window goes to the caret it painted.
//!
//! What is laid out is rebuilt only when something it shows changed (in
//! [`Pane::refresh`] and the preedit's setter); a steady frame paints the
//! cached galley and marks.
//!
//! Differences from Python: the text is never wrapped and a long line
//! scrolls sideways to keep the cursor in view, as Qt's `NoWrap` did;
//! there is nothing to scroll vertically (Qt's `_keep_top`), so the first
//! line always shows at the top. The underlines are drawn by hand: egui's
//! text has only a straight one.

use std::ops::Range;
use std::sync::Arc;

use eframe::egui::text::{CCursor, LayoutJob, TextFormat};
use eframe::egui::{Color32, FontId, Galley, Painter, Rect, Stroke, Ui, Vec2, pos2, vec2};
use moosub_core::changes::Topic;
use moosub_core::document::Document;
use moosub_core::field_edit::{FieldEdit, FieldName};
use moosub_core::problems::checking_language;
use moosub_core::session::Core;
use moosub_core::spellcheck::SpellChecker;
use moosub_core::state::VimMode;

use crate::colors::ThemedColors;
use crate::editors::ime::ImeSeat;
use crate::fonts::FONT_SIZE;
use crate::pane::{Pane, PaneCx, PaneSetup};

/// The editor's font: monospace, as Python's.
pub(crate) fn font() -> FontId {
    FontId::monospace(FONT_SIZE)
}

/// The insert mode cursor's width: two points, so that one painted
/// between pixels still shows as a line (Qt's was a device pixel).
const THIN_CURSOR: f32 = 2.0;
/// How thick the bar under a preedit is.
const PREEDIT_BAR: f32 = 2.0;
/// A wavy underline's half period and height.
const WAVE_STEP: f32 = 2.0;
const WAVE_HEIGHT: f32 = 2.0;
/// A dotted underline's spacing.
const DOT_STEP: f32 = 2.0;

/// What the editor shows of core's field edit, kept between refreshes.
#[derive(Debug, Default)]
struct FieldView {
    /// Whether there is a field edit to show.
    shown: bool,
    field: Option<FieldName>,
    text: String,
    /// The cursor, a byte offset into `text`.
    cursor: usize,
    /// Visual mode's selection, in bytes.
    selection: Vec<Range<usize>>,
    /// Insert mode: a thin cursor and the preedit shown.
    insert: bool,
    /// Misspelt words' byte spans.
    misspelled: Vec<Range<usize>>,
    /// The checkers' problems' byte spans, never empty.
    problems: Vec<Range<usize>>,
    /// What the spans were found with.
    checked: Checked,
}

/// What the spelling and the problems depend on besides the text: when
/// it changes, they are found again. The dictionary finishing its load,
/// `zg` and `:language` all change it (Python re-set the text, and with
/// it the highlighter, on every sync).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Checked {
    spellcheck: bool,
    /// [`SpellChecker::version`], `None` before there is a checker.
    spelling: Option<u64>,
    /// Where the document's language comes from, as written.
    language: String,
}

impl Checked {
    /// Whether `core` would check differently than this; never allocates.
    fn is_stale(&self, core: &Core) -> bool {
        let editor = &core.editor;
        self.spellcheck != editor.settings.spellcheck_enabled
            || self.spelling != spelling_version(core)
            || core
                .documents
                .active()
                .is_some_and(|open| self.language != language_source(&open.document))
    }

    fn update(&mut self, core: &Core) {
        self.spellcheck = core.editor.settings.spellcheck_enabled;
        self.spelling = spelling_version(core);
        self.language.clear();
        if let Some(open) = core.documents.active() {
            self.language.push_str(language_source(&open.document));
        }
    }
}

fn spelling_version(core: &Core) -> Option<u64> {
    core.editor
        .services
        .spell
        .borrow()
        .get()
        .map(SpellChecker::version)
}

/// What the document's checking language is made from
/// (`document_language`'s input), so a change shows without allocating.
fn language_source(document: &Document) -> &str {
    match &document.view {
        Some(view) => &view.0,
        None => document
            .script_info
            .get("Language")
            .map_or("", String::as_str),
    }
}

impl FieldView {
    /// Takes in `edit`, in `mode`; whether anything shown changed.
    fn update(&mut self, edit: &FieldEdit, mode: VimMode, core: &Core) -> bool {
        let text_changed =
            !self.shown || self.field != Some(edit.field) || self.text != edit.buffer();
        let insert = mode == VimMode::TextInsert;
        let selection = edit.selections();
        let changed = text_changed
            || self.cursor != edit.cursor()
            || self.insert != insert
            || self.selection != selection;
        self.shown = true;
        self.field = Some(edit.field);
        if text_changed {
            self.text.clear();
            self.text.push_str(edit.buffer());
        }
        self.cursor = edit.cursor();
        self.insert = insert;
        self.selection = selection;
        if text_changed || self.checked.is_stale(core) {
            self.check(core);
            return true;
        }
        changed
    }

    /// Puts the view away: there is no field edit; whether it was shown.
    const fn hide(&mut self) -> bool {
        std::mem::replace(&mut self.shown, false)
    }

    /// Finds the misspelt words and, in a subtitle's text, the problems
    /// (`SpellCheckHighlighter.highlightBlock`).
    fn check(&mut self, core: &Core) {
        self.misspelled.clear();
        self.problems.clear();
        let Some(open) = core.documents.active() else {
            self.checked.update(core);
            return;
        };
        let document = &open.document;
        let editor = &core.editor;
        // problem checkers read a subtitle's text, not its note
        if self.field == Some(FieldName::Text) {
            let language = checking_language(document);
            let found = editor
                .services
                .problems
                .borrow_mut()
                .text_problems(&self.text, &language);
            let text = &self.text;
            self.problems.extend(found.iter().filter_map(|problem| {
                let start = problem.start.min(text.len());
                // an empty span (a missing space) still gets one character
                let end = problem.end.max(next_boundary(text, start)).min(text.len());
                (end > start).then_some(start..end)
            }));
        }
        if editor.settings.spellcheck_enabled {
            let mut spell = editor.services.spell.borrow_mut();
            let found = spell.for_document(document).find_misspellings(&self.text);
            self.misspelled
                .extend(found.into_iter().map(|(start, end)| start..end));
        }
        // after the check, which may have made the spell checker
        self.checked.update(core);
    }
}

/// The byte offset of the character after the one at `offset` in `text`.
fn next_boundary(text: &str, offset: usize) -> usize {
    text.get(offset..)
        .and_then(|rest| rest.chars().next())
        .map_or(offset, |next| offset + next.len_utf8())
}

/// An underline, relative to the galley.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Mark {
    /// Wavy (a misspelling) or dotted (a problem).
    wavy: bool,
    left: f32,
    right: f32,
    /// The underline's top.
    y: f32,
}

/// The shown text laid out, with what is painted around it.
#[derive(Debug)]
struct Layout {
    galley: Arc<Galley>,
    /// The cursor (before the preedit), relative to the galley; as tall
    /// as its row.
    caret: Rect,
    /// How wide the preedit is; 0 without one.
    preedit_width: f32,
    /// The cursor's width: a character's in a block, or thin.
    cursor_width: f32,
    marks: Vec<Mark>,
    /// What it was laid out for.
    pixels_per_point: f32,
    text_color: Color32,
    selection_color: Color32,
}

/// The text shown: the buffer with the preedit inserted at the cursor in
/// insert mode, and where the buffer's offsets land in it.
struct Shown<'a> {
    view: &'a FieldView,
    /// The preedit, when it shows.
    preedit: &'a str,
    text: String,
}

impl<'a> Shown<'a> {
    fn new(view: &'a FieldView, preedit: &'a str) -> Self {
        let preedit = if view.insert { preedit } else { "" };
        let (before, after) = view.text.split_at(view.cursor);
        Self {
            view,
            preedit,
            text: [before, preedit, after].concat(),
        }
    }

    /// Where byte `offset` of the buffer is in the shown text: after the
    /// preedit when past the cursor, or at the cursor when a span starts
    /// there.
    fn byte(&self, offset: usize, starts: bool) -> usize {
        let cursor = self.view.cursor;
        if offset > cursor || (starts && offset == cursor) {
            offset + self.preedit.len()
        } else {
            offset
        }
    }

    /// The character index of the shown text's byte `offset`.
    fn char_index(&self, offset: usize) -> usize {
        self.text[..offset].chars().count()
    }
}

impl Layout {
    fn build(view: &FieldView, preedit: &str, ui: &Ui, colors: &ThemedColors) -> Self {
        let shown = Shown::new(view, preedit);
        let font = font();
        let plain = TextFormat::simple(font.clone(), colors.window_fg);
        let mut job = LayoutJob::default();
        job.wrap.max_width = f32::INFINITY;
        let text = &shown.text;
        let selected = TextFormat {
            background: colors.field_edit_selection_bg,
            ..plain.clone()
        };
        let mut shown_to = 0;
        for range in &view.selection {
            let start = shown.byte(range.start, true).max(shown_to);
            let end = shown.byte(range.end, false).max(start);
            job.append(&text[shown_to..start], 0.0, plain.clone());
            job.append(&text[start..end], 0.0, selected.clone());
            shown_to = end;
        }
        job.append(&text[shown_to..], 0.0, plain);
        let galley = ui.painter().layout_job(job);
        let pos = |offset: usize| galley.pos_from_cursor(CCursor::new(shown.char_index(offset)));
        let cursor = shown.byte(view.cursor, false);
        let caret = pos(cursor);
        let preedit_width = pos(cursor + shown.preedit.len()).left() - caret.left();
        // a block covers the character under it, as wide as a kanji is;
        // past the line's end it is as wide as an 'M'
        let under = text[cursor..].chars().next().filter(|c| *c != '\n');
        let cursor_width = if view.insert {
            THIN_CURSOR
        } else if let Some(c) = under {
            pos(cursor + c.len_utf8()).left() - caret.left()
        } else {
            ui.fonts_mut(|fonts| fonts.glyph_width(&font, 'M'))
        };
        let mut marks = Vec::new();
        let spans = (view.misspelled.iter().map(|span| (true, span)))
            .chain(view.problems.iter().map(|span| (false, span)));
        for (wavy, span) in spans {
            let start = shown.byte(span.start, true);
            let end = shown.byte(span.end, false).max(start);
            // one mark per line the span covers
            let mut line_start = start;
            for segment in text[start..end].split('\n') {
                let line_end = line_start + segment.len();
                if line_end > line_start {
                    let left = pos(line_start);
                    marks.push(Mark {
                        wavy,
                        left: left.left(),
                        right: pos(line_end).left(),
                        y: left.bottom() - WAVE_HEIGHT - 1.0,
                    });
                }
                line_start = line_end + 1;
            }
        }
        Self {
            galley,
            caret,
            preedit_width,
            cursor_width,
            marks,
            pixels_per_point: ui.ctx().pixels_per_point(),
            text_color: colors.window_fg,
            selection_color: colors.field_edit_selection_bg,
        }
    }

    /// Whether it still matches the screen's scale and the theme.
    fn is_fresh(&self, ui: &Ui, colors: &ThemedColors) -> bool {
        (self.pixels_per_point - ui.ctx().pixels_per_point()).abs() <= f32::EPSILON
            && self.text_color == colors.window_fg
            && self.selection_color == colors.field_edit_selection_bg
    }
}

/// The field editor, hosted by [`crate::grid::Grid`].
#[derive(Debug, Default)]
pub(crate) struct FieldEditor {
    view: FieldView,
    /// What an input method is composing, shown at the caret.
    preedit: String,
    /// `None` when stale.
    layout: Option<Layout>,
    /// How far a long line is scrolled sideways, in points.
    scroll_x: f32,
    /// The caret and the field, as painted last, in screen points.
    caret_rect: Option<Rect>,
    field_rect: Option<Rect>,
}

impl FieldEditor {
    pub(crate) fn new(setup: &mut PaneSetup<'_>) -> Self {
        let mut editor = Self::default();
        editor.refresh(Topic::ALL, setup.core);
        editor
    }

    /// Keeps the caret, and the preedit after it, in a field `width`
    /// wide (Qt's `ensureCursorVisible`).
    fn scroll_to_caret(&mut self, layout: &Layout, width: f32) {
        let left = layout.caret.left();
        let right = left + layout.preedit_width + layout.cursor_width;
        if right - self.scroll_x > width {
            self.scroll_x = right - width;
        }
        if left < self.scroll_x {
            self.scroll_x = left;
        }
        self.scroll_x = self.scroll_x.max(0.0);
    }
}

impl Pane for FieldEditor {
    fn topics(&self) -> Topic {
        Topic::DOCUMENT | Topic::CURSOR | Topic::MODE | Topic::OVERLAY | Topic::SETTINGS
    }

    fn refresh(&mut self, _topics: Topic, core: &Core) {
        let changed = if let Some(edit) = core.editor.modal.field_edit.as_ref() {
            self.view.update(edit, core.editor.modal.mode, core)
        } else {
            self.scroll_x = 0.0;
            self.view.hide()
        };
        if changed {
            self.layout = None;
        }
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        self.show(ui, cx, ui.max_rect());
    }
}

impl FieldEditor {
    /// Paints the editor over `rect`, the current row's field, with
    /// `ui`'s painter clipped to it: the editor lays nothing out in `ui`,
    /// so a frame allocates nothing.
    pub(crate) fn show(&mut self, ui: &Ui, cx: &PaneCx<'_>, rect: Rect) {
        if !self.view.shown {
            self.caret_rect = None;
            self.field_rect = None;
            return;
        }
        let colors = cx.colors;
        let layout = match self.layout.take() {
            Some(layout) if layout.is_fresh(ui, colors) => layout,
            _ => Layout::build(&self.view, &self.preedit, ui, colors),
        };
        self.scroll_to_caret(&layout, rect.width());
        let origin = rect.min - vec2(self.scroll_x, 0.0);
        let painter = ui.painter_at(rect);
        let cursor_color = colors.field_edit_cursor_block;
        let caret = layout.caret.translate(origin.to_vec2());
        if layout.preedit_width > 0.0 {
            // the composition is laid out with the text: mark it, and keep
            // the cursor at its end, where typing goes on
            let bar = Rect::from_min_size(
                pos2(caret.left(), caret.bottom() - PREEDIT_BAR),
                vec2(layout.preedit_width, PREEDIT_BAR),
            );
            painter.rect_filled(bar, 0.0, cursor_color);
        }
        let cursor = Rect::from_min_size(
            pos2(caret.left() + layout.preedit_width, caret.top()),
            vec2(layout.cursor_width, caret.height()),
        );
        // under the text, as Qt painted it before the text
        painter.rect_filled(cursor, 0.0, cursor_color);
        painter.galley(origin, Arc::clone(&layout.galley), layout.text_color);
        for mark in &layout.marks {
            let color = if mark.wavy {
                colors.spellcheck_underline
            } else {
                colors.problem_underline
            };
            paint_mark(&painter, mark, origin.to_vec2(), color);
        }
        self.caret_rect = Some(caret.intersect(rect));
        self.field_rect = Some(rect);
        self.layout = Some(layout);
    }
}

/// Draws `mark`, moved by `offset`: a zigzag for a misspelling, dots for
/// a problem. Each piece is its own small shape, so nothing allocates.
fn paint_mark(painter: &Painter, mark: &Mark, offset: Vec2, color: Color32) {
    let right = mark.right + offset.x;
    let y = mark.y + offset.y;
    let mut x = mark.left + offset.x;
    if mark.wavy {
        let stroke = Stroke::new(1.0, color);
        let mut down = true;
        while x < right {
            let next = (x + WAVE_STEP).min(right);
            let (from, to) = if down {
                (0.0, WAVE_HEIGHT)
            } else {
                (WAVE_HEIGHT, 0.0)
            };
            painter.line_segment([pos2(x, y + from), pos2(next, y + to)], stroke);
            down = !down;
            x = next;
        }
    } else {
        while x < right {
            let dot = Rect::from_min_size(pos2(x, y + WAVE_HEIGHT), vec2(1.0, 1.0));
            painter.rect_filled(dot, 0.0, color);
            x += DOT_STEP;
        }
    }
}

impl ImeSeat for FieldEditor {
    fn set_preedit(&mut self, preedit: &str, core: &Core) {
        if self.preedit != preedit {
            preedit.clone_into(&mut self.preedit);
            self.layout = None;
        }
        // a commit's text shows in the frame the preedit goes away
        self.refresh(Topic::ALL, core);
    }

    fn begin_frame(&mut self) {
        // a host that skips `show` (the current row scrolled away) must
        // not leave the candidate window at last frame's caret
        self.caret_rect = None;
        self.field_rect = None;
    }

    fn caret_rect(&self) -> Option<Rect> {
        self.caret_rect
    }

    fn text_rect(&self) -> Option<Rect> {
        self.field_rect
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;
    use std::sync::Arc;

    use eframe::egui::{Color32, Context, Event, ImeEvent, Key, Modifiers, RawInput, Shape};
    use moosub_core::app_setup::load_bundled_keymap;
    use moosub_core::cmd::{Registry, builtin, ex};
    use moosub_core::document::subtitle::SubtitleLine;
    use moosub_core::document::{Document, SubsNamespace};
    use moosub_core::problems::{Problem, TextChecker};
    use moosub_core::session::Session;
    use moosub_core::settings::{Settings, SettingsStore};

    use super::*;
    use crate::editors::ime::Ime;
    use crate::keys::{press, take_keys};
    use crate::pane::Repaint;

    /// Flags every `...` as a bad ellipsis.
    struct Dots;

    impl TextChecker for Dots {
        fn check(&self, text: &str, _language: &str, found: &mut Vec<Problem>) {
            found.extend(
                text.match_indices("...")
                    .map(|(start, dots)| Problem::new(start, start + dots.len(), "bad ellipsis")),
            );
        }
    }

    /// A command line seat that is never typed into here.
    struct NoSeat;

    impl ImeSeat for NoSeat {
        fn set_preedit(&mut self, _preedit: &str, _core: &Core) {}

        fn caret_rect(&self) -> Option<Rect> {
            None
        }
    }

    struct Fixture {
        session: Session,
        registry: Registry,
        colors: ThemedColors,
        ctx: Context,
        editor: FieldEditor,
        ime: Ime,
    }

    impl Fixture {
        /// An editor on one line of `text`, with the bundled keys and no
        /// spell checking (no dictionary is installed for the tests).
        fn new(text: &str) -> Self {
            let settings = Settings {
                spellcheck_enabled: false,
                ..Settings::default()
            };
            let mut session = Session::new(Core::new(SettingsStore::new(settings)));
            let mut registry = Registry::new();
            builtin::register(&mut registry).unwrap();
            let core = &mut session.core;
            core.editor.keymap = Arc::new(load_bundled_keymap(&registry).0);
            core.editor
                .services
                .problems
                .borrow_mut()
                .register_text_checker("dots", Rc::new(Dots));
            core.open(Document {
                subs: SubsNamespace::new(vec![SubtitleLine::with_text(text)]),
                ..Document::default()
            });
            let colors = ThemedColors::new(&session.core.editor.settings.palette.ui);
            Self {
                session,
                registry,
                colors,
                ctx: Context::default(),
                editor: FieldEditor::default(),
                ime: Ime::default(),
            }
        }

        fn press(&mut self, keys: &[&str]) {
            for key in keys {
                press(&mut self.session.core, &self.registry, key);
            }
            self.editor.refresh(Topic::ALL, &self.session.core);
        }

        /// Paints a frame `width` wide after `events` reach the IME.
        fn frame(&mut self, width: f32, events: Vec<Event>) {
            let input = RawInput {
                events,
                ..RawInput::default()
            };
            let repaint = Repaint::new(self.ctx.clone());
            let mut output = self.ctx.run_ui(input, |ui| {
                let mut cx = PaneCx {
                    session: &mut self.session,
                    registry: &self.registry,
                    colors: &self.colors,
                    repaint: &repaint,
                };
                self.ime
                    .take_events(ui, &mut cx, &mut NoSeat, &mut self.editor);
                let rect = Rect::from_min_size(pos2(10.0, 10.0), vec2(width, 40.0));
                self.editor.show(ui, &cx, rect);
                self.ime.place(ui, &NoSeat, &self.editor);
            });
            output.textures_delta.clear();
            self.editor.refresh(Topic::ALL, &self.session.core);
        }

        fn layout(&self) -> &Layout {
            self.editor.layout.as_ref().expect("painted")
        }
    }

    fn preedit(text: &str) -> Event {
        Event::Ime(ImeEvent::Preedit {
            text: text.to_owned(),
            active_range_chars: None,
        })
    }

    #[test]
    fn the_field_editor_underlines_problems() {
        let mut fixture = Fixture::new("ab\nc...");
        fixture.press(&["e", "<esc>"]);
        assert_eq!(fixture.editor.view.problems, vec![4..7]);
        fixture.frame(300.0, Vec::new());
        let layout = fixture.layout();
        let [mark] = layout.marks.as_slice() else {
            panic!("one mark: {:?}", layout.marks);
        };
        assert!(!mark.wavy);
        // on the second line, under "...", not under "c"
        let first_row = layout.galley.rows[0].rect().bottom();
        assert!(mark.y > first_row, "{mark:?} below {first_row}");
        assert!(mark.left > 0.0 && mark.right > mark.left);
    }

    #[test]
    fn a_note_is_not_checked_for_problems() {
        let mut fixture = Fixture::new("a...");
        let core = &mut fixture.session.core;
        ex::execute(core, &fixture.registry, "start_field_edit text").unwrap();
        fixture.editor.refresh(Topic::ALL, &fixture.session.core);
        assert_eq!(fixture.editor.view.problems, vec![1..4]);
        let core = &mut fixture.session.core;
        core.documents
            .active_mut()
            .unwrap()
            .document
            .subs
            .line_mut(0)
            .note = "b...".to_owned();
        ex::execute(core, &fixture.registry, "start_field_edit note").unwrap();
        fixture.editor.refresh(Topic::ALL, &fixture.session.core);
        assert_eq!(fixture.editor.view.text, "b...");
        assert!(fixture.editor.view.problems.is_empty());
    }

    #[test]
    fn nothing_shows_without_a_field_edit() {
        let mut fixture = Fixture::new("one");
        fixture.press(&[]);
        fixture.frame(300.0, Vec::new());
        assert!(fixture.editor.layout.is_none());
        assert_eq!(fixture.editor.caret_rect(), None);
    }

    #[test]
    fn normal_mode_shows_a_block_and_insert_mode_a_thin_cursor() {
        let mut fixture = Fixture::new("abc");
        fixture.press(&["e", "<esc>"]);
        fixture.frame(300.0, Vec::new());
        let block = fixture.layout().cursor_width;
        assert!(block > THIN_CURSOR);
        fixture.press(&["i"]);
        fixture.frame(300.0, Vec::new());
        assert!((fixture.layout().cursor_width - THIN_CURSOR).abs() < f32::EPSILON);
    }

    /// Feeds `events` through the window's key path (`take_keys`), as
    /// the app's input hook does, into the core.
    fn type_events(fixture: &mut Fixture, mut events: Vec<Event>) {
        let mut held = Modifiers::NONE;
        take_keys(&mut events, &mut held, |token| {
            press(&mut fixture.session.core, &fixture.registry, &token);
        });
        assert!(events.is_empty(), "every key and text event is taken");
        fixture.editor.refresh(Topic::ALL, &fixture.session.core);
    }

    fn key(key: Key) -> Event {
        Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    #[test]
    fn typing_in_insert_mode_edits_the_text() {
        let mut fixture = Fixture::new("abc");
        let events = vec![
            key(Key::E),
            Event::Text("e".into()),
            key(Key::Escape),
            key(Key::Num0),
            Event::Text("0".into()),
            key(Key::I),
            Event::Text("i".into()),
            key(Key::X),
            Event::Text("x".into()),
            key(Key::Y),
            Event::Text("y".into()),
        ];
        type_events(&mut fixture, events);
        assert_eq!(fixture.editor.view.text, "xyabc");
    }

    /// Fills of the rects painted in `color`, as `(width, height)`.
    fn painted(fixture: &mut Fixture, color: Color32) -> Vec<(f32, f32)> {
        let repaint = Repaint::new(fixture.ctx.clone());
        let mut output = fixture.ctx.run_ui(RawInput::default(), |ui| {
            let cx = PaneCx {
                session: &mut fixture.session,
                registry: &fixture.registry,
                colors: &fixture.colors,
                repaint: &repaint,
            };
            let rect = Rect::from_min_size(pos2(10.0, 10.0), vec2(300.0, 40.0));
            fixture.editor.show(ui, &cx, rect);
        });
        output.textures_delta.clear();
        output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Rect(rect) if rect.fill == color => {
                    Some((rect.rect.width(), rect.rect.height()))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_caret_is_painted_in_normal_and_in_insert_mode() {
        let mut fixture = Fixture::new("abc");
        let color = fixture.colors.field_edit_cursor_block;
        fixture.press(&["e", "<esc>"]);
        let block = painted(&mut fixture, color);
        assert_eq!(block.len(), 1, "{block:?}");
        assert!(block[0].0 > 4.0 && block[0].1 > 4.0, "{block:?}");
        fixture.press(&["i"]);
        let thin = painted(&mut fixture, color);
        assert_eq!(thin.len(), 1, "{thin:?}");
        assert!(thin[0].0 >= 2.0 && thin[0].1 > 4.0, "{thin:?}");
    }

    #[test]
    fn a_block_is_as_wide_as_the_character_under_it() {
        // egui ships no CJK font, but its emoji font's glyphs are wider
        // than the monospace font's, as a kanji is
        let mut fixture = Fixture::new("a\u{1f642}");
        fixture.press(&["e", "<esc>"]);
        fixture.frame(300.0, Vec::new());
        let layout = fixture.layout();
        let wide = layout.galley.rect.width() - layout.caret.left();
        assert!((layout.cursor_width - wide).abs() < 0.01, "{wide}");
        fixture.press(&["h"]);
        fixture.frame(300.0, Vec::new());
        let narrow = fixture.layout().cursor_width;
        assert!(wide > narrow + 0.5, "{wide} against {narrow}");
    }

    #[test]
    fn visual_mode_selects_both_ends_characters() {
        let mut fixture = Fixture::new("abcd");
        fixture.press(&["e", "<esc>", "0", "v", "l"]);
        assert_eq!(
            fixture.editor.view.selection,
            vec![Range { start: 0, end: 2 }]
        );
        fixture.frame(300.0, Vec::new());
        let shown = Shown::new(&fixture.editor.view, "");
        assert_eq!(shown.text, "abcd");
    }

    #[test]
    fn the_preedit_shows_at_the_cursor_and_the_commit_types_it() {
        let mut fixture = Fixture::new("ab");
        fixture.press(&["A"]);
        assert_eq!(
            fixture.session.core.editor.modal.mode,
            VimMode::TextInsert,
            "{:?}",
            fixture.session.core.editor.flash
        );
        fixture.frame(300.0, Vec::new());
        let caret = fixture.editor.caret_rect().expect("painted");
        fixture.frame(300.0, vec![preedit("にほん")]);
        assert_eq!(fixture.editor.preedit, "にほん");
        assert_eq!(
            Shown::new(&fixture.editor.view, &fixture.editor.preedit).text,
            "abにほん"
        );
        let layout = fixture.layout();
        assert!(layout.preedit_width > 0.0);
        // the candidate window stays at the caret, before the composition
        let at = fixture.editor.caret_rect().unwrap();
        assert!((at.left() - caret.left()).abs() < 1.0, "{at:?} {caret:?}");
        fixture.frame(300.0, vec![Event::Ime(ImeEvent::Commit("日本".to_owned()))]);
        assert_eq!(fixture.editor.preedit, "");
        // painted in the commit's frame, not one frame of neither
        assert_eq!(fixture.layout().galley.text(), "ab日本");
        let edit = fixture
            .session
            .core
            .editor
            .modal
            .field_edit
            .as_ref()
            .unwrap();
        assert_eq!(edit.buffer(), "ab日本");
        fixture.frame(300.0, Vec::new());
        assert!(fixture.layout().preedit_width.abs() < f32::EPSILON);
        assert!(fixture.editor.caret_rect().unwrap().left() > caret.left());
    }

    #[test]
    fn the_preedit_goes_away_with_insert_mode() {
        let mut fixture = Fixture::new("ab");
        fixture.press(&["e"]);
        fixture.frame(300.0, vec![preedit("に")]);
        fixture.press(&["<esc>"]);
        fixture.frame(300.0, Vec::new());
        assert_eq!(fixture.editor.preedit, "");
        assert!(fixture.layout().preedit_width.abs() < f32::EPSILON);
    }

    #[test]
    fn a_long_line_scrolls_to_keep_the_cursor_in_view() {
        let mut fixture = Fixture::new(&"x".repeat(200));
        fixture.press(&["e"]);
        fixture.frame(100.0, Vec::new());
        let caret = fixture.editor.caret_rect().unwrap();
        assert!(fixture.editor.scroll_x > 0.0);
        assert!(caret.right() <= 110.0 + f32::EPSILON, "{caret:?}");
        fixture.press(&["<esc>", "0"]);
        fixture.frame(100.0, Vec::new());
        assert!(fixture.editor.scroll_x.abs() < f32::EPSILON);
    }

    #[test]
    fn a_new_line_never_scrolls_the_first_one_away() {
        let mut fixture = Fixture::new("first line");
        fixture.press(&["i"]);
        fixture.frame(300.0, Vec::new());
        let top = fixture.editor.caret_rect().unwrap().top();
        fixture.press(&["<enter>"]);
        fixture.frame(300.0, Vec::new());
        assert_eq!(fixture.layout().galley.rows.len(), 2);
        // the first line still starts at the field's top
        assert!((fixture.layout().galley.rows[0].rect().top()).abs() < f32::EPSILON);
        assert!(fixture.editor.caret_rect().unwrap().top() > top);
    }

    #[test]
    fn a_frame_without_the_editor_forgets_its_caret() {
        let mut fixture = Fixture::new("ab");
        fixture.press(&["e"]);
        fixture.frame(300.0, Vec::new());
        assert!(fixture.editor.caret_rect().is_some());
        // the host skips `show`: its row scrolled away
        let repaint = Repaint::new(fixture.ctx.clone());
        let mut output = fixture.ctx.clone().run_ui(RawInput::default(), |ui| {
            let mut cx = PaneCx {
                session: &mut fixture.session,
                registry: &fixture.registry,
                colors: &fixture.colors,
                repaint: &repaint,
            };
            fixture
                .ime
                .take_events(ui, &mut cx, &mut NoSeat, &mut fixture.editor);
        });
        output.textures_delta.clear();
        assert_eq!(fixture.editor.caret_rect(), None);
        assert_eq!(fixture.editor.text_rect(), None);
    }

    #[test]
    fn what_the_checks_depend_on_rechecks() {
        let mut fixture = Fixture::new("c...");
        fixture.press(&["e"]);
        let checked = fixture.editor.view.checked.clone();
        assert!(!checked.spellcheck);
        assert_eq!(checked.language, "");
        // `:language` and the spelling toggle send no text change
        let core = &mut fixture.session.core;
        core.editor
            .settings
            .edit(|settings| settings.spellcheck_enabled = true);
        let open = core.documents.active_mut().unwrap();
        open.document
            .script_info
            .insert("Language", "fr".to_owned());
        assert!(fixture.editor.view.checked.is_stale(&fixture.session.core));
        fixture
            .editor
            .refresh(Topic::DOCUMENT, &fixture.session.core);
        let checked = &fixture.editor.view.checked;
        assert!(checked.spellcheck);
        assert_eq!(checked.language, "fr");
        // the spell checker now exists, its version kept
        assert!(checked.spelling.is_some());
        assert!(!checked.is_stale(&fixture.session.core));
    }

    #[test]
    fn spans_after_the_cursor_move_past_the_preedit() {
        let view = FieldView {
            text: "abcd".to_owned(),
            cursor: 2,
            insert: true,
            ..FieldView::default()
        };
        let shown = Shown::new(&view, "日");
        assert_eq!(shown.text, "ab日cd");
        assert_eq!(shown.byte(1, true), 1);
        assert_eq!(shown.byte(2, false), 2);
        assert_eq!(shown.byte(2, true), 5);
        assert_eq!(shown.byte(3, false), 6);
        assert_eq!(shown.char_index(6), 4);
        // outside insert mode the preedit never shows
        let normal = FieldView {
            insert: false,
            ..view
        };
        assert_eq!(Shown::new(&normal, "日").text, "abcd");
    }

    #[test]
    fn an_empty_problem_span_still_covers_a_character() {
        assert_eq!(next_boundary("aé", 1), 3);
        assert_eq!(next_boundary("a", 1), 1);
    }

    #[test]
    fn a_steady_refresh_keeps_the_layout() {
        let mut fixture = Fixture::new("abc");
        fixture.press(&["e"]);
        fixture.frame(300.0, Vec::new());
        let galley = Arc::clone(&fixture.layout().galley);
        fixture.editor.refresh(Topic::CURSOR, &fixture.session.core);
        fixture.frame(300.0, Vec::new());
        assert!(Arc::ptr_eq(&galley, &fixture.layout().galley));
    }
}
