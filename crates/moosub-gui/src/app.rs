//! The eframe app: one loop turn per frame, around the editor's session.
//! Its window half is [`crate::window`].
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
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Event, Modifiers, RawInput, Ui, ViewportCommand};
use eframe::egui_wgpu::RenderState;
use moosub_app::App;
use moosub_core::app_setup::SettingsAutosave;
use moosub_core::changes::Topic;
use moosub_core::file_watch::NotifyWatcher;
use moosub_core::progress::ProgressList;
use moosub_core::session::Session;
use moosub_core::timing::{mark, timed};

use crate::clipboard_sync::{ClipboardSync, SystemClipboard};
use crate::colors::ThemedColors;
use crate::dpi;
use crate::keys::{press, take_keys};
use crate::layout;
use crate::lines;
use crate::palette;
use crate::pane::{PaneCx, PaneSetup, Repaint};
use crate::splash_child::{Handoff, SplashChild};
use crate::window::Window;

/// Refused window close while documents have unsaved changes (Python's
/// `_UNSAVED_CHANGES_MESSAGE`).
const UNSAVED_CHANGES: &str = "Unsaved changes (add ! to :qa to override)";

/// The app: the editor, the window's panes and what keeps them in step.
pub(crate) struct MoosubApp {
    app: App,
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
    /// While the window is still opening maximized, or coming back to it
    /// from fullscreen: until when its state is not saved. Some window
    /// managers (xfwm4) ignore the maximized hint at creation, so the
    /// first frame asks again, and the frames before the window manager
    /// obeys would otherwise save it restored.
    opening_maximized: Option<Instant>,
    /// Whether a frame has been laid out: the first is logged.
    shown: bool,
    /// The splash, while it is up over the first frames.
    splash: Option<Handoff>,
}

impl std::fmt::Debug for MoosubApp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MoosubApp").finish_non_exhaustive()
    }
}

impl MoosubApp {
    /// Keeps `splash` up over the first frames, until the window has
    /// settled beneath it.
    pub(crate) fn hand_over(&mut self, splash: SplashChild) {
        self.splash = Some(Handoff::new(splash));
        // the maximize's grace counts from the first frame
        if self.opening_maximized.is_some() {
            self.opening_maximized = Some(Instant::now() + MAXIMIZE_GRACE);
        }
    }

    /// Wires `app`'s session to the window: the waker, the watcher,
    /// worker threads' topics, the colours and the panes.
    pub(crate) fn new(
        ctx: &egui::Context,
        render_state: Option<RenderState>,
        mut app: App,
        autosave: Option<SettingsAutosave>,
        exit_code: Rc<Cell<i32>>,
    ) -> Self {
        let repaint = Repaint::new(ctx.clone());
        let session = app.session_mut();
        let settings_maximized = session.core.editor.settings.ui.window_maximized;
        if settings_maximized {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
        }
        wire_wakers(session, &repaint);
        let settings = &session.core.editor.settings;
        let colors = ThemedColors::new(&settings.palette.ui);
        ctx.set_visuals(palette::visuals(&colors));
        // the zoom keys are bindings (`:zoom_ui`), which save ui.scale
        ctx.options_mut(|options| options.zoom_with_keyboard = false);
        ctx.set_zoom_factor(dpi::zoom_factor(settings.ui.scale));
        let Session { core, buses, .. } = session;
        let mut window = Window::new(&mut PaneSetup {
            core,
            buses,
            repaint: repaint.clone(),
            render_state,
        });
        timed("filling the panes", || window.refresh(Topic::ALL, core));
        Self {
            app,
            colors,
            window,
            clipboard: ClipboardSync::new(SystemClipboard::new(ctx.clone())),
            repaint,
            autosave,
            exit_code,
            pending: Topic::NONE,
            held: Modifiers::NONE,
            opening_maximized: settings_maximized.then(|| Instant::now() + MAXIMIZE_GRACE),
            shown: false,
            splash: None,
        }
    }

    /// Flashes what failed in the plugins' and the document's checks
    /// since the last turn.
    fn flash_failures(&mut self) {
        let failures = self.app.take_failures();
        if !failures.is_empty() {
            let core = &mut self.session().core;
            core.editor
                .flash(format!("check failed: {}", failures.join("; ")));
        }
    }

    fn session(&mut self) -> &mut Session {
        self.app.session_mut()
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
    // the progress list tells the session its topics and wakes the loop
    // itself, from the thread that moved a job on
    let (to_session, from_jobs) = mpsc::channel::<Topic>();
    session.core.editor.services.jobs.progress =
        ProgressList::waking(Some(to_session), Some(Arc::new(repaint.waker())));
    session.set_thread_topics(from_jobs);
}

/// How long a window opening maximized may take to get there before its
/// state counts.
const MAXIMIZE_GRACE: Duration = Duration::from_secs(2);

impl MoosubApp {
    /// Saves the window's maximized state and unmaximized size when
    /// they change, so the next start opens the window the same way.
    /// Switches the window in or out of fullscreen. Leaving it, winit
    /// restores the window unmaximized, so a window that was maximized
    /// is maximized again: the setting still says so, as the state isn't
    /// saved while fullscreen.
    fn toggle_fullscreen(&mut self, ctx: &egui::Context) {
        let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!fullscreen));
        if fullscreen && self.session().core.editor.settings.ui.window_maximized {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
            self.opening_maximized = Some(Instant::now() + MAXIMIZE_GRACE);
        }
    }

    fn remember_window(&mut self, ctx: &egui::Context) {
        let (maximized, size, settling) = ctx.input(|input| {
            let viewport = input.viewport();
            // closing, minimized or fullscreen, the window manager may
            // report it unmaximized: that is not the state to open in next
            // time
            let settling = viewport.close_requested()
                || viewport.minimized == Some(true)
                || viewport.fullscreen == Some(true);
            (
                viewport.maximized,
                viewport.inner_rect.map(|rect| rect.size()),
                settling,
            )
        });
        if settling {
            return;
        }
        if let Some(until) = self.opening_maximized {
            if maximized != Some(true) && Instant::now() < until {
                return;
            }
            self.opening_maximized = None;
        }
        let settings = &mut self.app.session_mut().core.editor.settings;
        if let Some(maximized) = maximized
            && maximized != settings.ui.window_maximized
        {
            log::debug!("window: maximized {maximized}");
            settings.edit(|s| s.ui.window_maximized = maximized);
        }
        if maximized == Some(false)
            && let Some(size) = size
        {
            let size = layout::format_sizes([size.x, size.y]);
            if size != settings.ui.window_size {
                settings.edit(|s| s.ui.window_size = size);
            }
        }
    }
}

impl eframe::App for MoosubApp {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut RawInput) {
        let focused = raw_input
            .events
            .iter()
            .any(|e| matches!(e, Event::WindowFocused(true)));
        let (session, registry) = self.app.session_and_registry();
        let core = &mut session.core;
        if focused {
            self.clipboard.pull(&mut core.editor.registers);
        }
        take_keys(&mut raw_input.events, &mut self.held, |token| {
            press(core, registry, &token);
        });
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.guard_close(ctx);
        self.remember_window(ctx);
        // the player first: what it reported reaches the panes this turn
        let media = self.session().core.editor.services.media.drive();
        let topics = pump(self.session()) | media | std::mem::take(&mut self.pending);
        self.flash_failures();
        if std::mem::take(&mut self.session().core.editor.fullscreen_toggle_requested) {
            self.toggle_fullscreen(ctx);
        }
        let core = &self.app.session().core;
        if core.editor.quit_requested {
            self.exit_code.set(core.editor.exit_code);
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if let Some(autosave) = &mut self.autosave {
            autosave.on_topics(topics);
            if let Err(error) = autosave.pump(&core.editor.settings) {
                log::warn!("cannot save the settings: {error}");
            }
            if let Err(error) = autosave.pump_history(&core.editor) {
                log::warn!("cannot save the command history: {error}");
            }
        }
        if topics.intersects(Topic::SETTINGS) {
            if self.colors.update(&core.editor.settings.palette.ui) {
                ctx.set_visuals(palette::visuals(&self.colors));
            }
            let zoom = dpi::zoom_factor(core.editor.settings.ui.scale);
            if (ctx.zoom_factor() - zoom).abs() > f32::EPSILON {
                ctx.set_zoom_factor(zoom);
            }
        }
        if !topics.is_empty() {
            self.window.refresh(topics, core);
            self.clipboard.push(&core.editor.registers);
        }
        let wake = [
            self.app.session().next_wake(),
            self.autosave.as_ref().and_then(SettingsAutosave::next_wake),
            core.editor.services.media.next_wake(),
        ];
        if let Some(delay) = wake.into_iter().flatten().min() {
            self.repaint.after(delay.max(Duration::from_millis(1)));
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        if !self.shown {
            self.shown = true;
            mark("the first frame");
        }
        if let Some(handoff) = self.splash.take() {
            let wanted = self.session().core.editor.settings.ui.window_maximized;
            let settled = !wanted || ui.ctx().input(|i| i.viewport().maximized == Some(true));
            match handoff.frame(settled) {
                Ok(splash) => drop(splash),
                Err(handoff) => {
                    self.splash = Some(handoff);
                    self.repaint.now();
                }
            }
        }
        let line_width = self.session().core.editor.settings.ui.line_width;
        lines::set_width(ui.ctx(), line_width);
        let (session, registry) = self.app.session_and_registry();
        let mut cx = PaneCx {
            session,
            registry,
            colors: &self.colors,
            repaint: &self.repaint,
        };
        self.window.ui(ui, &mut cx);
        // what a click did: refreshed next frame
        self.pending |= pump(self.app.session_mut());
        if !self.pending.is_empty() {
            self.repaint.now();
        }
    }

    fn on_exit(&mut self) {
        let core = &mut self.app.session_mut().core;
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
