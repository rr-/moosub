//! Port of `LibassMeasurer` (`bubblesub2/libass.py`): text widths as
//! libass draws them, for autobreak's [`TextMeasurer`].
//!
//! A measurement draws the text alone, unwrapped, pinned to the left of
//! a frame three times as wide as the script's `PlayResX` (same height,
//! so fonts, outlines and scaling come out as in the real script, but
//! nothing is cut off), and takes the width of the ink: glyphs and their
//! outlines, shadows left out.
//!
//! Python writes one script per batch of texts. The trait asks for one
//! width at a time, so moosub keeps one track whose header (Script Info
//! and the styles in effect, as Python's `styles_in_effect`: the
//! document's and its includes'), made again only when that changes,
//! and swaps in one event per measurement. Widths are cached per style
//! and text until the header changes, so a line measured twice (its
//! plan, then its break) is drawn once.
//!
//! Difference from Python: the video's aspect is set on the measurer
//! ([`LibassMeasurer::set_aspect`]) rather than read from the document's
//! video entries.

use std::collections::HashMap;
use std::fmt::Write;

use moosub_core::ass::write_style_line;
use moosub_core::autobreak::TextMeasurer;
use moosub_core::document::{AssStyle, Document};
use moosub_core::media::backend::MediaError;
use moosub_core::media::subtitle_render::{ImageKind, RenderSize};

use crate::libass::{FontSetup, Libass};

/// How many screens wide the measuring canvas is: a line wider than this
/// gets clipped, and measures as that wide.
const CANVAS_SCREENS: u32 = 3;
/// The measured line is shown for this long, and drawn halfway through.
const SLOT_MS: i64 = 10;

const STYLE_FORMAT: &str = "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, \
    OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, \
    Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding";

/// Measures text in a document's styles at its `PlayRes`.
#[derive(Debug)]
pub struct LibassMeasurer {
    libass: Libass,
    aspect: Option<f64>,
    /// The track's header, and the one the next call wants.
    header: String,
    next_header: String,
    play_res: (u32, u32),
    frame_width: u32,
    /// `style \0 text` of the width asked for, and the event drawn.
    key: String,
    event: String,
    widths: HashMap<Box<str>, i64>,
}

fn int_info(document: &Document, key: &str, default: u32) -> u32 {
    document
        .script_info
        .get(key)
        .and_then(|value| value.trim().parse().ok())
        .filter(|&value| value > 0)
        .unwrap_or(default)
}

impl LibassMeasurer {
    pub fn new(fonts: FontSetup) -> Result<Self, MediaError> {
        let size = RenderSize {
            frame: (1, 1),
            storage: (1, 1),
        };
        Ok(Self {
            libass: Libass::new(fonts, size)?,
            aspect: None,
            header: String::new(),
            next_header: String::new(),
            play_res: (0, 0),
            frame_width: 1,
            key: String::new(),
            event: String::new(),
            widths: HashMap::new(),
        })
    }

    /// Measure as drawn on a video `aspect` wide (width over height);
    /// `None` for the `PlayRes`'s own shape.
    pub fn set_aspect(&mut self, aspect: Option<f64>) {
        if aspect != self.aspect {
            self.aspect = aspect;
            self.header.clear();
        }
    }

    /// Find fonts as `fonts` says; widths measured with others are
    /// forgotten.
    pub fn set_fonts(&mut self, fonts: FontSetup) {
        if &fonts != self.libass.fonts() {
            self.libass.set_fonts(fonts);
            self.header.clear();
        }
    }

    /// Make the track's header `document`'s with `styles`, if it isn't
    /// already.
    fn prepare(&mut self, document: &Document, styles: &[AssStyle]) -> Result<(), MediaError> {
        let play_res = (
            int_info(document, "PlayResX", 384),
            int_info(document, "PlayResY", 288),
        );
        let scaled = document
            .script_info
            .get("ScaledBorderAndShadow")
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("yes"));
        let header = &mut self.next_header;
        header.clear();
        let _ = write!(
            header,
            "[Script Info]\nScriptType: v4.00+\nPlayResX: {}\nPlayResY: {}\nWrapStyle: 2\n\
             ScaledBorderAndShadow: {}\n\n[V4+ Styles]\n{STYLE_FORMAT}\n",
            play_res.0 * CANVAS_SCREENS,
            play_res.1,
            if scaled { "yes" } else { "no" },
        );
        for style in styles {
            let _ = write_style_line(header, style);
            header.push('\n');
        }
        header.push_str(
            "\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, \
             Effect, Text\n",
        );
        if *header == self.header && self.libass.has_track() {
            return Ok(());
        }
        std::mem::swap(&mut self.header, &mut self.next_header);
        self.widths.clear();
        let canvas = play_res.0 * CANVAS_SCREENS;
        self.frame_width = match self.aspect {
            Some(aspect) if aspect > 0.0 => {
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "a positive frame width in pixels"
                )]
                let width =
                    (f64::from(play_res.1) * aspect * f64::from(CANVAS_SCREENS)).round() as u32;
                width.max(1)
            }
            _ => canvas,
        };
        self.play_res = play_res;
        let frame = (self.frame_width, play_res.1);
        self.libass.set_size(RenderSize {
            frame,
            storage: frame,
        });
        let result = self.libass.header_track(&self.header);
        if result.is_err() {
            self.header.clear();
        }
        result
    }

    /// The ink width of `text` in `style`, in frame pixels; `None` when
    /// it draws nothing.
    fn ink(&mut self, style: &str, text: &str) -> Result<Option<i32>, MediaError> {
        let (play_res_x, play_res_y) = self.play_res;
        self.event.clear();
        let _ = write!(
            self.event,
            "0,0,{style},,0,0,0,,{{\\an7\\pos({},{})}}",
            play_res_x / 10,
            play_res_y / 2,
        );
        // one line: hard and soft breaks are spaces
        let mut rest = text;
        while let Some(at) = rest.find('\\') {
            let (before, after) = rest.split_at(at);
            self.event.push_str(before);
            if after[1..].starts_with(['N', 'n']) {
                self.event.push(' ');
                rest = &after[2..];
            } else {
                self.event.push('\\');
                rest = &after[1..];
            }
        }
        self.event.push_str(rest);
        self.libass
            .replace_events([(self.event.as_str(), 0, SLOT_MS)])?;
        let mut extent: Option<(i32, i32)> = None;
        self.libass.render(SLOT_MS / 2, &mut |image| {
            if image.kind == ImageKind::Shadow || image.width == 0 || image.height == 0 {
                return;
            }
            let right = image.x.saturating_add_unsigned(image.width);
            extent = Some(extent.map_or((image.x, right), |(left, end)| {
                (left.min(image.x), end.max(right))
            }));
        });
        Ok(extent.map(|(left, right)| right - left))
    }

    /// The width of `text` in the style named `style` of `styles` (those
    /// in effect in `document`), in `document`'s `PlayRes` pixels.
    pub fn measure(
        &mut self,
        document: &Document,
        styles: &[AssStyle],
        style: &str,
        text: &str,
    ) -> Result<i64, MediaError> {
        self.prepare(document, styles)?;
        self.key.clear();
        self.key.push_str(style);
        self.key.push('\0');
        self.key.push_str(text);
        if let Some(&width) = self.widths.get(self.key.as_str()) {
            return Ok(width);
        }
        let ink = self.ink(style, text)?;
        let per_unit = f64::from(self.frame_width) / f64::from(self.play_res.0 * CANVAS_SCREENS);
        #[expect(clippy::cast_possible_truncation, reason = "a width in pixels")]
        let width = ink.map_or(0, |ink| (f64::from(ink) / per_unit).round() as i64);
        self.widths.insert(Box::from(self.key.as_str()), width);
        Ok(width)
    }
}

impl TextMeasurer for LibassMeasurer {
    /// 0 when libass can't draw it: autobreak then leaves the line be.
    fn width(&mut self, document: &Document, styles: &[AssStyle], style: &str, text: &str) -> i64 {
        self.measure(document, styles, style, text).unwrap_or(0)
    }
}
