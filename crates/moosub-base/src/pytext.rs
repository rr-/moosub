//! The few Python string behaviours the file formats depend on, so a
//! file written back comes out as Python writes it.

use std::fmt::{self, Write};

/// Python's `str.splitlines()`: breaks at `\n`, `\r`, `\r\n`, `\v`, `\f`,
/// `\x1c`-`\x1e`, `\x85`, ` ` and ` `, dropping them and any
/// empty last piece. Borrows from `text`.
pub fn splitlines(text: &str) -> SplitLines<'_> {
    SplitLines { rest: text }
}

#[derive(Debug, Clone)]
pub struct SplitLines<'a> {
    rest: &'a str,
}

const fn is_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r' | '\x0b' | '\x0c' | '\x1c'..='\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

impl<'a> SplitLines<'a> {
    /// The text after the lines handed out so far.
    pub const fn remainder(&self) -> &'a str {
        self.rest
    }
}

impl<'a> Iterator for SplitLines<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        if self.rest.is_empty() {
            return None;
        }
        let Some(at) = self.rest.find(is_break) else {
            return Some(std::mem::take(&mut self.rest));
        };
        let line = &self.rest[..at];
        let after = &self.rest[at..];
        let skip = if after.starts_with("\r\n") {
            2
        } else {
            after.chars().next().map_or(0, char::len_utf8)
        };
        self.rest = &after[skip..];
        Some(line)
    }
}

/// `repr(float)` as Python prints it (`20.0`, `0.5`, `1e-05`, `1e+16`).
#[derive(Debug)]
pub struct PyFloat(pub f64);

impl fmt::Display for PyFloat {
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

/// `int(text)` for the plain cases ASS files hold; 0 when it isn't one,
/// as `ass._parse_int`.
pub fn parse_int_or_zero(text: &str) -> i32 {
    text.trim().parse().unwrap_or(0)
}

pub fn parse_float_or_zero(text: &str) -> f64 {
    text.trim().parse().unwrap_or(0.0)
}

/// Python's `repr()` of a string: in single quotes, or double ones when
/// it holds a single quote and no double one, with backslashes, that quote
/// and unprintable characters escaped.
pub fn repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if u32::from(c) < 0x20 || u32::from(c) == 0x7f => {
                let _ = write!(out, "\\x{:02x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// Python's `int(text)`: surrounding whitespace, a sign, and digits that
/// single underscores may group; None when it isn't one (or is too big).
pub fn parse_int(text: &str) -> Option<i64> {
    let text = text.trim();
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if !underscored_digits(digits) {
        return None;
    }
    text.replace('_', "").parse().ok()
}

/// Python's `float(text)`: as Rust reads it, with surrounding whitespace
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
    fn repr_quotes_as_python() {
        let cases = [
            ("x", "'x'"),
            ("it's", "\"it's\""),
            ("'\"", "'\\'\"'"),
            ("a\\b\n", "'a\\\\b\\n'"),
            ("\x01", "'\\x01'"),
            ("ł", "'ł'"),
        ];
        for (text, expected) in cases {
            assert_eq!(repr(text), expected, "{text:?}");
        }
    }

    #[test]
    fn numbers_parse_as_python() {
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
    fn splitlines_matches_python() {
        let cases: [(&str, &[&str]); 8] = [
            ("", &[]),
            ("a", &["a"]),
            ("a\n", &["a"]),
            ("a\n\nb", &["a", "", "b"]),
            ("a\r\nb\rc", &["a", "b", "c"]),
            ("a\u{2028}b\u{85}c\x0cd", &["a", "b", "c", "d"]),
            ("\n", &[""]),
            ("a\r\n\r\n", &["a", ""]),
        ];
        for (text, expected) in cases {
            assert_eq!(splitlines(text).collect::<Vec<_>>(), expected, "{text:?}");
        }
    }

    #[test]
    fn floats_print_as_python_repr() {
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
            assert_eq!(PyFloat(value).to_string(), expected, "{value}");
        }
    }
}
