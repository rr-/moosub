//! The style edit popup's field logic: port of `style_commands.py`'s
//! `StyleEditState` without the popup: the fields in the order the popup
//! shows them, the text a field is edited as, committing that text, and the
//! `<c-a>`/`<c-x>` and `h`/`s`/`v`/`o` nudges.
//!
//! Differences from Python: a field's kind is an enum ([`Kind`]) rather
//! than its membership of `COLOR_FIELDS`, `BOOL_FIELDS`, `FLOAT_FIELDS`
//! and the range table; integers saturate instead of growing without
//! bound.

use crate::ass::{
    ass_alpha_byte_to_opacity, ass_color_digits, ass_color_to_rgb_hex, ass_opacity_to_alpha_byte,
    rgb_hex_to_ass_color,
};
use crate::command_line::CommandLineState;
use crate::document::AssStyle;
use crate::numbers::FloatText;

/// Hue steps in fractions of a turn (10 degrees).
const HUE_STEP: f64 = 1.0 / 36.0;
/// Saturation, value and opacity steps, of their 0 to 1 range.
const SV_STEP: f64 = 0.05;

/// The fields the popup edits, in its order. The name is not one of
/// them: `style_rename` renames, checking for duplicates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    FontName,
    FontSize,
    Bold,
    Italic,
    Underline,
    StrikeOut,
    PrimaryColour,
    SecondaryColour,
    OutlineColour,
    BackColour,
    Outline,
    Shadow,
    ScaleX,
    ScaleY,
    Spacing,
    Angle,
    Alignment,
    MarginL,
    MarginR,
    MarginV,
    Encoding,
}

/// What a field holds, and so how it is edited and nudged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The font name: free text; nudging cycles the installed fonts.
    Font,
    Float,
    /// An integer, nudged within `min..=max`.
    Int {
        min: i32,
        max: i32,
    },
    /// ASS's on/off, 0 or -1: nudging flips it whichever way.
    Toggle,
    /// `&HAABBGGRR`, edited as `RRGGBB` and nudged by `h`/`s`/`v`/`o`.
    Colour,
}

/// What a colour nudge (`h`/`s`/`v`/`o`) changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Hue,
    Saturation,
    Value,
    /// 1 is opaque; ASS's alpha byte is the other way round.
    Opacity,
}

/// A field's place in an [`AssStyle`], typed.
enum Slot<'a> {
    Text(&'a mut String),
    Float(&'a mut f64),
    Int(&'a mut i32),
}

/// [`Slot`], to read.
enum SlotRef<'a> {
    Text(&'a String),
    Float(&'a f64),
    Int(&'a i32),
}

/// `Field::slot` and `Field::slot_ref`, from one table of each field's
/// kind of slot and its member.
macro_rules! slots {
    ($($field:ident => $kind:ident($member:ident),)*) => {
        const fn slot(self, style: &mut AssStyle) -> Slot<'_> {
            match self {
                $(Self::$field => Slot::$kind(&mut style.$member),)*
            }
        }

        const fn slot_ref(self, style: &AssStyle) -> SlotRef<'_> {
            match self {
                $(Self::$field => SlotRef::$kind(&style.$member),)*
            }
        }
    };
}

impl Field {
    pub const ORDER: [Self; 21] = [
        Self::FontName,
        Self::FontSize,
        Self::Bold,
        Self::Italic,
        Self::Underline,
        Self::StrikeOut,
        Self::PrimaryColour,
        Self::SecondaryColour,
        Self::OutlineColour,
        Self::BackColour,
        Self::Outline,
        Self::Shadow,
        Self::ScaleX,
        Self::ScaleY,
        Self::Spacing,
        Self::Angle,
        Self::Alignment,
        Self::MarginL,
        Self::MarginR,
        Self::MarginV,
        Self::Encoding,
    ];

    /// The name the popup shows for the field: the `AssStyle` member's,
    /// as Python's `FIELD_ORDER` spells them.
    pub const fn label(self) -> &'static str {
        match self {
            Self::FontName => "font_name",
            Self::FontSize => "font_size",
            Self::Bold => "bold",
            Self::Italic => "italic",
            Self::Underline => "underline",
            Self::StrikeOut => "strike_out",
            Self::PrimaryColour => "primary_colour",
            Self::SecondaryColour => "secondary_colour",
            Self::OutlineColour => "outline_colour",
            Self::BackColour => "back_colour",
            Self::Outline => "outline",
            Self::Shadow => "shadow",
            Self::ScaleX => "scale_x",
            Self::ScaleY => "scale_y",
            Self::Spacing => "spacing",
            Self::Angle => "angle",
            Self::Alignment => "alignment",
            Self::MarginL => "margin_l",
            Self::MarginR => "margin_r",
            Self::MarginV => "margin_v",
            Self::Encoding => "encoding",
        }
    }

    pub const fn kind(self) -> Kind {
        const ANY: Kind = Kind::Int {
            min: i32::MIN,
            max: i32::MAX,
        };
        match self {
            Self::FontName => Kind::Font,
            Self::Bold | Self::Italic | Self::Underline | Self::StrikeOut => Kind::Toggle,
            Self::PrimaryColour
            | Self::SecondaryColour
            | Self::OutlineColour
            | Self::BackColour => Kind::Colour,
            Self::FontSize
            | Self::Outline
            | Self::Shadow
            | Self::ScaleX
            | Self::ScaleY
            | Self::Spacing
            | Self::Angle => Kind::Float,
            Self::Alignment => Kind::Int { min: 1, max: 9 },
            Self::MarginL | Self::MarginR | Self::MarginV | Self::Encoding => ANY,
        }
    }

    slots! {
        FontName => Text(font_name),
        PrimaryColour => Text(primary_colour),
        SecondaryColour => Text(secondary_colour),
        OutlineColour => Text(outline_colour),
        BackColour => Text(back_colour),
        FontSize => Float(font_size),
        Outline => Float(outline),
        Shadow => Float(shadow),
        ScaleX => Float(scale_x),
        ScaleY => Float(scale_y),
        Spacing => Float(spacing),
        Angle => Float(angle),
        Bold => Int(bold),
        Italic => Int(italic),
        Underline => Int(underline),
        StrikeOut => Int(strike_out),
        Alignment => Int(alignment),
        MarginL => Int(margin_l),
        MarginR => Int(margin_r),
        MarginV => Int(margin_v),
        Encoding => Int(encoding),
    }
}

/// Python's `colorsys.rgb_to_hsv`, each channel from 0 to 1.
fn rgb_to_hsv(red: f64, green: f64, blue: f64) -> (f64, f64, f64) {
    let max = red.max(green).max(blue);
    let min = red.min(green).min(blue);
    #[expect(clippy::float_cmp, reason = "colorsys compares them exactly")]
    if min == max {
        return (0.0, 0.0, max);
    }
    let range = max - min;
    let (rc, gc, bc) = (
        (max - red) / range,
        (max - green) / range,
        (max - blue) / range,
    );
    #[expect(clippy::float_cmp, reason = "colorsys compares them exactly")]
    let hue = if red == max {
        bc - gc
    } else if green == max {
        2.0 + rc - bc
    } else {
        4.0 + gc - rc
    };
    ((hue / 6.0).rem_euclid(1.0), range / max, max)
}

/// Python's `colorsys.hsv_to_rgb`.
#[expect(
    clippy::cast_possible_truncation,
    reason = "the sector of a hue within 0..1 is 0..=6"
)]
fn hsv_to_rgb(hue: f64, saturation: f64, value: f64) -> (f64, f64, f64) {
    if saturation == 0.0 {
        return (value, value, value);
    }
    let sector = (hue * 6.0).trunc();
    let f = hue * 6.0 - sector;
    let p = value * (1.0 - saturation);
    let q = value * (1.0 - saturation * f);
    let t = value * (1.0 - saturation * (1.0 - f));
    match (sector as i64).rem_euclid(6) {
        0 => (value, t, p),
        1 => (q, value, p),
        2 => (p, value, t),
        3 => (p, q, value),
        4 => (t, p, value),
        _ => (value, p, q),
    }
}

/// A channel from 0 to 1 as a byte, rounded as Python does.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to 0..=255 before the cast"
)]
fn channel_byte(channel: f64) -> u8 {
    (channel * 255.0).round_ties_even().clamp(0.0, 255.0) as u8
}

/// The style the popup edits, apart from the document's until it is
/// committed, and the fonts `<c-a>`/`<c-x>` cycle the font name through
/// (none without a frontend that knows them).
#[derive(Debug, Clone, PartialEq)]
pub struct StyleEdit {
    pub working_copy: AssStyle,
    pub available_fonts: Vec<String>,
}

impl StyleEdit {
    pub const fn new(working_copy: AssStyle) -> Self {
        Self {
            working_copy,
            available_fonts: Vec::new(),
        }
    }

    /// What `field`'s text entry starts with: a colour as `RRGGBB`, a
    /// number as Python prints it.
    pub fn field_text(&self, field: Field) -> String {
        match (field.kind(), field.slot_ref(&self.working_copy)) {
            (Kind::Colour, SlotRef::Text(colour)) => ass_color_to_rgb_hex(colour),
            (_, SlotRef::Text(text)) => text.clone(),
            (_, SlotRef::Float(value)) => FloatText(*value).to_string(),
            (_, SlotRef::Int(value)) => value.to_string(),
        }
    }

    /// Sets `field` from the text typed for it; text that isn't a value
    /// of the field's kind changes nothing.
    pub fn commit_text(&mut self, field: Field, raw: &str) {
        match (field.kind(), field.slot(&mut self.working_copy)) {
            (Kind::Colour, Slot::Text(colour)) => {
                if let Ok(new) = rgb_hex_to_ass_color(raw, colour) {
                    *colour = new;
                }
            }
            (_, Slot::Text(text)) => raw.clone_into(text),
            (_, Slot::Float(value)) => {
                if let Ok(new) = raw.trim().parse() {
                    *value = new;
                }
            }
            (_, Slot::Int(value)) => {
                if let Ok(new) = raw.trim().parse() {
                    *value = new;
                }
            }
        }
    }

    /// `<c-a>` (`up`) or `<c-x>` `step` times on `field`: a number goes up
    /// or down (clamped to its range), an on/off field flips, the font
    /// name cycles the installed fonts; a colour stays (see
    /// [`StyleEdit::nudge_colour`]).
    pub fn nudge(&mut self, field: Field, up: bool, step: u32) {
        let fonts = &self.available_fonts;
        let delta = if up {
            i64::from(step)
        } else {
            -i64::from(step)
        };
        match (field.kind(), field.slot(&mut self.working_copy)) {
            (Kind::Font, Slot::Text(font)) => {
                let Ok(len) = i64::try_from(fonts.len()) else {
                    return;
                };
                if len == 0 {
                    return;
                }
                let at = fonts.iter().position(|name| name == font).unwrap_or(0);
                let at = i64::try_from(at).unwrap_or(0);
                let next = usize::try_from((at + delta).rem_euclid(len)).unwrap_or(0);
                fonts[next].clone_into(font);
            }
            (Kind::Toggle, Slot::Int(value)) => *value = if *value == 0 { -1 } else { 0 },
            (Kind::Int { min, max }, Slot::Int(value)) => {
                let new = (i64::from(*value) + delta).clamp(i64::from(min), i64::from(max));
                *value = i32::try_from(new).unwrap_or(*value);
            }
            (Kind::Float, Slot::Float(value)) => {
                #[expect(clippy::cast_precision_loss, reason = "a count is far below 2^52")]
                let delta = delta as f64;
                *value += delta;
            }
            _ => {}
        }
    }

    /// `h`/`s`/`v`/`o` (down) or `H`/`S`/`V`/`O` (`up`) `step` times on a
    /// colour field: hue, saturation, value or opacity. The others leave
    /// the alpha byte alone, opacity the colour; other fields stay.
    pub fn nudge_colour(&mut self, field: Field, channel: Channel, up: bool, step: u32) {
        let (Kind::Colour, Slot::Text(colour)) = (field.kind(), field.slot(&mut self.working_copy))
        else {
            return;
        };
        let step = if up {
            f64::from(step)
        } else {
            -f64::from(step)
        };
        let digits = ass_color_digits(colour);
        if channel == Channel::Opacity {
            let alpha = u8::from_str_radix(&digits[0..2], 16).unwrap_or(0);
            let opacity = (ass_alpha_byte_to_opacity(alpha) + step * SV_STEP).clamp(0.0, 1.0);
            let alpha = ass_opacity_to_alpha_byte(opacity);
            *colour = format!("&H{alpha:02X}{}", &digits[2..8]).to_uppercase();
            return;
        }
        let rgb = ass_color_to_rgb_hex(colour);
        let byte = |at: usize| f64::from(u8::from_str_radix(&rgb[at..at + 2], 16).unwrap_or(0));
        let (mut hue, mut saturation, mut value) =
            rgb_to_hsv(byte(0) / 255.0, byte(2) / 255.0, byte(4) / 255.0);
        match channel {
            Channel::Hue => hue = (hue + step * HUE_STEP).rem_euclid(1.0),
            Channel::Saturation => saturation = (saturation + step * SV_STEP).clamp(0.0, 1.0),
            Channel::Value => value = (value + step * SV_STEP).clamp(0.0, 1.0),
            Channel::Opacity => {}
        }
        let (red, green, blue) = hsv_to_rgb(hue, saturation, value);
        let hex = format!(
            "{:02X}{:02X}{:02X}",
            channel_byte(red),
            channel_byte(green),
            channel_byte(blue)
        );
        if let Ok(new) = rgb_hex_to_ass_color(&hex, colour) {
            *colour = new;
        }
    }
}

/// The style edit popup: a working copy, not the document's style, until
/// `w` commits it.
#[derive(Debug, Clone, PartialEq)]
pub struct EditPage {
    /// The style's place in the document.
    pub index: usize,
    pub edit: StyleEdit,
    /// The field whose text is being typed, and that text.
    pub entry: Option<(Field, CommandLineState)>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ass::ass_color_opacity_percent;

    fn edit(style: AssStyle) -> StyleEdit {
        StyleEdit::new(style)
    }

    #[test]
    fn fields_follow_the_popups_order() {
        assert_eq!(Field::ORDER[1], Field::FontSize);
        assert_eq!(Field::ORDER[6], Field::PrimaryColour);
        assert_eq!(Field::ORDER[17], Field::MarginL);
    }

    #[test]
    fn a_number_field_commits_only_a_number() {
        let mut edit = edit(AssStyle::default());
        assert_eq!(edit.field_text(Field::FontSize), "20.0");
        edit.commit_text(Field::FontSize, "40");
        assert!((edit.working_copy.font_size - 40.0).abs() < f64::EPSILON);
        edit.commit_text(Field::FontSize, "big");
        assert!((edit.working_copy.font_size - 40.0).abs() < f64::EPSILON);
        assert_eq!(edit.field_text(Field::MarginL), "10");
        edit.commit_text(Field::MarginL, "1.5");
        assert_eq!(edit.working_copy.margin_l, 10);
    }

    #[test]
    fn a_string_field_commits_any_text() {
        // regression: a font name used to be parsed as a number first
        let mut edit = edit(AssStyle::default());
        assert_eq!(edit.field_text(Field::FontName), "Arial");
        edit.commit_text(Field::FontName, "Comic Sans");
        assert_eq!(edit.working_copy.font_name, "Comic Sans");
    }

    #[test]
    fn a_colour_is_edited_as_rgb_hex_keeping_its_alpha() {
        let mut edit = edit(AssStyle {
            primary_colour: "&H7FFFFFFF".to_owned(),
            ..AssStyle::default()
        });
        assert_eq!(edit.field_text(Field::PrimaryColour), "FFFFFF");
        edit.commit_text(Field::PrimaryColour, "FF8800");
        assert_eq!(edit.working_copy.primary_colour, "&H7F0088FF");
        edit.commit_text(Field::PrimaryColour, "nope");
        assert_eq!(edit.working_copy.primary_colour, "&H7F0088FF");
    }

    #[test]
    fn hsv_nudges_change_the_colour_but_not_its_alpha() {
        // yellow (the digits are AABBGGRR)
        let mut edit = edit(AssStyle {
            primary_colour: "&H0000FFFF".to_owned(),
            ..AssStyle::default()
        });
        let mut seen = Vec::new();
        for (channel, up) in [
            (Channel::Hue, true),
            (Channel::Saturation, false),
            (Channel::Value, false),
        ] {
            edit.nudge_colour(Field::PrimaryColour, channel, up, 1);
            seen.push(edit.working_copy.primary_colour.clone());
        }
        // the palette's colours, in the order they are edited
        assert_eq!(seen, ["&H0000FFD5", "&H000DFFD7", "&H000CF2CC"]);
    }

    #[test]
    fn opacity_nudges_change_only_the_alpha_byte() {
        let mut edit = edit(AssStyle {
            primary_colour: "&H0000FFFF".to_owned(),
            ..AssStyle::default()
        });
        let field = Field::PrimaryColour;
        let opacity =
            |edit: &StyleEdit| ass_color_opacity_percent(&edit.working_copy.primary_colour);
        assert_eq!(opacity(&edit), 100);
        edit.nudge_colour(field, Channel::Opacity, false, 1);
        assert_eq!(opacity(&edit), 95);
        assert!(edit.working_copy.primary_colour.ends_with("FFFF"));
        edit.nudge_colour(field, Channel::Opacity, true, 1);
        assert_eq!(opacity(&edit), 100);
    }

    #[test]
    fn colour_nudges_leave_other_fields_alone() {
        let mut edit = edit(AssStyle::default());
        for channel in [
            Channel::Hue,
            Channel::Saturation,
            Channel::Value,
            Channel::Opacity,
        ] {
            edit.nudge_colour(Field::FontName, channel, false, 1);
        }
        assert_eq!(edit.working_copy, AssStyle::default());
    }

    #[test]
    fn numbers_nudge_by_the_count_within_their_range() {
        // (field, up, step, what to read, expected)
        type Case = (Field, bool, u32, fn(&AssStyle) -> f64, f64);
        let mut edit = edit(AssStyle::default());
        let cases: [Case; 6] = [
            (Field::MarginL, true, 1, |s| f64::from(s.margin_l), 11.0),
            (Field::MarginL, true, 5, |s| f64::from(s.margin_l), 16.0),
            (Field::MarginL, false, 1, |s| f64::from(s.margin_l), 15.0),
            (Field::FontSize, true, 1, |s| s.font_size, 21.0),
            (Field::FontSize, true, 5, |s| s.font_size, 26.0),
            (Field::Alignment, true, 20, |s| f64::from(s.alignment), 9.0),
        ];
        for (field, up, step, read, expected) in cases {
            edit.nudge(field, up, step);
            let value = read(&edit.working_copy);
            assert!((value - expected).abs() < f64::EPSILON, "{field:?} {value}");
        }
        edit.nudge(Field::Alignment, false, 20);
        assert_eq!(edit.working_copy.alignment, 1);
        // colours have their own nudges
        edit.nudge(Field::PrimaryColour, true, 1);
        assert_eq!(edit.working_copy.primary_colour, "&H00FFFFFF");
    }

    #[test]
    fn on_off_fields_flip_whichever_way_and_count() {
        let mut edit = edit(AssStyle::default());
        let mut seen = Vec::new();
        for (up, step) in [(true, 1), (true, 1), (false, 1), (false, 1), (true, 3)] {
            edit.nudge(Field::Bold, up, step);
            seen.push(edit.working_copy.bold);
        }
        assert_eq!(seen, [-1, 0, -1, 0, -1]);
    }

    #[test]
    fn the_font_name_cycles_the_installed_fonts() {
        let mut edit = edit(AssStyle {
            font_name: "Bravura".to_owned(),
            ..AssStyle::default()
        });
        edit.nudge(Field::FontName, true, 1);
        assert_eq!(edit.working_copy.font_name, "Bravura", "no fonts known");
        edit.available_fonts = ["Arial", "Bravura", "Comic Sans", "Deja Vu"]
            .map(str::to_owned)
            .to_vec();
        let mut seen = Vec::new();
        for (up, step) in [(true, 1), (true, 2), (false, 1)] {
            edit.nudge(Field::FontName, up, step);
            seen.push(edit.working_copy.font_name.clone());
        }
        // wrapping around either way
        assert_eq!(seen, ["Comic Sans", "Arial", "Deja Vu"]);
    }
}
