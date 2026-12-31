//! The range at the front of an ex line: `%`, `*`, and up to two
//! addresses joined by `,` or `;`.
//!
//! An address is a base (a 1-based number, `.`, `$`, `'x` for a mark,
//! `/pat/` or `?pat?` for the next or previous matching line) followed by
//! any number of `+N` / `-N` offsets; a lone offset (`+3`) counts from the
//! current line. `;` makes the second address count from the first.

use crate::cmd::CommandError;
use crate::document::SubsNamespace;
use crate::document::subs_query::compile_pattern;
use crate::editor::Editor;
use crate::marks;

/// What an address counts from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Base {
    Line(usize),
    Current,
    Last,
    Mark(char),
    Search { pattern: String, backward: bool },
}

/// A base and the offsets after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Address {
    pub base: Base,
    pub offset: i64,
}

impl Address {
    fn plain(base: Base) -> Self {
        Self { base, offset: 0 }
    }

    /// `.`, with nothing added.
    pub(super) fn is_plain_current(&self) -> bool {
        self.base == Base::Current && self.offset == 0
    }

    /// As a 0-based line index, clamped to the document (which is not
    /// empty); `current` is the line `.` and searches count from.
    pub(super) fn index(
        &self,
        editor: &Editor,
        subs: &SubsNamespace,
        current: usize,
    ) -> Result<usize, CommandError> {
        let count = subs.count();
        let base = match &self.base {
            Base::Line(number) => i64::try_from(*number).unwrap_or(i64::MAX) - 1,
            Base::Current => i64::try_from(current).unwrap_or(0),
            Base::Last => i64::try_from(count).unwrap_or(0) - 1,
            Base::Mark(name) => {
                let line = marks::mark_line(editor, subs, *name)
                    .ok_or_else(|| CommandError::Failed("Mark not set".to_owned()))?;
                i64::try_from(line).unwrap_or(0)
            }
            Base::Search { pattern, backward } => {
                i64::try_from(search(subs, pattern, *backward, current)?).unwrap_or(0)
            }
        };
        let at = base
            .saturating_add(self.offset)
            .clamp(0, i64::try_from(count).unwrap_or(0) - 1);
        Ok(usize::try_from(at).unwrap_or(0))
    }
}

/// The nearest line after (or before) `current` whose text matches,
/// wrapping around the document.
fn search(
    subs: &SubsNamespace,
    pattern: &str,
    backward: bool,
    current: usize,
) -> Result<usize, CommandError> {
    let regex = compile_pattern(pattern, None)
        .map_err(|error| CommandError::Failed(format!("bad regex: {error}")))?;
    let count = subs.count();
    (1..=count)
        .map(|step| {
            if backward {
                (current + count - step % count) % count
            } else {
                (current + step) % count
            }
        })
        .find(|&index| regex.is_match(&subs.line(index).text))
        .ok_or_else(|| CommandError::Failed(format!("Pattern not found: {pattern}")))
}

/// What was typed before the command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Range {
    pub start: Address,
    pub end: Address,
    /// Two addresses (or `%`) were given, not one.
    pub pair: bool,
    /// The two were joined by `;`: the second counts from the first.
    pub step: bool,
}

impl Range {
    /// The 0-based first and last line.
    pub(super) fn lines(
        &self,
        editor: &Editor,
        subs: &SubsNamespace,
    ) -> Result<(usize, usize), CommandError> {
        let current = subs.current_sub().unwrap_or(0);
        let start = self.start.index(editor, subs, current)?;
        let end = self
            .end
            .index(editor, subs, if self.step { start } else { current })?;
        Ok((start, end))
    }
}

/// One address off the front of `text`: it and the rest. `None` when
/// there is no address.
fn parse_address(text: &str) -> (Option<Address>, &str) {
    let mut rest = text;
    let digits = |text: &str| text.bytes().take_while(u8::is_ascii_digit).count();
    let base = if let Some(after) = rest.strip_prefix('.') {
        rest = after;
        Some(Base::Current)
    } else if let Some(after) = rest.strip_prefix('$') {
        rest = after;
        Some(Base::Last)
    } else if let Some(after) = rest.strip_prefix('\'')
        && let Some(name) = after.chars().next()
    {
        rest = &after[name.len_utf8()..];
        Some(Base::Mark(name))
    } else if let Some(delimiter) = rest.chars().next().filter(|c| matches!(c, '/' | '?')) {
        let mut pattern = String::new();
        let mut chars = rest[1..].char_indices();
        let mut end = rest.len();
        while let Some((at, c)) = chars.next() {
            match c {
                '\\' => match chars.next() {
                    Some((_, next)) if next == delimiter => pattern.push(next),
                    Some((_, next)) => {
                        pattern.push('\\');
                        pattern.push(next);
                    }
                    None => pattern.push('\\'),
                },
                c if c == delimiter => {
                    end = at + 2;
                    break;
                }
                c => pattern.push(c),
            }
        }
        rest = &rest[end.min(rest.len())..];
        Some(Base::Search {
            pattern,
            backward: delimiter == '?',
        })
    } else if digits(rest) > 0 {
        let (number, after) = rest.split_at(digits(rest));
        rest = after;
        Some(Base::Line(number.parse().unwrap_or(usize::MAX)))
    } else {
        None
    };
    let mut offset = 0_i64;
    let mut offsets = false;
    while let Some(sign) = rest.chars().next().filter(|c| matches!(c, '+' | '-')) {
        let after = &rest[1..];
        let len = digits(after);
        let amount: i64 = if len == 0 {
            1
        } else {
            after[..len].parse().unwrap_or(i64::MAX)
        };
        offset = offset.saturating_add(if sign == '+' { amount } else { -amount });
        offsets = true;
        rest = &after[len..];
    }
    match (base, offsets) {
        (None, false) => (None, text),
        (None, true) => (
            Some(Address {
                base: Base::Current,
                offset,
            }),
            rest,
        ),
        (Some(base), _) => (Some(Address { base, offset }), rest),
    }
}

/// Reads a range off the front of `raw`: it and the rest of the line,
/// which starts at the command.
pub(super) fn parse_range(raw: &str) -> (Option<Range>, &str) {
    let raw = raw.trim_start();
    let whole = |start, end| Range {
        start: Address::plain(start),
        end: Address::plain(end),
        pair: true,
        step: false,
    };
    if let Some(rest) = raw.strip_prefix('%') {
        return (Some(whole(Base::Line(1), Base::Last)), rest.trim_start());
    }
    if let Some(rest) = raw.strip_prefix('*') {
        return (
            Some(whole(Base::Mark('<'), Base::Mark('>'))),
            rest.trim_start(),
        );
    }
    // each address, and whether a `;` (not a `,`) followed it
    let mut items: Vec<(Address, bool)> = Vec::new();
    let mut rest = raw;
    let mut dangling = false;
    loop {
        let (address, after) = parse_address(rest);
        let separator = after.chars().next().filter(|c| matches!(c, ',' | ';'));
        if address.is_none() && separator.is_none() {
            break;
        }
        items.push((
            address.unwrap_or_else(|| Address::plain(Base::Current)),
            separator == Some(';'),
        ));
        dangling = separator.is_some();
        rest = &after[usize::from(separator.is_some())..];
        if separator.is_none() {
            break;
        }
    }
    if dangling {
        items.push((Address::plain(Base::Current), false));
    }
    let [.., (start, step), (end, _)] = items.as_slice() else {
        return match items.pop() {
            Some((address, _)) => (
                Some(Range {
                    start: address.clone(),
                    end: address,
                    pair: false,
                    step: false,
                }),
                rest.trim_start(),
            ),
            None => (None, raw),
        };
    };
    (
        Some(Range {
            start: start.clone(),
            end: end.clone(),
            pair: true,
            step: *step,
        }),
        rest.trim_start(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(number: usize) -> Address {
        Address::plain(Base::Line(number))
    }

    fn at(base: Base, offset: i64) -> Address {
        Address { base, offset }
    }

    #[test]
    fn ranges_read_off_the_front() {
        let range = |raw| parse_range(raw);
        let pair = |start, end, step| {
            Some(Range {
                start,
                end,
                pair: true,
                step,
            })
        };
        assert_eq!(
            range("%d"),
            (pair(line(1), Address::plain(Base::Last), false), "d")
        );
        assert_eq!(
            range("2,$ d"),
            (pair(line(2), Address::plain(Base::Last), false), "d")
        );
        assert_eq!(
            range("'<,'>s/a/b/"),
            (
                pair(
                    Address::plain(Base::Mark('<')),
                    Address::plain(Base::Mark('>')),
                    false
                ),
                "s/a/b/"
            )
        );
        assert_eq!(
            range(".-1;+2d"),
            (pair(at(Base::Current, -1), at(Base::Current, 2), true), "d")
        );
        assert_eq!(
            range("3,d"),
            (pair(line(3), Address::plain(Base::Current), false), "d")
        );
        assert_eq!(
            range(",4d"),
            (pair(Address::plain(Base::Current), line(4), false), "d")
        );
        assert_eq!(
            range("/a\\/b/+1d"),
            (
                Some(Range {
                    start: at(
                        Base::Search {
                            pattern: "a/b".to_owned(),
                            backward: false
                        },
                        1
                    ),
                    end: at(
                        Base::Search {
                            pattern: "a/b".to_owned(),
                            backward: false
                        },
                        1
                    ),
                    pair: false,
                    step: false,
                }),
                "d"
            )
        );
        assert_eq!(range("set"), (None, "set"));
        assert_eq!(range("5").0.map(|range| range.start), Some(line(5)));
    }
}
