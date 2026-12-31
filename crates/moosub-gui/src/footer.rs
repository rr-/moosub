//! The footer: the mode sign, the message or command line, and the playback
//! and position status. It reads from the `FooterModel`.
//!
//! The texts are rebuilt in [`Pane::refresh`], when a topic they show
//! changed, into buffers kept between calls, and laid out once per
//! change; a frame without a change only paints the cached galleys.
//!
//! Differences from Python: the mode sign has no glow (egui has no blur),
//! and the timing-once label is left out until the core has `<c-t>`'s
//! one-key timing mode. The untrusted-scripts fallback message is not
//! needed: the core flashes it when it refuses to run the scripts.

use std::fmt::Write as _;
use std::sync::Arc;

use eframe::egui::text::CCursor;
use eframe::egui::{Align2, Color32, FontId, Galley, Rect, Ui, pos2, vec2};
use moosub_core::changes::Topic;
use moosub_core::session::Core;
use moosub_core::state::VimMode;

use crate::editors::ime::ImeSeat;
use crate::fonts::FONT_SIZE;
use crate::pane::{Pane, PaneCx};

const CARET: char = '▏';
const SEPARATOR: &str = " │ ";
const PADDING_H: f32 = 6.0;
const PADDING_V: f32 = 2.0;
/// The height of each running job's progress stripe.
pub(crate) const PROGRESS_STRIPE: f32 = 2.0;
/// The widest mode sign, which sets the sign's width.
const WIDEST_LABEL: &str = " COMMAND_LINE ";

/// The mode's name on the footer sign; the text modes the merged normal
/// mode edits in show as the plain ones.
pub(crate) fn mode_label(mode: VimMode) -> &'static str {
    match mode {
        VimMode::Normal | VimMode::TextNormal => "NORMAL",
        VimMode::TextInsert => "INSERT",
        VimMode::Visual | VimMode::TextVisual => "VISUAL",
        VimMode::Timing => "TIMING",
        VimMode::OpPending => "OP_PENDING",
        VimMode::CommandLine => "COMMAND_LINE",
        VimMode::Overlay => "OVERLAY",
    }
}

/// The sign's colour per mode: neon, the same in every theme, as in
/// Python (`_NEON`), with black text.
pub(crate) const fn mode_neon(mode: VimMode) -> Color32 {
    match mode {
        VimMode::Normal | VimMode::TextNormal => Color32::from_rgb(0x39, 0xff, 0x14),
        VimMode::TextInsert => Color32::from_rgb(0xff, 0x2b, 0xd6),
        VimMode::Visual | VimMode::TextVisual => Color32::from_rgb(0x00, 0xf0, 0xff),
        VimMode::Timing => Color32::from_rgb(0xff, 0xe6, 0x00),
        VimMode::CommandLine => Color32::from_rgb(0xff, 0x6a, 0x00),
        VimMode::OpPending => Color32::from_rgb(0xb0, 0x26, 0xff),
        VimMode::Overlay => Color32::from_rgb(0x7d, 0xf9, 0xff),
    }
}

/// `HH:MM:SS.mmm`; negative times show as zero.
pub(crate) fn write_time_counter(out: &mut String, ms: i64) {
    let ms = ms.max(0);
    let (hours, rest) = (ms / 3_600_000, ms % 3_600_000);
    let (minutes, rest) = (rest / 60_000, rest % 60_000);
    let (seconds, millis) = (rest / 1000, rest % 1000);
    let _ = write!(out, "{hours:02}:{minutes:02}:{seconds:02}.{millis:03}");
}

/// What the footer shows, as plain text: the model half of the footer.
#[derive(Debug, Default)]
pub(crate) struct FooterText {
    pub(crate) mode: Option<VimMode>,
    /// The command line (with its caret), else the flash message, else
    /// the keys typed so far.
    pub(crate) message: String,
    /// The status: jobs, volume, speed, line and video position.
    pub(crate) status: String,
    /// Each running job's fraction done, oldest first; `None` while
    /// unknown.
    pub(crate) progress: Vec<Option<f32>>,
    /// The caret's place in `message`, in characters, while the command
    /// line shows.
    pub(crate) caret: Option<usize>,
}

impl FooterText {
    /// Rebuilds the texts from `core`; `preedit` is what an input method
    /// is composing on the command line.
    pub(crate) fn update(&mut self, core: &Core, preedit: &str) {
        let editor = &core.editor;
        self.mode = Some(editor.modal.mode);
        self.message.clear();
        self.caret = None;
        if let Some(command_line) = &editor.modal.command_line {
            // the prompt and buffer, not `render()`'s new string
            let buffer = command_line.buffer();
            let (before, after) = buffer.split_at(command_line.cursor());
            self.message.push_str(command_line.prompt);
            self.message.push_str(before);
            self.message.push_str(preedit);
            self.caret = Some(self.message.chars().count());
            self.message.push(CARET);
            self.message.push_str(after);
        } else if let Some(flash) = editor.flash.as_deref().filter(|f| !f.is_empty()) {
            self.message.push_str(flash);
        } else {
            let input = &editor.modal.input;
            if let Some(name) = input.register {
                let _ = write!(self.message, "\"{}", name.as_char());
            } else if input.register_prompt {
                self.message.push('"');
            }
            if input.operator.command.is_some() {
                if let Some(count) = input.operator.count {
                    let _ = write!(self.message, "{count}");
                }
                self.message
                    .extend(input.operator.trigger.as_slice().iter().map(String::as_str));
            } else {
                if let Some(count) = input.count {
                    let _ = write!(self.message, "{count}");
                }
                self.message
                    .extend(input.keys.as_slice().iter().map(String::as_str));
            }
        }
        self.update_status(core);
    }

    fn update_status(&mut self, core: &Core) {
        let editor = &core.editor;
        self.status.clear();
        self.progress.clear();
        for item in editor.services.jobs.progress.items() {
            if !self.status.is_empty() {
                self.status.push_str(" · ");
            }
            let _ = write!(self.status, "{item}");
            #[expect(clippy::cast_possible_truncation, reason = "a fraction in 0-1")]
            self.progress.push(item.fraction.map(|f| f as f32));
        }
        if let Some(name) = editor.modal.macros.recording() {
            self.separate();
            let _ = write!(self.status, "recording @{name}");
        }
        let playback = &editor.services.media.playback;
        self.separate();
        let _ = write!(self.status, "vol:{:3}", playback.volume());
        if playback.muted() {
            self.status.push_str(" (muted)");
        }
        let _ = write!(self.status, "{SEPARATOR}{:.2}×", playback.speed());
        if let Some(document) = core.documents.active() {
            let subs = &document.document.subs;
            if let Some(current) = subs.current_sub().filter(|_| subs.count() > 0) {
                #[expect(clippy::cast_precision_loss, reason = "a percentage")]
                let percent = (current + 1) as f64 / subs.count() as f64 * 100.0;
                let _ = write!(
                    self.status,
                    "{SEPARATOR}{}/{} ({percent:.0}%)",
                    current + 1,
                    subs.count()
                );
            }
        }
        if let Some(pts) = editor.services.media.position_ms() {
            self.status.push_str(SEPARATOR);
            write_time_counter(&mut self.status, pts);
            if let Some(&total) = editor
                .services
                .media
                .frame_times()
                .last()
                .filter(|&&t| t > 0)
            {
                self.status.push('/');
                write_time_counter(&mut self.status, total);
                #[expect(clippy::cast_precision_loss, reason = "a percentage")]
                let percent = (pts as f64 / total as f64 * 100.0).clamp(0.0, 100.0);
                let _ = write!(self.status, " ({percent:.0}%)");
            }
        }
    }

    fn separate(&mut self) {
        if !self.status.is_empty() {
            self.status.push_str(SEPARATOR);
        }
    }
}

/// The laid-out texts, kept until the next change.
#[derive(Debug)]
struct Galleys {
    pixels_per_point: f32,
    label: Arc<Galley>,
    message: Arc<Galley>,
    status: Arc<Galley>,
    widest_label: f32,
}

/// The footer pane.
#[derive(Debug, Default)]
pub(crate) struct Footer {
    text: FooterText,
    /// What an input method is composing on the command line, shown at
    /// the caret ([`ImeSeat`]).
    preedit: String,
    galleys: Option<Galleys>,
    /// The command line's caret and text, as painted last.
    caret_rect: Option<Rect>,
    message_rect: Option<Rect>,
}

impl Footer {
    /// The footer's height: a line of text and its padding.
    pub(crate) fn height(ui: &Ui) -> f32 {
        ui.fonts_mut(|fonts| fonts.row_height(&font())) + 2.0 * PADDING_V
    }
}

impl ImeSeat for Footer {
    fn set_preedit(&mut self, preedit: &str, core: &Core) {
        if self.preedit != preedit {
            self.preedit.clear();
            self.preedit.push_str(preedit);
            self.text.update(core, &self.preedit);
            self.galleys = None;
        }
    }

    fn caret_rect(&self) -> Option<Rect> {
        self.caret_rect
    }

    fn text_rect(&self) -> Option<Rect> {
        self.message_rect
    }
}

fn font() -> FontId {
    FontId::monospace(FONT_SIZE)
}

impl Pane for Footer {
    fn topics(&self) -> Topic {
        Topic::MODE
            | Topic::OVERLAY
            | Topic::FLASH
            | Topic::JOBS
            | Topic::PLAYBACK
            | Topic::MEDIA
            | Topic::CURSOR
            | Topic::DOCUMENT
    }

    fn refresh(&mut self, _topics: Topic, core: &Core) {
        self.text.update(core, &self.preedit);
        self.galleys = None;
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        let colors = cx.colors;
        let rect = ui.max_rect();
        let painter = ui.painter_at(rect);
        let ppp = ui.ctx().pixels_per_point();
        let mode = self.text.mode.unwrap_or(VimMode::Normal);
        if self
            .galleys
            .as_ref()
            .is_none_or(|g| (g.pixels_per_point - ppp).abs() > f32::EPSILON)
        {
            let label = format!(" {} ", mode_label(mode));
            self.galleys = Some(Galleys {
                pixels_per_point: ppp,
                label: painter.layout_no_wrap(label, font(), Color32::BLACK),
                message: painter.layout_no_wrap(
                    self.text.message.clone(),
                    font(),
                    colors.footer_fg,
                ),
                status: painter.layout_no_wrap(self.text.status.clone(), font(), colors.footer_fg),
                widest_label: painter
                    .layout_no_wrap(WIDEST_LABEL.to_owned(), font(), Color32::BLACK)
                    .size()
                    .x,
            });
        }
        let Some(galleys) = &self.galleys else {
            return;
        };
        painter.rect_filled(rect, 0.0, colors.footer_bg);
        let sign = Rect::from_min_size(
            rect.min,
            vec2(galleys.widest_label + 2.0 * PADDING_H, rect.height()),
        );
        painter.rect_filled(sign, 0.0, mode_neon(mode));
        let center_y = rect.center().y;
        let label_pos = Align2::CENTER_CENTER
            .anchor_size(sign.center(), galleys.label.size())
            .min;
        painter.galley(label_pos, Arc::clone(&galleys.label), Color32::BLACK);
        let status_pos = Align2::RIGHT_CENTER
            .anchor_size(
                pos2(rect.right() - PADDING_H, center_y),
                galleys.status.size(),
            )
            .min;
        painter.galley(status_pos, Arc::clone(&galleys.status), colors.footer_fg);
        let message_rect = Rect::from_min_max(
            pos2(sign.right() + PADDING_H, rect.top()),
            pos2(status_pos.x - PADDING_H, rect.bottom()),
        );
        let message_pos = Align2::LEFT_CENTER
            .anchor_size(pos2(message_rect.left(), center_y), galleys.message.size())
            .min;
        self.caret_rect = self.text.caret.map(|caret| {
            galleys
                .message
                .pos_from_cursor(CCursor::new(caret))
                .translate(message_pos.to_vec2())
                .intersect(message_rect)
        });
        self.message_rect = self.caret_rect.map(|_| message_rect);
        painter.with_clip_rect(message_rect).galley(
            message_pos,
            Arc::clone(&galleys.message),
            colors.footer_fg,
        );
        paint_stripes(
            &painter,
            rect,
            &self.text.progress,
            colors.footer_fg,
            colors.footer_progress_dim,
        );
    }
}

/// A thin stripe per running job along the bottom edge, the newest
/// lowest; dim, filled as far as the job knows it got.
fn paint_stripes(
    painter: &eframe::egui::Painter,
    rect: Rect,
    progress: &[Option<f32>],
    color: Color32,
    dim: Color32,
) {
    for (row, fraction) in progress.iter().rev().enumerate() {
        #[expect(clippy::cast_precision_loss, reason = "a handful of jobs")]
        let top = rect.bottom() - (row + 1) as f32 * PROGRESS_STRIPE;
        let stripe =
            Rect::from_min_size(pos2(rect.left(), top), vec2(rect.width(), PROGRESS_STRIPE));
        painter.rect_filled(stripe, 0.0, dim);
        if let Some(fraction) = fraction {
            let done = stripe.width() * fraction.clamp(0.0, 1.0);
            painter.rect_filled(
                Rect::from_min_size(stripe.min, vec2(done.round(), PROGRESS_STRIPE)),
                0.0,
                color,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use moosub_core::app_setup::load_bundled_keymap;
    use moosub_core::cmd::{Registry, builtin};
    use moosub_core::document::subtitle::SubtitleLine;
    use moosub_core::document::{Document, SubsNamespace};
    use moosub_core::settings::{Settings, SettingsStore};

    use super::*;
    use crate::keys::press;

    /// An editor on a three-line document, with the bundled keys.
    fn editor() -> (Core, Registry) {
        let mut core = Core::new(SettingsStore::new(Settings::default()));
        let mut registry = Registry::new();
        builtin::register(&mut registry).unwrap();
        core.editor.keymap = Arc::new(load_bundled_keymap(&registry).0);
        let document = Document {
            subs: SubsNamespace::new(
                ["one", "two", "three"]
                    .map(SubtitleLine::with_text)
                    .to_vec(),
            ),
            ..Document::default()
        };
        core.open(document);
        (core, registry)
    }

    fn feed(core: &mut Core, registry: &Registry, keys: &[&str]) -> FooterText {
        for key in keys {
            press(core, registry, key);
        }
        let mut text = FooterText::default();
        text.update(core, "");
        text
    }

    #[test]
    fn pending_keys_show_with_their_count() {
        let (mut core, registry) = editor();
        assert_eq!(feed(&mut core, &registry, &["3", "d"]).message, "3d");
    }

    #[test]
    fn a_pending_register_shows_before_the_count() {
        let (mut core, registry) = editor();
        assert_eq!(feed(&mut core, &registry, &["\""]).message, "\"");
        assert_eq!(feed(&mut core, &registry, &["a"]).message, "\"a");
        assert_eq!(feed(&mut core, &registry, &["3", "d"]).message, "\"a3d");
    }

    #[test]
    fn the_command_line_shows_with_its_caret_and_preedit() {
        let (mut core, registry) = editor();
        let text = feed(&mut core, &registry, &[":", "q"]);
        assert_eq!(text.mode, Some(VimMode::CommandLine));
        assert_eq!(text.message, ":q▏");
        let mut composing = FooterText::default();
        composing.update(&core, "日本");
        assert_eq!(composing.message, ":q日本▏");
        assert_eq!(composing.caret, Some(4));
    }

    #[test]
    fn a_flash_shows_until_the_command_line_opens() {
        let (mut core, registry) = editor();
        let text = feed(&mut core, &registry, &[":", "f", "r", "o", "b", "<enter>"]);
        assert_eq!(text.message, "Unknown command: frob");
        assert_eq!(feed(&mut core, &registry, &[":"]).message, ":▏");
    }

    #[test]
    fn the_status_shows_playback_and_the_line_position() {
        let (mut core, registry) = editor();
        let text = feed(&mut core, &registry, &[]);
        assert_eq!(text.status, "vol:100 │ 1.00× │ 1/3 (33%)");
    }

    #[test]
    fn a_macro_recording_shows_its_register() {
        let (mut core, registry) = editor();
        let text = feed(&mut core, &registry, &["q", "a"]);
        assert!(
            text.status.starts_with("recording @a │ vol:"),
            "{}",
            text.status
        );
        let text = feed(&mut core, &registry, &["q"]);
        assert!(text.status.starts_with("vol:"), "{}", text.status);
    }

    #[test]
    fn running_jobs_show_until_they_finish() {
        let (mut core, registry) = editor();
        let whisper = core.editor.services.jobs.progress.start("whisper");
        let transcribe = core.editor.services.jobs.progress.start("transcribe");
        whisper.update(Some(0.424), None);
        let text = feed(&mut core, &registry, &[]);
        assert!(
            text.status.starts_with("whisper 42% · transcribe… │ vol:"),
            "{}",
            text.status
        );
        assert_eq!(text.progress, [Some(0.424), None]);
        whisper.finish();
        transcribe.finish();
        assert!(feed(&mut core, &registry, &[]).progress.is_empty());
    }

    fn counter(ms: i64) -> String {
        let mut out = String::new();
        write_time_counter(&mut out, ms);
        out
    }

    #[test]
    fn time_counters_pad_every_field() {
        assert_eq!(counter(1234), "00:00:01.234");
        assert_eq!(counter(3_723_004), "01:02:03.004");
        assert_eq!(counter(-5), "00:00:00.000");
    }

    #[test]
    fn text_modes_show_as_the_plain_ones() {
        assert_eq!(mode_label(VimMode::TextNormal), "NORMAL");
        assert_eq!(mode_label(VimMode::TextInsert), "INSERT");
        assert_eq!(mode_label(VimMode::TextVisual), "VISUAL");
        assert_eq!(mode_label(VimMode::CommandLine), "COMMAND_LINE");
        assert_eq!(mode_neon(VimMode::TextNormal), mode_neon(VimMode::Normal));
    }

    #[test]
    fn the_widest_label_fits_every_mode() {
        for mode in [
            VimMode::Normal,
            VimMode::Timing,
            VimMode::Visual,
            VimMode::OpPending,
            VimMode::CommandLine,
            VimMode::TextNormal,
            VimMode::TextInsert,
            VimMode::TextVisual,
            VimMode::Overlay,
        ] {
            assert!(mode_label(mode).len() + 2 <= WIDEST_LABEL.len());
        }
    }
}
