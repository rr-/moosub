//! The pane API: what every part of the window (the grid, the editors,
//! the popups, the video, the audio view, the footer) implements, and
//! what it is handed. PANES.md, next to Cargo.toml, says who owns which.
//!
//! The loop turn, which the app runs once per egui frame:
//!
//! 1. keys go to the editor ([`crate::keys`]);
//! 2. the session is pumped: posted work runs, queued events reach their
//!    subscribers, and what changed comes back as [`Topic`]s;
//! 3. each pane whose [`Pane::topics`] meet them gets
//!    [`Pane::refresh`], where it rebuilds what it shows from the core;
//! 4. the window lays the panes out and calls [`Pane::ui`] on each,
//!    which paints from what `refresh` kept and may act on the core
//!    (a click runs a command); the session is pumped again after.
//!
//! No pane polls. What the core announces arrives as topics; a pane that
//! needs a finer event subscribes to the session's buses once, in its
//! constructor ([`PaneSetup::buses`]), keeping what the event says for
//! its next `refresh`. Work on other threads (a decoder, a spectrogram)
//! wakes the loop through [`Repaint::waker`], and sends its result
//! through a channel the pane drains in `refresh` or `ui`.

use std::fmt;
use std::time::Duration;

use eframe::egui::{Context, Ui};
use eframe::egui_wgpu::RenderState;
use visub_core::changes::Topic;
use visub_core::cmd::Registry;
use visub_core::session::{Buses, Core, Session};

use crate::colors::ThemedColors;

/// Asks egui for another frame: now, later, or from another thread.
#[derive(Clone)]
pub(crate) struct Repaint {
    ctx: Context,
}

impl fmt::Debug for Repaint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Repaint")
    }
}

impl Repaint {
    pub(crate) const fn new(ctx: Context) -> Self {
        Self { ctx }
    }

    /// Another frame as soon as possible (an animation's next step).
    pub(crate) fn now(&self) {
        self.ctx.request_repaint();
    }

    /// Another frame after `delay` at the latest (a timer's).
    pub(crate) fn after(&self, delay: Duration) {
        self.ctx.request_repaint_after(delay);
    }

    /// Wakes the loop from any thread; the next frame pumps the session.
    pub(crate) fn waker(&self) -> impl Fn() + Send + Sync + 'static {
        let ctx = self.ctx.clone();
        move || ctx.request_repaint()
    }

    /// The egui context, for what this API does not cover (fonts,
    /// textures, viewport commands). It has no wgpu render state: that is
    /// [`PaneSetup::render_state`].
    pub(crate) const fn ctx(&self) -> &Context {
        &self.ctx
    }
}

/// What a pane is built with, once, before the first frame.
pub(crate) struct PaneSetup<'a> {
    /// The documents and the editor, as they are at start-up.
    pub(crate) core: &'a mut Core,
    /// The session's event buses, to subscribe to (`buses.subs`,
    /// `buses.session`, `buses.settings`...); the subscription lasts as
    /// long as the session, which outlives every pane.
    pub(crate) buses: &'a mut Buses,
    /// Kept (it is `Clone`) for wake-ups from other threads.
    pub(crate) repaint: Repaint,
    /// wgpu's device, queue, target format and renderer: a pane that
    /// paints with wgpu builds its pipeline here, in `new`, and keeps it
    /// in `render_state.renderer.write().callback_resources`, where its
    /// paint callback's `prepare` and `paint` find it (as `spikes/video`
    /// and `spikes/spectro` do). A clone shares it. `None` only if eframe
    /// runs without wgpu.
    pub(crate) render_state: Option<RenderState>,
}

impl fmt::Debug for PaneSetup<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PaneSetup").finish_non_exhaustive()
    }
}

/// What a pane is handed each frame.
pub(crate) struct PaneCx<'a> {
    pub(crate) session: &'a mut Session,
    /// The commands, for running one ([`PaneCx::run`]).
    pub(crate) registry: &'a Registry,
    /// The theme's colours; the app's single instance, rebuilt when the
    /// theme changes. Never build another or derive one while painting.
    pub(crate) colors: &'a ThemedColors,
    pub(crate) repaint: &'a Repaint,
}

impl fmt::Debug for PaneCx<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PaneCx").finish_non_exhaustive()
    }
}

impl PaneCx<'_> {
    pub(crate) const fn core(&self) -> &Core {
        &self.session.core
    }

    pub(crate) const fn core_mut(&mut self) -> &mut Core {
        &mut self.session.core
    }

    /// Marks `topics` stale after a change to the core no command made
    /// (commands announce their own), so the panes showing them are
    /// refreshed at the next pump.
    pub(crate) fn touch(&mut self, topics: Topic) {
        self.session.core.editor.changes.notify(topics);
    }

    /// Runs `command` as typed after `:`; a failure is flashed in the
    /// footer, as a key's would be.
    pub(crate) fn run(&mut self, command: &str) {
        let core = &mut self.session.core;
        if let Err(error) = visub_core::cmd::ex::execute(core, self.registry, command) {
            core.editor.flash(error.to_string());
        }
    }
}

/// A part of the window.
pub(crate) trait Pane {
    /// The topics after which what the pane shows is stale.
    fn topics(&self) -> Topic;

    /// Rebuilds what the pane shows after `topics` (some of
    /// [`topics`](Self::topics)) changed; also called once before the
    /// first frame with [`Topic::ALL`].
    fn refresh(&mut self, topics: Topic, core: &Core) {
        let _ = (topics, core);
    }

    /// Paints the pane into `ui`, whose max rect is the pane's, and
    /// handles its pointer input.
    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>);
}

/// A pane shown over the window's middle while the editor has it open
/// (the styles editor, the metadata editor, the text list popup).
pub(crate) trait Popup: Pane {
    fn is_open(&self, core: &Core) -> bool;

    /// How much taller than the shared popup budget it wants to be when
    /// `content_width` wide (the style preview's strip).
    fn extra_height(&self, content_width: f32) -> f32 {
        let _ = content_width;
        0.0
    }
}

/// Calls [`Pane::refresh`] if `topics` meet the pane's.
pub(crate) fn refresh_if_stale(pane: &mut dyn Pane, topics: Topic, core: &Core) {
    let wanted = pane.topics() & topics;
    if !wanted.is_empty() {
        pane.refresh(wanted, core);
    }
}

/// The placeholder a stub pane draws until its module is ported.
pub(crate) fn placeholder(ui: &mut Ui, cx: &PaneCx<'_>, name: &str) {
    let rect = ui.max_rect();
    ui.painter().text(
        rect.center(),
        eframe::egui::Align2::CENTER_CENTER,
        name,
        eframe::egui::FontId::proportional(14.0),
        cx.colors.placeholder_fg,
    );
}
