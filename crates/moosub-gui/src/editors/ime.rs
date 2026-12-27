//! Input method support, shared by the command line and the field
//! editor. Port of `bubblesub2_qt/ime.py`'s `InputMethodSink`, with what
//! `spikes/ime` learnt of egui's IME events.
//!
//! An input method composes text (the preedit) before it commits it.
//! [`Ime`] asks for one while the editor takes text (insert mode, the
//! command line), shows the preedit in the seat the mode types into and
//! types the commit through the core, as a key would. A seat is anything
//! that can show a preedit at its caret ([`ImeSeat`]): the footer's
//! command line, and the field editor.
//!
//! egui turns the platform's input method on while a frame sets
//! `PlatformOutput::ime`, and off for a frame that does not; that output
//! also tells it where the candidate window goes (the caret).
//!
//! Differences from Python: Qt asked the focused widget for the cursor
//! rect through `inputMethodQuery`; here the seat hands the caret rect it
//! painted last.

use eframe::egui::output::IMEOutput;
use eframe::egui::{Event, IMEPurpose, ImeEvent, Rect, Ui};
use moosub_core::session::Core;
use moosub_core::state::VimMode;

use crate::pane::PaneCx;

/// Where an input method's preedit shows.
pub(crate) trait ImeSeat {
    /// Shows `preedit` at the caret; an empty one clears it.
    fn set_preedit(&mut self, preedit: &str, core: &Core);

    /// The caret as last painted, in screen points; `None` while hidden.
    fn caret_rect(&self) -> Option<Rect>;

    /// Where the text edits, for the platform to keep clear of.
    fn text_rect(&self) -> Option<Rect> {
        self.caret_rect()
    }

    /// A frame starts, before the panes paint: forget last frame's caret,
    /// for a seat whose host may skip painting it.
    fn begin_frame(&mut self) {}
}

/// Which seat the editor's mode types into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seat {
    CommandLine,
    FieldEditor,
}

impl Seat {
    /// The seat for `core`'s mode; `None` while it takes no text.
    fn of(core: &Core) -> Option<Self> {
        if !core.editor.takes_text() {
            return None;
        }
        Some(if core.editor.modal.mode == VimMode::CommandLine {
            Self::CommandLine
        } else {
            Self::FieldEditor
        })
    }

    fn pick<'s>(
        self,
        command_line: &'s mut dyn ImeSeat,
        field_editor: &'s mut dyn ImeSeat,
    ) -> &'s mut dyn ImeSeat {
        match self {
            Self::CommandLine => command_line,
            Self::FieldEditor => field_editor,
        }
    }
}

/// The input method's state, owned by the window and run once per frame.
#[derive(Debug, Default)]
pub(crate) struct Ime {
    /// The seat that was taking text last frame.
    seat: Option<Seat>,
}

impl Ime {
    /// Takes the frame's IME events into the seat the mode types into,
    /// before the panes paint, so a preedit shows in the frame it came
    /// in. A seat the mode left loses its preedit, as Python's `sync`
    /// reset the input method.
    pub(crate) fn take_events(
        &mut self,
        ui: &Ui,
        cx: &mut PaneCx<'_>,
        command_line: &mut dyn ImeSeat,
        field_editor: &mut dyn ImeSeat,
    ) {
        field_editor.begin_frame();
        let seat = Seat::of(cx.core());
        if self.seat != seat {
            if let Some(old) = self.seat {
                old.pick(command_line, field_editor)
                    .set_preedit("", cx.core());
            }
            self.seat = seat;
        }
        let Some(seat) = seat else {
            return;
        };
        let target = seat.pick(command_line, field_editor);
        ui.input(|input| {
            for event in &input.events {
                match event {
                    Event::Ime(ImeEvent::Preedit { text, .. }) => {
                        target.set_preedit(text, cx.core());
                    }
                    Event::Ime(ImeEvent::Commit(text)) => {
                        // typed first, so the seat shows the text as the
                        // preedit goes, without a frame of neither
                        cx.core_mut().editor.type_text(text);
                        target.set_preedit("", cx.core());
                    }
                    // the window lost focus, and the input method with it
                    // (egui no longer sends `ImeEvent::Disabled`): Qt
                    // dropped the preedit too
                    Event::WindowFocused(false) => target.set_preedit("", cx.core()),
                    _ => {}
                }
            }
        });
    }

    /// Asks egui for the input method while the editor takes text, with
    /// the caret the seat painted this frame for the candidate window.
    pub(crate) fn place(&self, ui: &Ui, command_line: &dyn ImeSeat, field_editor: &dyn ImeSeat) {
        let seat = match self.seat {
            Some(Seat::CommandLine) => command_line,
            Some(Seat::FieldEditor) => field_editor,
            None => return,
        };
        let Some(cursor_rect) = seat.caret_rect() else {
            return;
        };
        let to_global = ui
            .ctx()
            .layer_transform_to_global(ui.layer_id())
            .unwrap_or_default();
        let rect = seat.text_rect().unwrap_or(cursor_rect);
        ui.output_mut(|output| {
            output.ime = Some(IMEOutput {
                purpose: IMEPurpose::Normal,
                rect: to_global * rect,
                cursor_rect: to_global * cursor_rect,
                should_interrupt_composition: false,
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use eframe::egui::{Context, RawInput, pos2};
    use moosub_core::app_setup::load_bundled_keymap;
    use moosub_core::cmd::{Registry, builtin};
    use moosub_core::session::Session;
    use moosub_core::settings::{Settings, SettingsStore};

    use super::*;
    use crate::colors::ThemedColors;
    use crate::keys::press;
    use crate::pane::Repaint;

    /// A seat that keeps what it was shown.
    #[derive(Default)]
    struct Shown {
        preedit: String,
    }

    impl ImeSeat for Shown {
        fn set_preedit(&mut self, preedit: &str, _core: &Core) {
            preedit.clone_into(&mut self.preedit);
        }

        fn caret_rect(&self) -> Option<Rect> {
            Some(Rect::from_min_size(pos2(10.0, 20.0), (1.0, 12.0).into()))
        }
    }

    struct Fixture {
        session: Session,
        registry: Registry,
        colors: ThemedColors,
        ctx: Context,
        ime: Ime,
        command_line: Shown,
        field_editor: Shown,
    }

    impl Fixture {
        fn new() -> Self {
            let mut session = Session::new(Core::new(SettingsStore::new(Settings::default())));
            let mut registry = Registry::new();
            builtin::register(&mut registry).unwrap();
            session.core.editor.keymap = Arc::new(load_bundled_keymap(&registry).0);
            let colors = ThemedColors::new(&session.core.editor.settings.palette.ui);
            Self {
                session,
                registry,
                colors,
                ctx: Context::default(),
                ime: Ime::default(),
                command_line: Shown::default(),
                field_editor: Shown::default(),
            }
        }

        fn press(&mut self, key: &str) {
            press(&mut self.session.core, &self.registry, key);
        }

        /// Runs a frame with `events`; whether it asked for the IME.
        fn frame(&mut self, events: Vec<Event>) -> bool {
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
                    .take_events(ui, &mut cx, &mut self.command_line, &mut self.field_editor);
                self.ime.place(ui, &self.command_line, &self.field_editor);
            });
            output.textures_delta.clear();
            output.platform_output.ime.is_some()
        }
    }

    fn preedit(text: &str) -> Event {
        Event::Ime(ImeEvent::Preedit {
            text: text.to_owned(),
            active_range_chars: None,
        })
    }

    #[test]
    fn the_command_line_shows_the_preedit_and_takes_the_commit() {
        let mut fixture = Fixture::new();
        assert!(!fixture.frame(vec![preedit("ma")]));
        assert_eq!(fixture.command_line.preedit, "");
        fixture.press(":");
        assert!(fixture.frame(vec![preedit("魔")]));
        assert_eq!(fixture.command_line.preedit, "魔");
        assert_eq!(fixture.field_editor.preedit, "");
        fixture.frame(vec![Event::Ime(ImeEvent::Commit("魔法".to_owned()))]);
        assert_eq!(fixture.command_line.preedit, "");
        let prompt = fixture
            .session
            .core
            .editor
            .modal
            .command_line
            .as_ref()
            .unwrap();
        assert_eq!(prompt.render(), ":魔法");
    }

    #[test]
    fn losing_focus_drops_the_preedit() {
        let mut fixture = Fixture::new();
        fixture.press(":");
        fixture.frame(vec![preedit("魔")]);
        fixture.frame(vec![Event::WindowFocused(false)]);
        assert_eq!(fixture.command_line.preedit, "");
    }

    #[test]
    fn leaving_the_command_line_clears_its_preedit() {
        let mut fixture = Fixture::new();
        fixture.press(":");
        fixture.frame(vec![preedit("魔")]);
        fixture.press("<esc>");
        assert!(!fixture.frame(Vec::new()));
        assert_eq!(fixture.command_line.preedit, "");
    }
}
