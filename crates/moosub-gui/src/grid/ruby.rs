//! The furigana strip (Python's `_paint_current_furigana` and
//! `_paint_ruby_strip` in `bubblesub2_qt/grid.py`): the readings of the
//! current line's note, in a half-row band at the bottom of the row above's
//! note cell, each centred over its kanji and pushed right where it would
//! run into the one before. Nothing else shows ruby: not the video, the
//! exports or other rows.
//!
//! Differences from Python: the strip is kept between frames while the
//! text, the fonts and the size stay, as galleys; the kana sit a fixed
//! share of the row's height above the line's top (Qt measured the kanji's
//! ink); and while the note is being edited the cell's last written text
//! is read, not the editor's.

use std::sync::Arc;

use eframe::egui::{Color32, FontId, Galley, Painter, Rect, Ui, pos2};
use moosub_core::furigana::Furigana;
use moosub_core::furigana_dict::{self, SharedMorphology, Status};

use crate::colors::ThemedColors;

/// The share of a font's size furigana are smallest and largest drawn at
/// (`furigana_size`, in percent; Python's clamp).
const MIN_PERCENT: i64 = 20;
const MAX_PERCENT: i64 = 150;
/// The smallest a reading is drawn (Python's 6 pixels).
const MIN_SIZE: f32 = 6.0;
/// How far below a line's top its kanji's ink starts, as a share of the
/// line's height.
const INK_TOP: f32 = 0.12;

/// What the grid says about the dictionary, once per change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Notice {
    /// This build has no furigana.
    NotInstalled,
    /// Getting it started.
    Starting,
    /// It could not be had.
    Failed(String),
}

/// One reading, placed relative to the text's left edge.
#[derive(Debug)]
struct Placed {
    x: f32,
    galley: Arc<Galley>,
}

/// The readings of a text, laid out for a font and a size.
#[derive(Debug)]
struct Laid {
    text: String,
    base: FontId,
    percent: i64,
    placed: Vec<Placed>,
}

/// The grid's furigana: the reader and what it laid out last.
#[derive(Debug)]
pub(super) struct Rubies {
    reader: Furigana<SharedMorphology>,
    laid: Option<Laid>,
    /// The last failure flashed, so that it is said once.
    failed: Option<String>,
}

impl Rubies {
    pub(super) fn new() -> Self {
        Self {
            reader: Furigana::new(SharedMorphology),
            laid: None,
            failed: None,
        }
    }

    /// Whether the readings are there to draw.
    pub(super) fn available(&self) -> bool {
        self.reader.available()
    }

    /// Gets the dictionary going when the setting wants it and says what
    /// is worth a flash: once per start and per failure.
    pub(super) fn ensure(&mut self) -> Option<Notice> {
        if !furigana_dict::built() {
            return Some(Notice::NotInstalled);
        }
        match furigana_dict::status() {
            Status::Idle => {
                furigana_dict::start_configured();
                Some(Notice::Starting)
            }
            Status::Failed(why) if self.failed.as_ref() != Some(&why) => {
                self.failed = Some(why.clone());
                furigana_dict::start_configured();
                Some(Notice::Failed(why))
            }
            _ => None,
        }
    }

    /// Whether the dictionary is on its way, so a frame is worth asking
    /// for soon.
    pub(super) fn pending() -> bool {
        matches!(
            furigana_dict::status(),
            Status::Downloading { .. } | Status::Loading
        )
    }

    /// Lays out `text`'s first line's readings for `font`, `percent` of
    /// its size, unless that is what was laid out last. False when there
    /// are none to draw.
    pub(super) fn lay_out(&mut self, ui: &Ui, text: &str, font: &FontId, percent: i64) -> bool {
        let first = text.split('\n').next().unwrap_or_default();
        let current = self.laid.as_ref().is_some_and(|laid| {
            laid.text == first && laid.base == *font && laid.percent == percent
        });
        if !current {
            let small = small_font(font, percent);
            let rubies = self.reader.readings(first);
            let mut placed = Vec::with_capacity(rubies.len());
            let mut free_from = 0.0_f32;
            let space = width(ui, " ", &small);
            for ruby in rubies.iter().filter(|ruby| ruby.end <= first.len()) {
                let x = width(ui, &first[..ruby.start], font);
                let over = width(ui, &first[ruby.start..ruby.end], font);
                let galley = ui.painter().layout_no_wrap(
                    ruby.reading.clone(),
                    small.clone(),
                    Color32::PLACEHOLDER,
                );
                let left = (x + (over - galley.size().x) / 2.0).max(free_from);
                free_from = left + galley.size().x + space / 2.0;
                placed.push(Placed { x: left, galley });
            }
            self.laid = Some(Laid {
                text: first.to_owned(),
                base: font.clone(),
                percent,
                placed,
            });
        }
        self.laid
            .as_ref()
            .is_some_and(|laid| !laid.placed.is_empty())
    }

    /// Draws what [`Rubies::lay_out`] laid out, over `strip` (filled
    /// with `backdrop` first), for a line whose text starts at
    /// (`left`, `line_top`) and is `line_height` tall.
    #[expect(clippy::too_many_arguments, reason = "one strip's geometry")]
    pub(super) fn paint(
        &self,
        painter: &Painter,
        colors: &ThemedColors,
        strip: Rect,
        backdrop: Option<Color32>,
        left: f32,
        line_top: f32,
        line_height: f32,
    ) {
        let Some(laid) = &self.laid else {
            return;
        };
        painter.rect_filled(strip, 0.0, colors.window_bg);
        if let Some(backdrop) = backdrop {
            painter.rect_filled(strip, 0.0, backdrop);
        }
        let kanji_top = line_top + line_height * INK_TOP;
        let room = Rect::from_min_max(strip.min, pos2(strip.right(), kanji_top.max(strip.top())));
        let clipped = painter.with_clip_rect(room.intersect(painter.clip_rect()));
        for placed in &laid.placed {
            let top = kanji_top - 1.0 - placed.galley.size().y;
            clipped.galley(
                pos2(left + placed.x, top),
                Arc::clone(&placed.galley),
                colors.window_fg,
            );
        }
    }
}

/// The font furigana are drawn in: `percent` of `font`'s size.
fn small_font(font: &FontId, percent: i64) -> FontId {
    let percent = percent.clamp(MIN_PERCENT, MAX_PERCENT);
    #[expect(clippy::cast_precision_loss, reason = "a percentage")]
    let scale = percent as f32 / 100.0;
    FontId::new((font.size * scale).max(MIN_SIZE), font.family.clone())
}

fn width(ui: &Ui, text: &str, font: &FontId) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    ui.painter()
        .layout_no_wrap(text.to_owned(), font.clone(), Color32::PLACEHOLDER)
        .size()
        .x
}
