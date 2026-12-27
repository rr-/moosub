//! `moosub.color`: ASS colours (`&HBBGGRR&`) to and from red, green and
//! blue, as the Mako scripts' `_ass_rgb` and `_ass_color` convert them,
//! so no script writes them again.

use mlua::Value;

use crate::api::{Group, lua_api};

/// The `moosub.color` module.
pub(crate) const COLOR: Group = Group {
    title: "Colours",
    module: "moosub.color",
    doc: "ASS colours to and from red, green and blue. ASS writes a colour \
          as `&HBBGGRR&`: hexadecimal blue, green and red, and in a style \
          an alpha byte before them (`&H00FFFFFF`).",
    aliases: &[],
    fields: &[],
    classes: &[],
    functions: lua_api! {
        /// The red, green and blue of an ASS colour.
        ///
        /// The `&`s around it and the `H` before it are optional, and only
        /// its last six hexadecimal digits count, so a style's colour
        /// with its alpha byte (`&H80FFFFFF`) reads as its colour alone.
        fn "moosub.color.parse"(
            /// The colour as ASS writes it: `"&H0000FF&"`, `"&H00FFFFFF"`.
            color: "string",
        ) -> (
            /// Red, 0 to 255.
            r: "integer",
            /// Green, 0 to 255.
            g: "integer",
            /// Blue, 0 to 255.
            b: "integer",
        )
        errors "When `color` isn't hexadecimal digits once the `&`s and the \
               `H` are taken off."
        example r#"local r, g, b = moosub.color.parse("&H0080FF&")
    -- r == 255, g == 128, b == 0"#
        scope Both since 2
        = |lua, _| {
            let parse = lua.create_function(|_, color: mlua::String| {
                let color = color.to_str()?;
                parse(&color).ok_or_else(|| {
                    mlua::Error::runtime(format!("not an ASS colour: {:?}", &*color))
                })
            })?;
            Ok(Value::Function(parse))
        };

        /// An ASS colour, `&HBBGGRR&`, from red, green and blue.
        ///
        /// Each is rounded to the nearest integer, a half to the even one
        /// (as Python's `round`), and clamped to 0 to 255, so the means and
        /// blends a script computes can go in as they are.
        fn "moosub.color.format"(
            /// Red.
            r: "number",
            /// Green.
            g: "number",
            /// Blue.
            b: "number",
        ) -> (
            /// The colour, with upper-case digits: `"&H0080FF&"`.
            color: "string",
        )
        errors "When a channel is NaN or not a number."
        example r#"moosub.color.format(255, 127.5, -3) -- "&H0080FF&""#
        scope Both since 2
        = |lua, _| {
            let format = lua.create_function(|_, (r, g, b): (f64, f64, f64)| {
                let [r, g, b] = [r, g, b].map(channel);
                match (r, g, b) {
                    (Some(r), Some(g), Some(b)) => Ok(format!("&H{b:02X}{g:02X}{r:02X}&")),
                    _ => Err(mlua::Error::runtime("a channel is NaN")),
                }
            })?;
            Ok(Value::Function(format))
        };
    },
};

/// `color`'s red, green and blue: Python's
/// `int(color.strip("&").lstrip("Hh"), 16) & 0xFFFFFF`, split, except
/// that a `-` sign is refused (Python wraps it round), as no colour has
/// one.
fn parse(color: &str) -> Option<(u8, u8, u8)> {
    let digits = color
        .trim_matches('&')
        .trim_start_matches(['H', 'h'])
        .trim();
    let digits = digits.strip_prefix('+').unwrap_or(digits);
    let digits = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
        .unwrap_or(digits);
    let mut value = 0_u32;
    let mut any = false;
    let mut after_digit = false;
    for c in digits.chars() {
        // Python takes `_` between digits
        if c == '_' && after_digit {
            after_digit = false;
            continue;
        }
        value = ((value << 4) | c.to_digit(16)?) & 0x00FF_FFFF;
        any = true;
        after_digit = true;
    }
    if !any || !after_digit {
        return None;
    }
    let [b, g, r] = [value >> 16, value >> 8, value].map(|v| (v & 0xFF) as u8);
    Some((r, g, b))
}

/// A channel as Python's `min(255, max(0, round(value)))`; `None` for NaN.
fn channel(value: f64) -> Option<u8> {
    if value.is_nan() {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to 0..=255 first"
    )]
    Some(value.round_ties_even().clamp(0.0, 255.0) as u8)
}

#[cfg(test)]
mod tests {
    use mlua::Lua;

    use super::*;

    #[test]
    fn colours_parse_as_python_s_ass_rgb() {
        for (color, rgb) in [
            ("&H0080FF&", Some((255, 128, 0))),
            ("&H80FFFFFF", Some((255, 255, 255))),
            ("&h00ff00", Some((0, 255, 0))),
            ("FF0000", Some((0, 0, 255))),
            ("&H12_34_56&", Some((0x56, 0x34, 0x12))),
            ("&H0x10&", Some((0x10, 0, 0))),
            ("&H&", None),
            ("&HXYZ&", None),
            ("&H12_&", None),
        ] {
            assert_eq!(parse(color), rgb, "{color}");
        }
    }

    #[test]
    fn channels_round_half_to_even_and_clamp() {
        let rounded: Vec<Option<u8>> = [0.5, 1.5, 2.5, 127.4, -3.0, 300.0, f64::NAN]
            .into_iter()
            .map(channel)
            .collect();
        assert_eq!(
            rounded,
            [
                Some(0),
                Some(2),
                Some(2),
                Some(127),
                Some(0),
                Some(255),
                None
            ]
        );
    }

    #[test]
    fn the_module_converts_both_ways() {
        let lua = Lua::new();
        let moosub =
            crate::api::moosub_table(&lua, &crate::api::InstallCx::SCRIPT).expect("the table");
        lua.globals().set("moosub", moosub).unwrap();
        let (color, r, g, b): (String, u8, u8, u8) = lua
            .load(
                r#"local r, g, b = moosub.color.parse("&H0080FF&")
return moosub.color.format(255, 127.5, -3), r, g, b"#,
            )
            .eval()
            .unwrap();
        assert_eq!((color.as_str(), r, g, b), ("&H0080FF&", 255, 128, 0));
        let error = lua
            .load(r#"moosub.color.parse("blue")"#)
            .exec()
            .unwrap_err();
        assert!(error.to_string().contains("not an ASS colour"), "{error}");
    }
}
