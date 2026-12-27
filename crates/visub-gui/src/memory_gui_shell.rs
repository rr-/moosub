//! Allocation budgets for the window shell: PANES.md's "nothing
//! allocates per frame" for what runs every frame while the video
//! plays, the window's refresh and the footer's text, measured on a
//! steady core. (The core's tests keep their budgets in
//! `visub-core/tests/memory_*.rs`; the window is this binary's.)

#![expect(
    unsafe_code,
    reason = "a global allocator can only be written with unsafe"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::rc::Rc;

use eframe::egui::Context;
use visub_core::app_setup::load_bundled_keymap;
use visub_core::changes::Topic;
use visub_core::cmd::{Registry, builtin};
use visub_core::document::subtitle::SubtitleLine;
use visub_core::document::{Document, SubsNamespace};
use visub_core::session::{Core, Session};
use visub_core::settings::{Settings, SettingsStore};

use crate::footer::FooterText;
use crate::keys::press;
use crate::pane::{PaneSetup, Repaint};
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
