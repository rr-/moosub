//! Tests of the grid widget.

use std::sync::Arc;

use eframe::egui::{
    Context, Event, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, RawInput, Rect,
    TouchPhase, pos2, vec2,
};
use moosub_core::app_setup::load_bundled_keymap;
use moosub_core::cmd::{Registry, builtin};
use moosub_core::document::subtitle::SubtitleLine;
use moosub_core::document::{Document, SubsNamespace};
use moosub_core::field_edit::{CursorAt, FieldEdit};
use moosub_core::session::{Core, Session};
use moosub_core::settings::{Settings, SettingsStore};
use moosub_core::state::VimMode;
use moosub_lua::plugins::Plugins;

use super::*;
use crate::colors::ThemedColors;
use crate::grid::model::CurrentMode;
use crate::pane::{PaneSetup, Repaint};

const SCREEN: Rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(900.0, 400.0));

struct Fixture {
    session: Session,
    registry: Registry,
    /// Keeps the Lua commands alive.
    _plugins: Plugins,
    colors: ThemedColors,
    ctx: Context,
    grid: Grid,
    /// What each frame refreshes the grid for.
    topics: Topic,
}

impl Fixture {
    /// A grid on 50 lines, the second of them two lines tall.
    fn new() -> Self {
        let mut session = Session::new(Core::new(SettingsStore::new(Settings::default())));
        let mut registry = Registry::new();
        builtin::register(&mut registry).unwrap();
        // the editor's own commands that are Lua, as `scroll_grid`
        let plugins = Plugins::load(None, None, &mut registry);
        session.core.editor.keymap = Arc::new(load_bundled_keymap(&registry).0);
        let lines = (0..50)
            .map(|n| {
                let text = if n == 1 {
                    "two\\Nlines\ntall".to_owned()
                } else {
                    format!("line {n}")
                };
                let mut line = SubtitleLine::with_text(&text);
                line.start_time_ms = n * 1000;
                line.end_time_ms = n * 1000 + 900;
                line
            })
            .collect();
        session.core.open(Document {
            subs: SubsNamespace::new(lines),
            ..Document::default()
        });
        let colors = ThemedColors::new(&session.core.editor.settings.palette.ui);
        let ctx = Context::default();
        let grid = Grid::new(&mut PaneSetup {
            core: &mut session.core,
            buses: &mut session.buses,
            repaint: Repaint::new(ctx.clone()),
            render_state: None,
        });
        Self {
            session,
            registry,
            _plugins: plugins,
            colors,
            ctx,
            grid,
            topics: Topic::ALL,
        }
    }

    /// Refreshes the grid and runs a frame with `events`.
    fn frame(&mut self, events: Vec<Event>) {
        self.grid.refresh(self.topics, &self.session.core);
        let input = RawInput {
            events,
            screen_rect: Some(SCREEN),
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
            self.grid.ui(ui, &mut cx);
        });
        output.textures_delta.clear();
        self.grid.refresh(self.topics, &self.session.core);
    }

    /// Clicks the middle of row `row` on show.
    fn click(&mut self, row: usize, modifiers: Modifiers) {
        let paint = &self.grid.rows[row];
        let pos = pos2(300.0, f32::midpoint(paint.top, paint.bottom));
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers,
        };
        self.frame(vec![Event::PointerMoved(pos)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)]);
    }

    fn core(&self) -> &Core {
        &self.session.core
    }

    fn current(&self) -> Option<usize> {
        self.core().documents.active()?.document.subs.current_sub()
    }
}

#[test]
fn the_viewport_takes_the_whole_rows_that_fit() {
    let mut fixture = Fixture::new();
    fixture.frame(Vec::new());
    let unit = fixture.grid.laid.as_ref().unwrap().unit;
    let body = SCREEN.height() - fixture.grid.rows[0].top;
    assert_eq!(
        fixture.core().editor.viewport.height,
        rows_that_fit(body, unit)
    );
}

#[test]
fn rows_are_whole_multiples_of_a_plain_row() {
    let mut fixture = Fixture::new();
    fixture.frame(Vec::new());
    fixture.frame(Vec::new());
    let unit = fixture.grid.laid.as_ref().unwrap().unit;
    let heights: Vec<f32> = fixture.grid.rows[..3]
        .iter()
        .map(|row| (row.bottom - row.top) / unit)
        .collect();
    // a newline makes a line two rows tall; a `\N` stays on its row
    assert_eq!(heights, [1.0, 2.0, 1.0]);
}

#[test]
fn a_click_selects_the_line_of_its_row() {
    let mut fixture = Fixture::new();
    fixture.frame(Vec::new());
    fixture.click(3, Modifiers::NONE);
    assert_eq!(fixture.current(), Some(3));
}

#[test]
fn a_press_selects_before_the_release() {
    let mut fixture = Fixture::new();
    fixture.frame(Vec::new());
    let paint = &fixture.grid.rows[4];
    let pos = pos2(300.0, f32::midpoint(paint.top, paint.bottom));
    fixture.frame(vec![Event::PointerMoved(pos)]);
    fixture.frame(vec![Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    }]);
    assert_eq!(fixture.current(), Some(4));
}

#[test]
fn a_click_in_text_normal_mode_takes_the_edit_along() {
    let mut fixture = Fixture::new();
    let core = &mut fixture.session.core;
    let subs = &mut core.documents.active_mut().unwrap().document.subs;
    let edit = FieldEdit::start(subs, FieldName::Text, false, CursorAt::End);
    core.editor.modal.field_edit = edit;
    core.editor.modal.mode = VimMode::TextNormal;
    fixture.frame(Vec::new());
    fixture.click(3, Modifiers::NONE);
    let edit = fixture.core().editor.modal.field_edit.as_ref().unwrap();
    assert_eq!((edit.subtitle_index, edit.buffer()), (3, "line 3"));
    // the editor sits over row 3's text cell, which no galley paints
    let text = fixture
        .grid
        .model
        .column_for_field(FieldName::Text)
        .unwrap();
    assert!(fixture.grid.rows[3].cells[text].galley.is_none());
    assert!(fixture.grid.rows[0].cells[text].galley.is_some());
}

#[test]
fn entering_an_edit_lays_out_only_its_row() {
    let mut fixture = Fixture::new();
    fixture.frame(Vec::new());
    let galley = |fixture: &Fixture, row: usize| {
        let cell = &fixture.grid.rows[row].cells[COLUMN_TEXT];
        Arc::clone(&cell.galley.as_ref().unwrap().1)
    };
    let before = galley(&fixture, 5);
    let core = &mut fixture.session.core;
    let subs = &mut core.documents.active_mut().unwrap().document.subs;
    subs.set_current(Some(0));
    core.editor.modal.field_edit = FieldEdit::start(subs, FieldName::Text, false, CursorAt::End);
    fixture.frame(Vec::new());
    fixture.frame(Vec::new());
    assert!(fixture.grid.rows[0].cells[COLUMN_TEXT].galley.is_none());
    assert!(Arc::ptr_eq(&before, &galley(&fixture, 5)));
}

#[test]
fn furigana_on_flash_what_the_dictionary_is_doing() {
    let mut fixture = Fixture::new();
    fixture.topics = Topic::CURSOR;
    fixture.frame(Vec::new());
    assert_eq!(fixture.core().editor.flash, None);
    fixture
        .session
        .core
        .editor
        .settings
        .edit(|settings| settings.furigana = true);
    fixture.grid.refresh(Topic::SETTINGS, &fixture.session.core);
    fixture.frame(Vec::new());
    // a build with the dictionary says it is getting it (or why not), one
    // without says it is not installed
    let flash = fixture.core().editor.flash.clone();
    if cfg!(feature = "furigana") {
        assert!(flash.is_some_and(|flash| flash.starts_with("furigana:")));
    } else {
        assert_eq!(flash.as_deref(), Some(FURIGANA_MISSING));
    }
    // once per change of the settings
    fixture.session.core.editor.clear_flash();
    fixture.frame(Vec::new());
    assert_eq!(fixture.core().editor.flash, None);
}

#[test]
fn a_click_resolves_to_the_line_when_scrolled() {
    let mut fixture = Fixture::new();
    fixture.frame(Vec::new());
    fixture.session.core.editor.viewport.top = 10;
    fixture.frame(Vec::new());
    fixture.click(0, Modifiers::NONE);
    assert_eq!(fixture.current(), Some(10));
}

#[test]
fn the_wheel_scrolls_two_lines_a_notch() {
    let mut fixture = Fixture::new();
    fixture.frame(Vec::new());
    let wheel = |delta: f32, source| Event::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: vec2(0.0, delta),
        phase: TouchPhase::Move,
        source,
        modifiers: Modifiers::NONE,
    };
    fixture.frame(vec![Event::PointerMoved(pos2(300.0, 200.0))]);
    fixture.frame(vec![wheel(-1.0, MouseWheelSource::Wheel)]);
    assert_eq!(fixture.core().editor.viewport.top, 2);
    // the system's coasting after a flick scrolls nothing
    fixture.frame(vec![wheel(-1.0, MouseWheelSource::Momentum)]);
    assert_eq!(fixture.core().editor.viewport.top, 2);
}

#[test]
fn wheel_notches_are_at_least_one_either_way() {
    let cases = [
        (MouseWheelUnit::Line, 1.0, MouseWheelSource::Wheel, Some(1)),
        (
            MouseWheelUnit::Line,
            -3.0,
            MouseWheelSource::Wheel,
            Some(-3),
        ),
        (
            MouseWheelUnit::Point,
            10.0,
            MouseWheelSource::Trackpad,
            Some(1),
        ),
        (
            MouseWheelUnit::Point,
            -120.0,
            MouseWheelSource::Trackpad,
            Some(-2),
        ),
        (MouseWheelUnit::Point, 0.0, MouseWheelSource::Trackpad, None),
        (MouseWheelUnit::Line, 1.0, MouseWheelSource::Momentum, None),
    ];
    for (unit, delta, source, expected) in cases {
        assert_eq!(wheel_notches(unit, delta, source), expected, "{delta}");
    }
}

#[test]
fn text_columns_share_what_the_fixed_ones_leave() {
    let mut edges = Vec::new();
    column_edges(10.0, 700.0, [40.0, 80.0, 80.0, 50.0], 2, &mut edges);
    assert_eq!(
        edges,
        [10.0, 50.0, 130.0, 210.0, 310.0, 410.0, 460.0, 585.0, 710.0]
    );
}

#[test]
fn a_row_is_found_by_its_height() {
    let rows = [(10.0, 28.0), (28.0, 64.0), (64.0, 82.0)];
    assert_eq!(row_at(rows.into_iter(), 30.0), Some(1));
    assert_eq!(row_at(rows.into_iter(), 28.0), Some(1));
    assert_eq!(row_at(rows.into_iter(), 82.0), None);
    assert_eq!(row_at(rows.into_iter(), 5.0), None);
}

#[test]
fn the_field_editor_covers_the_cell_and_room_to_edit() {
    let cell = Rect::from_min_max(pos2(100.0, 40.0), pos2(200.0, 58.0));
    let text = cell.shrink2(vec2(CELL_PADDING, 0.0));
    let rect = inline_editor_rect(cell, text, SCREEN, 16.0, 1, INLINE_EDITOR_MIN_WIDTH);
    assert_eq!(rect.min, pos2(104.0, 41.0));
    // a narrow column still gets room to edit in
    assert_eq!(rect.width(), INLINE_EDITOR_MIN_WIDTH);
    assert_eq!(rect.height(), 17.0);
    // but no more than the pane has
    let near_edge = cell.translate(vec2(700.0, 0.0));
    let text = near_edge.shrink2(vec2(CELL_PADDING, 0.0));
    let rect = inline_editor_rect(near_edge, text, SCREEN, 16.0, 1, INLINE_EDITOR_MIN_WIDTH);
    assert_eq!(rect.right(), SCREEN.right());
}

#[test]
fn a_text_columns_editor_stays_inside_its_column() {
    let cell = Rect::from_min_max(pos2(100.0, 40.0), pos2(200.0, 58.0));
    let text = cell.shrink2(vec2(CELL_PADDING, 0.0));
    let rect = inline_editor_rect(cell, text, SCREEN, 16.0, 1, 0.0);
    assert_eq!(rect.right(), cell.right());
}

#[test]
fn char_index_counts_characters_before_a_byte() {
    assert_eq!(char_index("日本語", 3), 1);
    assert_eq!(char_index("日本語", 4), 1);
    assert_eq!(char_index("ab", 9), 2);
}

#[test]
fn the_current_line_is_pale_while_the_keys_work_on_the_timing() {
    let mut fixture = Fixture::new();
    fixture.frame(Vec::new());
    let current = |fixture: &Fixture| fixture.grid.model.rows[0].current;
    assert_eq!(current(&fixture), Some(CurrentMode::Focused));
    for (mode, back, shown) in [
        (VimMode::Timing, VimMode::Normal, CurrentMode::Unfocused),
        (VimMode::TextInsert, VimMode::Normal, CurrentMode::Focused),
        // the command line counts as the mode it goes back to
        (
            VimMode::CommandLine,
            VimMode::Timing,
            CurrentMode::Unfocused,
        ),
        (VimMode::TextNormal, VimMode::Normal, CurrentMode::Focused),
    ] {
        let modal = &mut fixture.session.core.editor.modal;
        modal.mode = mode;
        modal.command_line_return = back;
        fixture.grid.model.rows[0].dirty = false;
        // a mode change alone recolours the line
        fixture.grid.refresh(Topic::MODE, &fixture.session.core);
        assert_eq!(current(&fixture), Some(shown));
        assert!(fixture.grid.model.rows[0].dirty);
    }
}

#[test]
fn a_popup_key_does_not_refresh_the_rows() {
    let mut fixture = Fixture::new();
    fixture.frame(Vec::new());
    assert!(fixture.grid.model.rows[0].current.is_some());
    // the cursor moves behind the pane's back: only a topic it listens
    // to shows it
    fixture
        .session
        .core
        .documents
        .active_mut()
        .unwrap()
        .document
        .subs
        .set_current(Some(4));
    fixture.grid.refresh(Topic::OVERLAY, &fixture.session.core);
    assert!(fixture.grid.model.rows[0].current.is_some());
    fixture.grid.refresh(Topic::CURSOR, &fixture.session.core);
    assert!(fixture.grid.model.rows[0].current.is_none());
}
