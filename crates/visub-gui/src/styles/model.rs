//! What the styles editor works out without painting: a colour field's
//! ASS colour, and a hex colour's bytes.

use visub_core::cmd::style_edit::Field;
use visub_core::document::AssStyle;

/// `RRGGBB` as bytes; `None` for anything else.
pub(super) fn parse_hex(text: &str) -> Option<[u8; 3]> {
    let digits = text.trim();
    if digits.len() != 6 || !digits.is_ascii() {
        return None;
    }
    let byte = |at: usize| u8::from_str_radix(&digits[at..at + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

/// The ASS colour a colour field holds.
pub(super) const fn colour_of(style: &AssStyle, field: Field) -> Option<&str> {
    match field {
        Field::PrimaryColour => Some(style.primary_colour.as_str()),
        Field::SecondaryColour => Some(style.secondary_colour.as_str()),
        Field::OutlineColour => Some(style.outline_colour.as_str()),
        Field::BackColour => Some(style.back_colour.as_str()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips_and_refuses_the_rest() {
        assert_eq!(parse_hex("FF8000"), Some([255, 128, 0]));
        assert_eq!(parse_hex(" ff8000 "), Some([255, 128, 0]));
        for bad in ["", "FF80", "FF80000", "GG0000", "é12345"] {
            assert_eq!(parse_hex(bad), None, "{bad}");
        }
    }

    #[test]
    fn colour_fields_give_their_ass_colour() {
        let style = AssStyle::default();
        assert_eq!(colour_of(&style, Field::BackColour), Some("&H00000000"));
        assert_eq!(colour_of(&style, Field::FontName), None);
    }
}
