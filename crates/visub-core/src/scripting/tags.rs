//! The helpers scripts get for a line's leading override block: port of
//! `split_tags`, `tag_args`, `without_tags` and `shift_times` in
//! bubblesub2/scripting.py, scanning by hand where Python's regexes look
//! ahead (the `regex` crate has no lookaround).

use std::borrow::Cow;
use std::ops::Range;

/// Tags whose value is a name, letters and all (`\fnArial`, `\rSign`).
const NAMED_VALUE_TAGS: [&str; 2] = ["fn", "r"];

/// A text's leading override block's contents (without the braces; ""
/// without one) and the text after it.
pub fn split_tags(text: &str) -> (&str, &str) {
    if let Some(inner) = text.strip_prefix('{')
        && let Some(end) = inner.find('}')
    {
        return (&inner[..end], &inner[end + 1..]);
    }
    ("", text)
}

/// One `\name` in an override block: where it is, and its parenthesised
/// arguments or its bare value.
struct TagMatch<'t> {
    range: Range<usize>,
    args: Option<&'t str>,
    value: &'t str,
}

fn tag_matches<'t>(tags: &'t str, name: &str) -> impl Iterator<Item = TagMatch<'t>> {
    let named = NAMED_VALUE_TAGS.contains(&name);
    let mut from = 0;
    std::iter::from_fn(move || {
        while let Some(found) = tags[from..].find('\\').map(|at| from + at) {
            let after = found + 1 + name.len();
            if !tags[found + 1..].starts_with(name) {
                from = found + 1;
                continue;
            }
            let rest = &tags[after..];
            if let Some(inner) = rest.strip_prefix('(')
                && let Some(close) = inner.find(')')
            {
                from = after + close + 2;
                return Some(TagMatch {
                    range: found..from,
                    args: Some(&inner[..close]),
                    value: "",
                });
            }
            if !named && rest.starts_with(|c: char| c.is_ascii_alphabetic()) {
                from = found + 1;
                continue;
            }
            let end = rest.find(['\\', '(']).unwrap_or(rest.len());
            from = after + end;
            return Some(TagMatch {
                range: found..from,
                args: None,
                value: &rest[..end],
            });
        }
        None
    })
}

/// The arguments of the last `\name` in `tags` (an override block's
/// contents): `["320", "40"]` for `\pos(320,40)`, `["8"]` for `\an8`;
/// `None` when it isn't there.
pub fn tag_args<'t>(tags: &'t str, name: &str) -> Option<Vec<&'t str>> {
    let last = tag_matches(tags, name).last()?;
    Some(match last.args {
        Some(args) => args.split(',').map(str::trim).collect(),
        None => vec![last.value.trim()],
    })
}

/// `tags` (an override block's contents) without any `\name` of `names`.
pub fn without_tags<'t>(tags: &'t str, names: &[&str]) -> Cow<'t, str> {
    let mut tags = Cow::Borrowed(tags);
    for name in names {
        let ranges: Vec<Range<usize>> = tag_matches(&tags, name).map(|m| m.range).collect();
        if ranges.is_empty() {
            continue;
        }
        let mut kept = String::with_capacity(tags.len());
        let mut last = 0;
        for range in ranges {
            kept.push_str(&tags[last..range.start]);
            last = range.end;
        }
        kept.push_str(&tags[last..]);
        tags = Cow::Owned(kept);
    }
    tags
}

/// Each `\t(...)` in `tags`: where it is, and what's inside its
/// parentheses.
fn transforms(tags: &str) -> Vec<(Range<usize>, &str)> {
    let mut found = Vec::new();
    let mut start = 0;
    while let Some(at) = tags[start..].find("\\t(").map(|at| start + at) {
        let mut depth = 0i32;
        let mut end = at + 2;
        for (offset, c) in tags[at + 2..].char_indices() {
            end = at + 2 + offset;
            depth += match c {
                '(' => 1,
                ')' => -1,
                _ => 0,
            };
            if depth == 0 {
                break;
            }
        }
        let close = (end + 1).min(tags.len());
        found.push((at..close, &tags[at + 3..end.max(at + 3)]));
        start = close;
    }
    found
}

/// A signed integer at the start of `text`, and the rest.
fn leading_int(text: &str) -> Option<(i64, &str)> {
    let sign = usize::from(text.starts_with('-'));
    let digits = text[sign..]
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len() - sign);
    if digits == 0 {
        return None;
    }
    let end = sign + digits;
    Some((text[..end].parse().ok()?, &text[end..]))
}

/// `\t`'s `begin,end,[accel,]` before its tags: Python's
/// `(-?\d+),(-?\d+),(?:(-?[\d.]+),)?(?=\\)`.
fn transform_times(inside: &str) -> Option<(i64, i64, Option<&str>, &str)> {
    let (begin, rest) = leading_int(inside)?;
    let rest = rest.strip_prefix(',')?;
    let (end, rest) = leading_int(rest)?;
    let rest = rest.strip_prefix(',')?;
    let accel_len = usize::from(rest.starts_with('-'));
    let accel_end = accel_len
        + rest[accel_len..]
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len() - accel_len);
    if accel_end > accel_len
        && let Some(after) = rest[accel_end..].strip_prefix(',')
        && after.starts_with('\\')
    {
        return Some((begin, end, Some(&rest[..accel_end]), after));
    }
    rest.starts_with('\\').then_some((begin, end, None, rest))
}

fn shift_transform(inside: &str, offset: i64, duration: i64) -> String {
    let whole;
    let inside = if transform_times(inside).is_some() {
        inside
    } else {
        // \t(tags) or \t(accel,tags): over the whole line
        whole = match inside.split_once(',') {
            Some((accel, rest)) if !accel.starts_with('\\') => {
                format!("0,{duration},{accel},{rest}")
            }
            _ => format!("0,{duration},{inside}"),
        };
        &whole
    };
    let Some((begin, end, accel, rest)) = transform_times(inside) else {
        return format!("\\t({inside})");
    };
    let (begin, end) = (begin - offset, end - offset);
    if end <= 0 {
        // over before the event starts: its end state
        return rest.to_owned();
    }
    let accel = accel.map_or_else(String::new, |accel| format!("{accel},"));
    format!("\\t({begin},{end},{accel}{rest})")
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "an alpha rounded between 0 and 255"
)]
fn alpha(fraction: f64) -> i64 {
    (255.0 * fraction).round_ties_even() as i64
}

/// The `\fade` that carries on a `\fad(fade_in,fade_out)` of a line
/// `duration` ms long in an event starting `offset` ms into it.
#[expect(clippy::cast_precision_loss, reason = "times in ms are far below 2^52")]
fn fade_at(offset: i64, duration: i64, fade_in: i64, fade_out: i64) -> String {
    let out_start = duration - fade_out;
    if offset < fade_in {
        let a = alpha(1.0 - offset as f64 / fade_in as f64);
        return format!(
            "\\fade({a},0,255,0,{},{},{})",
            fade_in - offset,
            fade_in.max(out_start) - offset,
            duration - offset
        );
    }
    if offset < out_start {
        return format!(
            "\\fade(0,0,255,0,0,{},{})",
            out_start - offset,
            duration - offset
        );
    }
    let a = if fade_out == 0 {
        255
    } else {
        alpha((offset - out_start) as f64 / fade_out as f64)
    };
    format!("\\fade({a},{a},255,0,0,0,{})", duration - offset)
}

/// `tags` of a line `duration` ms long, for an event cut from it
/// `offset` ms after its start: `\t` times moved (one already over
/// becomes its end state; one under way keeps a start before the event,
/// which libass follows) and `\fad` made the `\fade` that keeps the
/// line's fade.
pub fn shift_times(tags: &str, offset: i64, duration: i64) -> String {
    let fad: Option<(i64, i64)> = tag_args(tags, "fad")
        .and_then(|args| Some((args.first()?.parse().ok()?, args.get(1)?.parse().ok()?)));
    let tags = without_tags(tags, &["fad"]);
    let mut shifted = String::with_capacity(tags.len());
    let mut last = 0;
    for (range, inside) in transforms(&tags) {
        shifted.push_str(&tags[last..range.start]);
        shifted.push_str(&shift_transform(inside, offset, duration));
        last = range.end;
    }
    shifted.push_str(&tags[last..]);
    if let Some((fade_in, fade_out)) = fad {
        shifted.push_str(&fade_at(offset, duration, fade_in, fade_out));
    }
    shifted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_tags_cases() {
        assert_eq!(
            split_tags("{\\pos(1,2)\\blur3}Hi"),
            ("\\pos(1,2)\\blur3", "Hi")
        );
        assert_eq!(split_tags("Hi {\\i1}there"), ("", "Hi {\\i1}there"));
    }

    #[test]
    fn tag_args_and_without_tags() {
        let tags = "\\an8\\fscx120\\fs50\\pos(320, 40)\\b1\\blur2\\fnArial Black\\pos(1,2)";
        assert_eq!(tag_args(tags, "pos"), Some(vec!["1", "2"]));
        assert_eq!(tag_args(tags, "an"), Some(vec!["8"]));
        assert_eq!(tag_args(tags, "fs"), Some(vec!["50"]));
        assert_eq!(tag_args(tags, "b"), Some(vec!["1"]));
        assert_eq!(tag_args(tags, "fn"), Some(vec!["Arial Black"]));
        assert_eq!(tag_args(tags, "a"), None);
        assert_eq!(tag_args(tags, "clip"), None);
        assert_eq!(
            without_tags(tags, &["pos", "b"]),
            "\\an8\\fscx120\\fs50\\blur2\\fnArial Black"
        );
    }

    #[test]
    fn shift_times_moves_transforms_and_fades() {
        assert_eq!(
            shift_times("\\t(0,500,\\blur3)\\t(100,200,\\bord1)", 300, 1000),
            "\\t(-300,200,\\blur3)\\bord1"
        );
        assert_eq!(
            shift_times("\\t(\\fscx120)", 250, 1000),
            "\\t(-250,750,\\fscx120)"
        );
        assert_eq!(
            shift_times("\\t(2,\\fscx120)", 0, 1000),
            "\\t(0,1000,2,\\fscx120)"
        );
        assert_eq!(
            shift_times("\\blur1\\fad(200,200)", 100, 1000),
            "\\blur1\\fade(128,0,255,0,100,700,900)"
        );
        assert_eq!(
            shift_times("\\fad(200,200)", 500, 1000),
            "\\fade(0,0,255,0,0,300,500)"
        );
        assert_eq!(
            shift_times("\\fad(200,200)", 900, 1000),
            "\\fade(128,128,255,0,0,0,100)"
        );
    }
}
