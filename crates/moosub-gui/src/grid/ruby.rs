//! The furigana strip (the current line's ruby): the readings of the
//! current line's Japanese (its `ja` column, else its note; Python read
//! only the note), in a half-row band at the bottom of the row above's
//! cell in that column, each centred over its kanji and pushed right where it would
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

/// What the grid flashes when it starts getting the dictionary.
pub(super) const FURIGANA_STARTING: &str = "furigana: getting the dictionary";
/// What it flashes once a dictionary it downloaded can be read.
pub(super) const FURIGANA_READY: &str = "furigana: the dictionary is ready";
/// A megabyte, for the download's progress.
const MEGABYTE: u64 = 1_000_000;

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
    /// The progress message the flash shows, while it is the grid's.
    said: Option<String>,
    /// Whether this run downloaded the dictionary, so that its end is
    /// worth a word.
    downloaded: bool,
}

/// How the flash should follow the dictionary along.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Progress {
    /// Say this in its place.
    Say(String),
    /// Take the grid's message away.
    Clear,
}

impl Rubies {
    pub(super) fn new() -> Self {
        Self {
            reader: Furigana::new(SharedMorphology),
            laid: None,
            failed: None,
            said: None,
            downloaded: false,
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
                self.said = Some(FURIGANA_STARTING.to_owned());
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

    /// How the flash should change now that the dictionary is where it
    /// is, given what the flash shows: the grid's progress message is
    /// kept up to date (the megabytes downloaded, the reading) and taken
    /// away when it is ready, or turned into [`FURIGANA_READY`] after a
    /// download. A message something else flashed over it is left alone.
    pub(super) fn progress(&mut self, shown: Option<&str>) -> Option<Progress> {
        self.follow(&furigana_dict::status(), shown)
    }

    fn follow(&mut self, status: &Status, shown: Option<&str>) -> Option<Progress> {
        let said = self.said.as_deref()?;
        if shown != Some(said) {
            self.said = None;
            return None;
        }
        let message = match *status {
            Status::Downloading { done, total } => {
                self.downloaded = true;
                format!(
                    "furigana: downloading the dictionary, {} of {} MB",
                    done / MEGABYTE,
                    total.div_ceil(MEGABYTE)
                )
            }
            Status::Loading => "furigana: reading the dictionary".to_owned(),
            Status::Ready => {
                self.said = None;
                return Some(if std::mem::take(&mut self.downloaded) {
                    Progress::Say(FURIGANA_READY.to_owned())
                } else {
                    Progress::Clear
                });
            }
            Status::Idle | Status::Failed(_) => {
                self.said = None;
                return None;
            }
        };
        if message == said {
            return None;
        }
        self.said = Some(message.clone());
        Some(Progress::Say(message))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn started() -> Rubies {
        let mut rubies = Rubies::new();
        rubies.said = Some(FURIGANA_STARTING.to_owned());
        rubies
    }

    fn say(progress: Option<Progress>) -> String {
        match progress {
            Some(Progress::Say(message)) => message,
            other => panic!("expected a message, got {other:?}"),
        }
    }

    #[test]
    fn a_download_counts_its_megabytes_then_says_it_is_ready() {
        let mut rubies = started();
        let downloading = Status::Downloading {
            done: 12_400_000,
            total: 34_047_972,
        };
        let first = say(rubies.follow(&downloading, Some(FURIGANA_STARTING)));
        assert_eq!(first, "furigana: downloading the dictionary, 12 of 35 MB");
        // the same megabyte says nothing new
        assert_eq!(rubies.follow(&downloading, Some(&first)), None);
        let reading = say(rubies.follow(&Status::Loading, Some(&first)));
        assert_eq!(reading, "furigana: reading the dictionary");
        let ready = say(rubies.follow(&Status::Ready, Some(&reading)));
        assert_eq!(ready, FURIGANA_READY);
        // and then it is quiet
        assert_eq!(rubies.follow(&Status::Ready, Some(&ready)), None);
    }

    #[test]
    fn a_dictionary_on_disk_clears_the_message_once_read() {
        let mut rubies = started();
        let reading = say(rubies.follow(&Status::Loading, Some(FURIGANA_STARTING)));
        assert_eq!(
            rubies.follow(&Status::Ready, Some(&reading)),
            Some(Progress::Clear)
        );
    }

    #[test]
    fn another_message_is_not_flashed_over() {
        let mut rubies = started();
        assert_eq!(
            rubies.follow(&Status::Loading, Some("E: no such file")),
            None
        );
        // nor later, once the grid's message is gone
        assert_eq!(rubies.follow(&Status::Ready, None), None);
    }
}
