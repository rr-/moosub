//! Allocation budgets for the window shell: PANES.md's "nothing
//! allocates per frame" for what runs every frame while the video
//! plays, the window's refresh, the audio pane's and the footer's text, measured on a
//! steady core. (The core's tests keep their budgets in
//! `visub-core/tests/memory_*.rs`; the window is this binary's.)

#![expect(
    unsafe_code,
    reason = "a global allocator can only be written with unsafe"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::rc::Rc;

use std::sync::Arc;

use eframe::egui::{Context, Event, RawInput, Rect, pos2};
use visub_core::app_setup::load_bundled_keymap;
use visub_core::changes::Topic;
use visub_core::cmd::style_popup::PopupState;
use visub_core::cmd::{Registry, builtin, ex};
use visub_core::document::subtitle::SubtitleLine;
use visub_core::document::{AssStyle, Document, SubsNamespace};
use visub_core::session::{Core, Session};
use visub_core::settings::{Settings, SettingsStore};

use crate::audio::Audio;
use crate::colors::ThemedColors;
use crate::footer::FooterText;
use crate::grid::Grid;
use crate::keys::press;
use crate::pane::{Pane, PaneCx, PaneSetup, Repaint};
use crate::styles::StylesEditor;
use crate::styles::preview::Preview;
use crate::window::Window;

thread_local! {
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

/// Counts this thread's allocations, so parallel tests do not mix.
struct Counting;

fn count() {
    let _ = COUNT.try_with(|count| count.set(count.get() + 1));
}

// SAFETY: every call goes to `System` with the caller's arguments; the
// count is a thread-local that never allocates.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller's contract, passed on to `System`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller's contract, passed on to `System`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract, passed on to `System`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        // SAFETY: the caller's contract, passed on to `System`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn allocations(f: impl FnOnce()) -> usize {
    let before = COUNT.with(Cell::get);
    f();
    COUNT.with(Cell::get) - before
}

/// A session on two open documents, with the bundled keys.
fn session() -> (Session, Registry) {
    let mut session = Session::new(Core::new(SettingsStore::new(Settings::default())));
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    session.core.editor.keymap = Rc::new(load_bundled_keymap(&registry).0);
    for _ in 0..2 {
        session.core.open(Document {
            subs: SubsNamespace::new(["one", "two"].map(SubtitleLine::with_text).to_vec()),
            ..Document::default()
        });
    }
    (session, registry)
}

#[test]
fn the_footer_text_rebuilds_without_allocating() {
    let (mut session, registry) = session();
    press(&mut session.core, &registry, ":");
    press(&mut session.core, &registry, "q");
    let mut text = FooterText::default();
    text.update(&session.core, "日本");
    let used = allocations(|| text.update(&session.core, "日本"));
    assert_eq!(used, 0);
}

#[test]
fn the_window_refreshes_without_allocating() {
    let (mut session, _registry) = session();
    let mut window = Window::new(&mut PaneSetup {
        core: &mut session.core,
        buses: &mut session.buses,
        repaint: Repaint::new(Context::default()),
        render_state: None,
    });
    window.refresh(Topic::ALL, &session.core);
    window.refresh(Topic::ALL, &session.core);
    let used = allocations(|| window.refresh(Topic::ALL, &session.core));
    assert_eq!(used, 0);
}

/// A grid on 200 lines in a 40-row viewport, a search on and the first
/// line made by a script (so its `#` has a tooltip).
fn grid_session(document: Document) -> (Session, Registry, Grid) {
    let (mut session, registry) = session();
    let lines = (0..200).map(|n| {
        let mut line = SubtitleLine::with_text(&format!("{{\\i1}}line {n} of words"));
        line.end_time_ms = 1500;
        if n == 0 {
            "water_ripple(amp=0.6)".clone_into(&mut line.extras_mut().postprocess);
        }
        line
    });
    let index = session.core.open(Document {
        subs: SubsNamespace::new(lines.collect()),
        ..document
    });
    session.core.documents.set_active(Some(index)).unwrap();
    session.core.editor.viewport.height = 40;
    "word".clone_into(&mut session.core.editor.search.query);
    let grid = Grid::new(&mut PaneSetup {
        core: &mut session.core,
        buses: &mut session.buses,
        repaint: Repaint::new(Context::default()),
        render_state: None,
    });
    (session, registry, grid)
}

#[test]
fn the_grid_refreshes_without_allocating() {
    let (session, _registry, mut grid) = grid_session(Document::default());
    grid.refresh(Topic::ALL, &session.core);
    grid.refresh(Topic::ALL, &session.core);
    let used = allocations(|| grid.refresh(Topic::ALL, &session.core));
    assert_eq!(used, 0);
}

#[test]
fn a_multilingual_grid_refreshes_with_one_allocation() {
    let view = Arc::new(("en".to_owned(), "note".to_owned()));
    let mut document = Document::new();
    document.languages = ["ja", "en"].map(str::to_owned).to_vec();
    document.view = Some(view);
    document.columns = Some(vec!["all".to_owned()]);
    let (session, _registry, mut grid) = grid_session(document);
    grid.refresh(Topic::ALL, &session.core);
    grid.refresh(Topic::ALL, &session.core);
    let used = allocations(|| grid.refresh(Topic::ALL, &session.core));
    // `column_keys` borrows the document, so its `Vec` can't be kept
    // between refreshes; a refresh runs on a change, not every frame
    assert_eq!(used, 1);
}

/// The allocations of the grid's own part of a frame with `events`.
fn grid_frame(
    session: &mut Session,
    registry: &Registry,
    grid: &mut Grid,
    ctx: &Context,
    events: Vec<Event>,
) -> usize {
    let colors = ThemedColors::new(&session.core.editor.settings.palette.ui);
    let input = RawInput {
        events,
        screen_rect: Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(900.0, 900.0))),
        ..RawInput::default()
    };
    let repaint = Repaint::new(ctx.clone());
    let mut used = 0;
    let mut output = ctx.run_ui(input, |ui| {
        let mut cx = PaneCx {
            session,
            registry,
            colors: &colors,
            repaint: &repaint,
        };
        used = allocations(|| grid.ui(ui, &mut cx));
    });
    output.textures_delta.clear();
    used
}

#[test]
fn a_steady_grid_frame_lays_nothing_out() {
    let (mut session, registry, mut grid) = grid_session(Document::default());
    let ctx = Context::default();
    grid.refresh(Topic::ALL, &session.core);
    let first = grid_frame(&mut session, &registry, &mut grid, &ctx, Vec::new());
    let mut steady = 0;
    for _ in 0..3 {
        grid.refresh(Topic::ALL, &session.core);
        steady = grid_frame(&mut session, &registry, &mut grid, &ctx, Vec::new());
    }
    // laying out the 41 rows' cells takes thousands; painting them none
    assert!(first > 1000, "{first}");
    assert_eq!(steady, 0);
    // hovering a marked line's `#` shows its tooltip, which allocates
    let over_number = Event::PointerMoved(pos2(10.0, 30.0));
    let mut hovered = 0;
    for _ in 0..3 {
        hovered = grid_frame(
            &mut session,
            &registry,
            &mut grid,
            &ctx,
            vec![over_number.clone()],
        );
    }
    assert!(hovered <= HOVERED_FRAME_BUDGET, "{hovered}");
}

/// What hovering a marked `#` may allocate in a frame: the tooltip's
/// text and egui's area for it, never a row's layout.
const HOVERED_FRAME_BUDGET: usize = 8;

#[test]
fn an_unchanged_style_preview_request_does_not_allocate() {
    let mut preview = Preview::new(Repaint::new(Context::default()));
    let style = AssStyle::default();
    preview.show(&style, "");
    let used = allocations(|| preview.show(&style, ""));
    assert_eq!(used, 0);
}

/// One frame of the styles pane on the edit page, with `fonts` installed
/// fonts, and what it allocated.
fn edit_page_frame_allocations(fonts: usize) -> usize {
    let (mut session, registry) = session();
    let ctx = Context::default();
    let repaint = Repaint::new(ctx.clone());
    let colors = ThemedColors::new(&Settings::default().palette.ui);
    let mut styles = StylesEditor::new(&mut PaneSetup {
        core: &mut session.core,
        buses: &mut session.buses,
        repaint: repaint.clone(),
        render_state: None,
    });
    ex::execute(&mut session.core, &registry, "style_add").unwrap();
    ex::execute(&mut session.core, &registry, "styles").unwrap();
    press(&mut session.core, &registry, "<enter>");
    let editor = &mut session.core.editor;
    editor.installed_fonts = (0..fonts).map(|n| format!("Family {n}")).collect();
    let Some(PopupState::StyleEdit(page)) = editor.overlay.as_mut().and_then(|o| o.popup.as_mut())
    else {
        panic!("the edit page did not open");
    };
    page.edit
        .available_fonts
        .clone_from(&editor.installed_fonts);
    let mut frame = || {
        let mut output = ctx.run_ui(RawInput::default(), |ui| {
            let mut cx = PaneCx {
                session: &mut session,
                registry: &registry,
                colors: &colors,
                repaint: &repaint,
            };
            styles.ui(ui, &mut cx);
        });
        output.textures_delta.clear();
    };
    frame();
    frame();
    allocations(frame)
}

#[test]
fn a_steady_edit_page_frame_does_not_grow_with_the_font_list() {
    let few = edit_page_frame_allocations(4);
    let many = edit_page_frame_allocations(4000);
    assert!(few < 2000, "{few} allocations in a steady frame");
    assert!(many <= few + 8, "{few} with 4 fonts, {many} with 4000");
}

#[test]
fn the_audio_pane_refreshes_without_allocating() {
    let (mut session, _registry) = session();
    let mut audio = Audio::new(&mut PaneSetup {
        core: &mut session.core,
        buses: &mut session.buses,
        repaint: Repaint::new(Context::default()),
        render_state: None,
    });
    audio.refresh(Topic::ALL, &session.core);
    audio.refresh(Topic::ALL, &session.core);
    let used = allocations(|| audio.refresh(Topic::ALL, &session.core));
    assert_eq!(used, 0);
}

#[test]
fn a_steady_audio_frame_paints_without_allocating() {
    let (mut session, registry) = session();
    let ctx = Context::default();
    let repaint = Repaint::new(ctx.clone());
    let mut audio = Audio::new(&mut PaneSetup {
        core: &mut session.core,
        buses: &mut session.buses,
        repaint: Repaint::new(ctx.clone()),
        render_state: None,
    });
    audio.refresh(Topic::ALL, &session.core);
    let colors = ThemedColors::new(&Settings::default().palette.ui);
    let mut frame = || {
        let mut used = 0;
        let mut output = ctx.run_ui(RawInput::default(), |ui| {
            let mut cx = PaneCx {
                session: &mut session,
                registry: &registry,
                colors: &colors,
                repaint: &repaint,
            };
            used = allocations(|| audio.ui(ui, &mut cx));
        });
        output.textures_delta.clear();
        used
    };
    // the first frames lay out the texts and grow the buffers
    frame();
    frame();
    assert_eq!(frame(), 0);
}
