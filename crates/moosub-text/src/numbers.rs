//! Numbers as the file formats and commands spell them: writing floats
//! so a file written back reads the same, and reading what a field or a
//! command's argument holds.

use std::fmt::{self, Write};

/// A float as the file formats write it: the shortest digits that read
/// back the same, always with a fraction or an exponent (`20.0`, `0.5`,
/// `1e-05`, `1e+16`).
#[derive(Debug)]
pub struct FloatText(pub f64);

impl fmt::Display for FloatText {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = self.0;
        if value.is_nan() {
            return out.write_str("nan");
        }
        if value.is_infinite() {
            return out.write_str(if value < 0.0 { "-inf" } else { "inf" });
        }
        if value == 0.0 {
            return out.write_str(if value.is_sign_negative() {
                "-0.0"
            } else {
                "0.0"
            });
        }
        // shortest round-trip digits, as `d.ddde<exp>`
        let sci = format!("{value:e}");
        let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
        let exp: i32 = exp.parse().unwrap_or(0);
        let (sign, mantissa) = mantissa
            .strip_prefix('-')
            .map_or(("", mantissa), |m| ("-", m));
        let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
        out.write_str(sign)?;
        if (-4..16).contains(&exp) {
            if exp < 0 {
                out.write_str("0.")?;
                for _ in 0..(-exp - 1) {
                    out.write_char('0')?;
                }
                out.write_str(&digits)
            } else {
                #[expect(
                    clippy::cast_sign_loss,
                    reason = "this branch only sees a non-negative exponent"
                )]
                let int_len = exp as usize + 1;
                if digits.len() <= int_len {
                    out.write_str(&digits)?;
                    for _ in digits.len()..int_len {
                        out.write_char('0')?;
                    }
                    out.write_str(".0")
                } else {
                    write!(out, "{}.{}", &digits[..int_len], &digits[int_len..])
                }
            }
        } else {
            out.write_str(&digits[..1])?;
            if digits.len() > 1 {
                write!(out, ".{}", &digits[1..])?;
            }
            write!(out, "e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
        }
    }
}

/// An ASS file's integer field; 0 when it isn't one.
pub fn parse_int_or_zero(text: &str) -> i32 {
    text.trim().parse().unwrap_or(0)
}

/// An ASS file's float field; 0 when it isn't one.
pub fn parse_float_or_zero(text: &str) -> f64 {
    text.trim().parse().unwrap_or(0.0)
}

/// An integer a user typed: surrounding whitespace, a sign, and digits
/// that single underscores may group; None when it isn't one (or is too
/// big).
pub fn parse_int(text: &str) -> Option<i64> {
    let text = text.trim();
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if !underscored_digits(digits) {
        return None;
    }
    text.replace('_', "").parse().ok()
}

/// A float a user typed: as Rust reads it, with surrounding whitespace
/// and underscores between digits allowed.
pub fn parse_float(text: &str) -> Option<f64> {
    let text = text.trim();
    let bytes = text.as_bytes();
    let between_digits = bytes.iter().enumerate().all(|(at, &byte)| {
        byte != b'_'
            || (at > 0
                && bytes[at - 1].is_ascii_digit()
                && bytes.get(at + 1).is_some_and(u8::is_ascii_digit))
    });
    if !between_digits {
        return None;
    }
    text.replace('_', "").parse().ok()
}

/// Digits, with single underscores only between them.
fn underscored_digits(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with('_')
        && !text.ends_with('_')
        && !text.contains("__")
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_numbers_allow_grouping_underscores() {
        assert_eq!(parse_int(" +1_000 "), Some(1000));
        assert_eq!(parse_int("-5"), Some(-5));
        for bad in ["", "1__0", "_1", "1_", "1.0", "- 1", "x"] {
            assert_eq!(parse_int(bad), None, "{bad:?}");
        }
        assert_eq!(parse_float(" 1_0.5 "), Some(10.5));
        assert_eq!(parse_float("-inf"), Some(f64::NEG_INFINITY));
        for bad in ["", "1__0", "_1", "x", "1_.0"] {
            assert_eq!(parse_float(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn floats_keep_a_fraction_or_an_exponent() {
        let cases = [
            (20.0, "20.0"),
            (0.0, "0.0"),
            (0.5, "0.5"),
            (-1.5, "-1.5"),
            (100.0, "100.0"),
            (2.25, "2.25"),
            (1234.5678, "1234.5678"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (1.5e-7, "1.5e-07"),
            (1e15, "1000000000000000.0"),
            (1e16, "1e+16"),
            (1.25e20, "1.25e+20"),
            (f64::INFINITY, "inf"),
        ];
        for (value, expected) in cases {
            assert_eq!(FloatText(value).to_string(), expected, "{value}");
        }
    }
}
