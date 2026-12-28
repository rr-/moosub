//! Breaking text into lines as the file formats read them: every
//! Unicode line break counts, and a last empty piece is no line.

/// `text`'s lines, as the file formats break them: at `\n`, `\r`, `\r\n`, `\v`, `\f`,
/// `\x1c`-`\x1e`, `\x85`, ` ` and ` `, dropping them and any
/// empty last piece. Borrows from `text`.
pub fn split_lines(text: &str) -> SplitLines<'_> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_break_ends_a_line() {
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
            assert_eq!(split_lines(text).collect::<Vec<_>>(), expected, "{text:?}");
        }
    }
}
