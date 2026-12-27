//! The eframe app: one loop turn per frame, around the editor's session.
//! Port of `bubblesub2_qt/app.py` and the event half of `window.py`.
//!
//! A turn: [`raw_input_hook`](eframe::App::raw_input_hook) takes the frame's
//! keys before egui sees them and feeds them to the editor; `logic`
//! pumps the session, saves settings, refreshes what changed and asks
//! for the next wake-up; `ui` lays the window out, then pumps again for
//! what a click did. Nothing polls: a frame comes from input, from
//! [`Repaint`] (worker threads, the file watcher, posted jobs) or from
//! the session's or the autosave's next timer.
//!
//! Differences from Python: posted work is run by the session's pump,
//! woken through the jobs' waker, not a Qt signal; the closing guard is
//! the window manager's close (`CancelClose`), as `closeEvent` was.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use eframe::egui::{self, Event, Modifiers, RawInput, Ui, ViewportCommand};
use eframe::egui_wgpu::RenderState;
use visub_cli::setup::Opened;
use visub_core::app_setup::SettingsAutosave;
use visub_core::changes::Topic;
use visub_core::file_watch::NotifyWatcher;
use visub_core::progress::ProgressList;
use visub_core::session::Session;

use crate::clipboard_sync::{ClipboardSync, SystemClipboard};
use crate::colors::ThemedColors;
use crate::dpi;
use crate::keys::{press, take_keys};
use crate::palette;
use crate::pane::{PaneCx, PaneSetup, Repaint};
use crate::window::Window;

/// Refused window close while documents have unsaved changes (Python's
/// `_UNSAVED_CHANGES_MESSAGE`).
const UNSAVED_CHANGES: &str = "Unsaved changes (add ! to :qa to override)";

/// The app: the editor, the window's panes and what keeps them in step.
pub(crate) struct VisubApp {
    opened: Opened,
    colors: ThemedColors,
    window: Window,
    repaint: Repaint,
    autosave: Option<SettingsAutosave>,
    clipboard: ClipboardSync<SystemClipboard>,
    exit_code: Rc<Cell<i32>>,
    /// Topics a pump in `ui` returned, refreshed in the next `logic`.
    pending: Topic,
    /// The modifiers of the last key event, for a text event arriving
    /// without one in its frame.
    held: Modifiers,
}

impl std::fmt::Debug for VisubApp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VisubApp").finish_non_exhaustive()
    }
}

impl VisubApp {
    /// Wires `opened`'s session to the window: the waker, the watcher,
    /// worker threads' topics, the colours and the panes.
    pub(crate) fn new(
        ctx: &egui::Context,
        render_state: Option<RenderState>,
        mut opened: Opened,
        autosave: Option<SettingsAutosave>,
        exit_code: Rc<Cell<i32>>,
    ) -> Self {
        let repaint = Repaint::new(ctx.clone());
        let session = &mut opened.headless.session;
        wire_wakers(session, &repaint);
        let settings = &session.core.editor.settings;
        let colors = ThemedColors::new(&settings.palette.ui);
        ctx.set_visuals(palette::visuals(&colors));
        ctx.set_zoom_factor(dpi::zoom_factor(settings.ui.scale));
        let Session { core, buses, .. } = session;
        let mut window = Window::new(&mut PaneSetup {
            core,
            buses,
            repaint: repaint.clone(),
            render_state,
        });
        window.refresh(Topic::ALL, core);
        Self {
            opened,
            colors,
            window,
            clipboard: ClipboardSync::new(SystemClipboard::new(ctx.clone())),
            repaint,
            autosave,
            exit_code,
            pending: Topic::NONE,
            held: Modifiers::NONE,
        }
    }

    /// Flashes what failed in the plugins' and the document's checks
    /// since the last turn.
    fn flash_failures(&mut self) {
        let failures = self.opened.take_failures();
        if !failures.is_empty() {
            let core = &mut self.session().core;
            core.editor
                .flash(format!("check failed: {}", failures.join("; ")));
        }
    }

    fn session(&mut self) -> &mut Session {
        &mut self.opened.headless.session
    }

    /// Refuses the window manager's close while a document has unsaved
    /// changes, unless the editor asked to quit (`:q!`, `:qa!`).
    fn guard_close(&mut self, ctx: &egui::Context) {
        if !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        let core = &mut self.session().core;
        let modified = core.documents.iter().any(|open| open.history.is_modified());
        if modified && !core.editor.quit_requested {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            core.editor.flash(UNSAVED_CHANGES);
        }
    }
}

/// Pumps `session`; a runaway (subscribers emitting forever) is logged,
/// everything marked for redraw.
fn pump(session: &mut Session) -> Topic {
    session.pump().unwrap_or_else(|runaway| {
        log::error!("{runaway}");
        Topic::ALL
    })
}

/// Wakes the loop for posted jobs, files changed on disk and worker
/// threads' progress: each through [`Repaint::waker`].
fn wire_wakers(session: &mut Session, repaint: &Repaint) {
    session
        .core
        .editor
        .services
        .jobs
        .set_waker(Box::new(repaint.waker()));
    match NotifyWatcher::new(repaint.waker()) {
        Ok(watcher) => session.set_watcher(Box::new(watcher)),
        Err(error) => log::warn!("cannot watch files for changes: {error}"),
    }
    // the progress list's topics go through a relay that wakes the loop,
    // as a channel cannot
    let (to_relay, from_jobs) = mpsc::channel::<Topic>();
    let (to_session, from_relay) = mpsc::channel();
    let wake = repaint.waker();
    let relay = thread::Builder::new().name("topics".into()).spawn(move || {
        for topics in from_jobs {
            if to_session.send(topics).is_err() {
                break;
            }
            wake();
        }
    });
    match relay {
        Ok(_) => {
            session.core.editor.services.jobs.progress = ProgressList::new(Some(to_relay));
            session.set_thread_topics(from_relay);
        }
        Err(error) => log::warn!("cannot follow job progress: {error}"),
    }
}

impl eframe::App for VisubApp {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut RawInput) {
        let focused = raw_input
            .events
            .iter()
            .any(|e| matches!(e, Event::WindowFocused(true)));
        let headless = &mut self.opened.headless;
        let core = &mut headless.session.core;
        if focused {
            self.clipboard.pull(&mut core.editor.clipboard);
        }
        let registry = &headless.registry;
        take_keys(&mut raw_input.events, &mut self.held, |token| {
            press(core, registry, &token);
        });
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.guard_close(ctx);
        // the player first: what it reported reaches the panes this turn
        let media = self.session().core.editor.services.media.drive();
        let topics = pump(self.session()) | media | std::mem::take(&mut self.pending);
        self.flash_failures();
        let core = &self.opened.headless.session.core;
        if core.editor.quit_requested {
            self.exit_code.set(core.editor.exit_code);
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if let Some(autosave) = &mut self.autosave {
            autosave.on_topics(topics);
            if let Err(error) = autosave.pump(&core.editor.settings) {
                log::warn!("cannot save the settings: {error}");
            }
        }
        if topics.intersects(Topic::SETTINGS)
            && self.colors.update(&core.editor.settings.palette.ui)
        {
            ctx.set_visuals(palette::visuals(&self.colors));
        }
        if !topics.is_empty() {
            self.window.refresh(topics, core);
            self.clipboard.push(&core.editor.clipboard);
        }
        let wake = [
            self.opened.headless.session.next_wake(),
            self.autosave.as_ref().and_then(SettingsAutosave::next_wake),
            core.editor.services.media.next_wake(),
        ];
        if let Some(delay) = wake.into_iter().flatten().min() {
            self.repaint.after(delay.max(Duration::from_millis(1)));
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let headless = &mut self.opened.headless;
        let mut cx = PaneCx {
            session: &mut headless.session,
            registry: &headless.registry,
            colors: &self.colors,
            repaint: &self.repaint,
        };
        self.window.ui(ui, &mut cx);
        // what a click did: refreshed next frame
        self.pending |= pump(&mut self.opened.headless.session);
        if !self.pending.is_empty() {
            self.repaint.now();
        }
    }

    fn on_exit(&mut self) {
        let core = &mut self.opened.headless.session.core;
        if let Some(autosave) = &mut self.autosave
            && let Err(error) = autosave.flush(&core.editor.settings)
        {
            log::warn!("cannot save the settings: {error}");
        }
        // as Qt's closeEvent: the band's worker saves what it filled
        core.editor.services.media.stop_video_band();
        // a clean exit; after a crash the copies are what is left
        if let Some(recovery) = &mut core.recovery {
            recovery.close();
        }
    }
}
