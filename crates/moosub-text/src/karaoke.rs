//! Karaoke syllables, the ASS `\k` family of tags in a line's text.
//!
//! A song line times its syllables with `{\kNN}` tags (also `\K`, `\kf`
//! and `\ko`; NN in centiseconds), each timing the text that follows it,
//! e.g. `{\k20}ど{\k15}こ{\k18}か{\k22}ら`. Nothing here is a karaoke data
//! model: the tags stay part of the text, in whatever language it is, and
//! an edit rewrites only their numbers, so the syllables' texts and the
//! other override tags in their blocks stay as they were.
//!
//! Spans are byte offsets into the line's text; they are only ever used
//! to slice that same text.

use std::fmt::Write as _;
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

static BLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([^}]*)\}").expect("a regex"));
// one override tag in a block; a `\t(...)` and the like keeps its argument
static TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\\[^\\{}()]+(?:\([^)]*\))?").expect("a regex"));
static KARAOKE_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\\(kf|ko|k|K)([0-9]+)$").expect("a regex"));
// the tags `split_on_karaoke_tags` cuts at, `\Kf` and `\Ko` too
static CUT_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\\[kK][of]?(\d+)$").expect("a regex"));
static HAS_KARAOKE_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\\[kK][of]?\d").expect("a regex"));

/// What shows as a space in the text: hard and soft line breaks and the
/// hard space.
fn space_escape_len(rest: &str) -> Option<usize> {
    if rest.starts_with("\\N") || rest.starts_with("\\n") || rest.starts_with("\\h") {
        Some(2)
    } else if rest.starts_with('\n') {
        Some(1)
    } else {
        None
    }
}

/// `plain` onto `out`, its line breaks as spaces.
fn push_with_spaces(out: &mut String, plain: &str) {
    let mut at = 0;
    while at < plain.len() {
        if let Some(len) = space_escape_len(&plain[at..]) {
            out.push(' ');
            at += len;
        } else {
            let c = plain[at..].chars().next().expect("not at the end");
            out.push(c);
            at += c.len_utf8();
        }
    }
}

/// Which tag times a syllable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KaraokeTag {
    /// `\k`
    K,
    /// `\K`
    CapitalK,
    /// `\kf`
    Fill,
    /// `\ko`
    Outline,
}

impl KaraokeTag {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::K => "k",
            Self::CapitalK => "K",
            Self::Fill => "kf",
            Self::Outline => "ko",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "k" => Self::K,
            "K" => Self::CapitalK,
            "kf" => Self::Fill,
            "ko" => Self::Outline,
            _ => return None,
        })
    }
}

/// One `\k`-timed syllable, its times relative to the line's start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Syllable {
    pub start_ms: i64,
    pub end_ms: i64,
    /// The text it times, override blocks left out and line breaks as
    /// spaces.
    pub text: String,
    pub tag: KaraokeTag,
    /// Where the tag's number is in the line's text.
    pub value_span: Range<usize>,
    /// Where the text it times is in the line's text: from its tag's block
    /// to the next karaoke tag's block, other blocks included.
    pub text_span: Range<usize>,
}

impl Syllable {
    pub const fn duration_ms(&self) -> i64 {
        self.end_ms - self.start_ms
    }
}

/// `value / by` rounded, ties to even.
#[expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "times in ms are far below 2^52"
)]
fn round_div(value: i64, by: i64) -> i64 {
    (value as f64 / by as f64).round_ties_even() as i64
}

/// The syllables `text`'s karaoke tags time, in order; none without tags.
/// Text before the first tag isn't a syllable: it is lit from the start.
pub fn parse_syllables(text: &str) -> Vec<Syllable> {
    struct Found {
        tag: KaraokeTag,
        centiseconds: i64,
        value_span: Range<usize>,
        block: Range<usize>,
        /// What it times, without blocks, its breaks as spaces.
        text: String,
    }
    let mut found: Vec<Found> = Vec::new();
    let mut pos = 0;
    for block in BLOCK.captures_iter(text) {
        let whole = block.get(0).expect("a match");
        if let Some(last) = found.last_mut() {
            push_with_spaces(&mut last.text, &text[pos..whole.start()]);
        }
        pos = whole.end();
        let inner = block.get(1).expect("a group");
        for tag in TAG.find_iter(inner.as_str()) {
            let Some(karaoke) = KARAOKE_TAG.captures(tag.as_str()) else {
                continue;
            };
            let number = karaoke.get(2).expect("a number");
            let start = inner.start() + tag.start() + number.start();
            found.push(Found {
                tag: KaraokeTag::from_name(karaoke.get(1).expect("a tag").as_str())
                    .expect("the pattern's tags"),
                centiseconds: number.as_str().parse().unwrap_or(i64::MAX / 20),
                value_span: start..start + number.as_str().len(),
                block: whole.range(),
                text: String::new(),
            });
        }
    }
    if let Some(last) = found.last_mut() {
        push_with_spaces(&mut last.text, &text[pos..]);
    }

    let mut syllables = Vec::with_capacity(found.len());
    let mut time_ms = 0;
    let mut found = found.into_iter().peekable();
    while let Some(one) = found.next() {
        let end_ms = time_ms + one.centiseconds * 10;
        let text_end = found.peek().map_or(text.len(), |next| next.block.start);
        syllables.push(Syllable {
            start_ms: time_ms,
            end_ms,
            text: one.text,
            tag: one.tag,
            value_span: one.value_span,
            text_span: one.block.end..text_end.max(one.block.end),
        });
        time_ms = end_ms;
    }
    syllables
}

/// Where one syllable ends and the next starts, relative to the line's
/// start: boundary `i` is between syllables `i` and `i + 1`.
pub fn boundaries_ms(syllables: &[Syllable]) -> Vec<i64> {
    syllables
        .iter()
        .rev()
        .skip(1)
        .rev()
        .map(|s| s.end_ms)
        .collect()
}

/// `text` with boundary `index` moved to `offset_ms` after the line's
/// start, to the nearest centisecond.
///
/// Only the two syllables on either side of it change, and the boundary
/// stays between its neighbours: a syllable can shrink to nothing, never
/// turn inside out. The last syllable then ends where the line does
/// (`duration_ms`), taking up or giving back whatever the tags were off
/// by, so the tags add up to the line (unless the syllables before it
/// already run past its end). A boundary that doesn't exist leaves `text`
/// as it is.
#[expect(
    clippy::similar_names,
    reason = "`starts` and `ends` mirror each other"
)]
pub fn move_boundary(text: &str, index: usize, offset_ms: i64, duration_ms: i64) -> String {
    let syllables = parse_syllables(text);
    if index >= syllables.len().saturating_sub(1) {
        return text.to_owned();
    }
    let mut starts: Vec<i64> = syllables.iter().map(|s| s.start_ms / 10).collect();
    let mut ends: Vec<i64> = syllables.iter().map(|s| s.end_ms / 10).collect();
    let duration_cs = round_div(duration_ms, 10).max(0);
    let last = syllables.len() - 1;
    ends[last] = duration_cs.max(starts[last]);
    let (low, high) = (starts[index], ends[index + 1]);
    let target = round_div(offset_ms, 10).max(low).min(high);
    ends[index] = target;
    starts[index + 1] = target;
    let mut durations: Vec<i64> = starts.iter().zip(&ends).map(|(s, e)| e - s).collect();
    durations[last] = (duration_cs - starts[last]).max(0);
    with_durations(text, &syllables, &durations)
}

/// `text` with the karaoke tags' numbers that changed replaced, last
/// first so the earlier spans stay where they were.
fn with_durations(text: &str, syllables: &[Syllable], durations_cs: &[i64]) -> String {
    let mut text = text.to_owned();
    for (syllable, centiseconds) in syllables.iter().zip(durations_cs).rev() {
        if centiseconds * 10 != syllable.duration_ms() {
            text.replace_range(syllable.value_span.clone(), &centiseconds.to_string());
        }
    }
    text
}

/// `text` with the syllable under `offset_ms` (after the line's start)
/// split there, to the nearest centisecond, and the index of the new
/// boundary; None when no syllable runs there or a half would last
/// nothing.
///
/// The new tag, the same variant as the split one's, goes in a block of
/// its own, so the split one's block and its other tags stay with the
/// left half. A syllable of several characters is cut between the two
/// closest to where the playhead is in it, one at least on each side; one
/// of a single character (or none) keeps it, and the right half is a held
/// note with no text: `{\k60}no{\k67}`.
pub fn split_syllable(text: &str, offset_ms: i64) -> Option<(String, usize)> {
    let syllables = parse_syllables(text);
    let (index, syllable) = syllables
        .iter()
        .enumerate()
        .find(|(_, s)| s.start_ms <= offset_ms && offset_ms < s.end_ms)?;
    let duration_cs = syllable.duration_ms() / 10;
    let left_cs = round_div(offset_ms, 10) - syllable.start_ms / 10;
    if !(0 < left_cs && left_cs < duration_cs) {
        return None;
    }
    let chars = visible_chars(text, syllable.text_span.clone());
    let position = if chars.len() >= 2 {
        #[expect(
            clippy::cast_precision_loss,
            reason = "times and lengths are far below 2^52"
        )]
        let share = (offset_ms - syllable.start_ms) as f64 / syllable.duration_ms() as f64;
        #[expect(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a share of 0..=1 times a length, clamped into it"
        )]
        let cut =
            ((chars.len() as f64 * share).round_ties_even() as usize).clamp(1, chars.len() - 1);
        chars[cut].start
    } else if let Some(only) = chars.last() {
        only.end
    } else {
        syllable.text_span.start
    };
    let tag = format!("{{\\{}{}}}", syllable.tag.as_str(), duration_cs - left_cs);
    let mut text = text.to_owned();
    text.insert_str(position, &tag);
    text.replace_range(syllable.value_span.clone(), &left_cs.to_string());
    Some((text, index))
}

/// `text` with syllable `index` and the one after it made one: their
/// durations add up in the first's tag and the second's tag goes (its
/// block too, when nothing else is in it). None without both.
pub fn join_syllable(text: &str, index: usize) -> Option<String> {
    let syllables = parse_syllables(text);
    if index >= syllables.len().saturating_sub(1) {
        return None;
    }
    let (first, second) = (&syllables[index], &syllables[index + 1]);
    let Range {
        start: value_start,
        end: value_end,
    } = second.value_span;
    let tag_start = value_start - second.tag.as_str().len() - 1;
    let block_start = text[..tag_start].rfind('{')?;
    let block_end = value_end + text[value_end..].find('}')? + 1;
    let others = [
        &text[block_start + 1..tag_start],
        &text[value_end..block_end - 1],
    ]
    .concat();
    let mut text = text.to_owned();
    if others.is_empty() {
        text.replace_range(block_start..block_end, "");
    } else {
        text.replace_range(tag_start..value_end, "");
    }
    let centiseconds = (first.duration_ms() + second.duration_ms()) / 10;
    text.replace_range(first.value_span.clone(), &centiseconds.to_string());
    Some(text)
}

/// Where each character that shows is in `text[span]`: override blocks
/// left out, an escape like `\N` one character.
fn visible_chars(text: &str, span: Range<usize>) -> Vec<Range<usize>> {
    let mut chars = Vec::new();
    let mut position = span.start;
    while position < span.end {
        let rest = &text[position..span.end];
        if rest.starts_with('{') {
            position = rest
                .find('}')
                .map_or(span.end, |close| position + close + 1);
        } else if rest.starts_with('\\') && space_escape_len(rest).is_some() {
            chars.push(position..position + 2);
            position += 2;
        } else {
            let len = rest.chars().next().expect("not at the end").len_utf8();
            chars.push(position..position + len);
            position += len;
        }
    }
    chars
}

/// `text` split on its `\k`/`\kf`/`\ko` tags, as (duration in ms, text)
/// pairs; `None` without karaoke tags. Each tag's duration times the
/// syllable that follows it; other override tags sharing its block stay
/// with that syllable. The chunk before the first tag is dropped when it
/// has neither tags nor text.
pub fn split_on_karaoke_tags(text: &str) -> Option<Vec<(i64, String)>> {
    if !HAS_KARAOKE_TAG.is_match(text) {
        return None;
    }
    let mut chunks = Vec::new();
    let mut tags = String::new();
    let mut plain = String::new();
    let mut duration_ms = 0;
    let emit = |chunks: &mut Vec<(i64, String)>, tags: &str, plain: &str, duration_ms| {
        let mut chunk = String::with_capacity(tags.len() + 2 + plain.len());
        if !tags.is_empty() {
            let _ = write!(chunk, "{{{tags}}}");
        }
        chunk.push_str(plain);
        chunks.push((duration_ms, chunk));
    };
    let mut pos = 0;
    for block in BLOCK.captures_iter(text) {
        let whole = block.get(0).expect("a whole match");
        plain.push_str(&text[pos..whole.start()]);
        pos = whole.end();
        for tag in TAG.find_iter(&block[1]) {
            let Some(karaoke) = CUT_TAG.captures(tag.as_str()) else {
                tags.push_str(tag.as_str());
                continue;
            };
            emit(&mut chunks, &tags, &plain, duration_ms);
            duration_ms = karaoke[1].parse::<i64>().map_or(0, |cs| cs * 10);
            tags.clear();
            plain.clear();
        }
    }
    plain.push_str(&text[pos..]);
    emit(&mut chunks, &tags, &plain, duration_ms);
    if chunks
        .first()
        .is_some_and(|(ms, text)| *ms == 0 && text.is_empty())
    {
        chunks.remove(0);
    }
    Some(chunks)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn times(text: &str) -> Vec<(i64, i64)> {
        parse_syllables(text)
            .iter()
            .map(|s| (s.start_ms, s.end_ms))
            .collect()
    }

    const SONG: &str = r"{\k20}ど{\b1\k15}こ{\kf18}か{\K22}ら";

    #[test]
    fn no_tags_no_syllables() {
        assert!(parse_syllables(r"plain {\b1}text").is_empty());
        assert!(parse_syllables("").is_empty());
    }

    #[test]
    fn every_tag_variant_times_the_text_after_it() {
        for tag in ["k", "K", "kf", "ko"] {
            let text = format!("{{\\{tag}20}}ど{{\\{tag}15}}こ");
            let syllables = parse_syllables(&text);
            assert!(syllables.iter().all(|s| s.tag.as_str() == tag), "{tag}");
            let texts: Vec<&str> = syllables.iter().map(|s| s.text.as_str()).collect();
            assert_eq!(texts, ["ど", "こ"]);
            assert_eq!(times(&text), [(0, 200), (200, 350)]);
        }
    }

    #[test]
    fn variants_mix_in_one_line() {
        let syllables = parse_syllables(r"{\k10}a{\K20}b{\kf30}c{\ko40}d");
        let tags: Vec<&str> = syllables.iter().map(|s| s.tag.as_str()).collect();
        assert_eq!(tags, ["k", "K", "kf", "ko"]);
        assert_eq!(boundaries_ms(&syllables), [100, 300, 600]);
        assert_eq!(syllables[3].end_ms, 1000);
    }

    #[test]
    fn other_overrides_are_left_out_of_the_text() {
        let text = r"{\b1\k20\c&H0000FF&}Hel{\i1}lo{\t(0,100,\fscx120)\k30} world\Nagain";
        let texts: Vec<String> = parse_syllables(text).into_iter().map(|s| s.text).collect();
        assert_eq!(texts, ["Hello", " world again"]);
        assert_eq!(times(text), [(0, 200), (200, 500)]);
    }

    #[test]
    fn text_before_the_first_tag_is_no_syllable() {
        let texts: Vec<String> = parse_syllables(r"lead {\k20}a{\k30}b")
            .into_iter()
            .map(|s| s.text)
            .collect();
        assert_eq!(texts, ["a", "b"]);
    }

    #[test]
    fn zero_and_several_tags_in_one_block() {
        let got: Vec<(String, i64)> = parse_syllables(r"{\k0}a{\k10\k20}b")
            .into_iter()
            .map(|s| (s.text.clone(), s.duration_ms()))
            .collect();
        assert_eq!(
            got,
            [
                ("a".to_owned(), 0),
                (String::new(), 100),
                ("b".to_owned(), 200)
            ]
        );
    }

    #[test]
    fn value_span_points_at_the_number() {
        let text = r"{\b1\kf123}x";
        let syllables = parse_syllables(text);
        assert_eq!(&text[syllables[0].value_span.clone()], "123");
    }

    #[test]
    fn moves() {
        // (text, index, offset, duration, expected)
        let table = [
            // only the two syllables around the boundary change
            (
                r"{\k20}ど{\k15}こ{\k18}か{\k22}ら",
                1,
                400,
                750,
                r"{\k20}ど{\k20}こ{\k13}か{\k22}ら",
            ),
            // other tags and variants stay
            (
                r"{\b1\kf20\i1}Hel{\K20}lo{\ko60\u1}!",
                0,
                250,
                1000,
                r"{\b1\kf25\i1}Hel{\K15}lo{\ko60\u1}!",
            ),
            // centiseconds
            (r"{\k20}a{\k20}b", 0, 234, 400, r"{\k23}a{\k17}b"),
            (r"{\k20}a{\k20}b", 0, 236, 400, r"{\k24}a{\k16}b"),
            // a boundary stops at its neighbours
            (
                r"{\k20}a{\k20}b{\k30}c{\k30}d",
                1,
                -500,
                1000,
                r"{\k20}a{\k0}b{\k50}c{\k30}d",
            ),
            (
                r"{\k20}a{\k20}b{\k30}c{\k30}d",
                1,
                5000,
                1000,
                r"{\k20}a{\k50}b{\k0}c{\k30}d",
            ),
            // the last syllable takes up or gives back
            (
                r"{\k20}a{\k20}b{\k20}c",
                0,
                300,
                1000,
                r"{\k30}a{\k10}b{\k60}c",
            ),
            (
                r"{\k40}a{\k40}b{\k40}c",
                0,
                300,
                1000,
                r"{\k30}a{\k50}b{\k20}c",
            ),
            (r"{\k20}a{\k20}b", 0, 900, 600, r"{\k60}a{\k0}b"),
            (
                r"{\k50}a{\k50}b{\k50}c",
                0,
                400,
                600,
                r"{\k40}a{\k60}b{\k0}c",
            ),
            // untouched numbers keep their spelling
            (
                r"{\k05}a{\k20}b{\k20}c{\k015}d",
                1,
                300,
                600,
                r"{\k05}a{\k25}b{\k15}c{\k015}d",
            ),
        ];
        for (text, index, offset, duration, expected) in table {
            assert_eq!(
                move_boundary(text, index, offset, duration),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn a_missing_boundary_leaves_the_text() {
        let text = r"{\k20}a{\k20}b{\k20}c";
        for index in [2, 5, usize::MAX - 1] {
            assert_eq!(move_boundary(text, index, 100, 600), text);
        }
        assert_eq!(move_boundary("no tags", 0, 100, 600), "no tags");
    }

    #[test]
    fn splitting_a_syllable() {
        let table = [
            (r"{\k40}abcd", 100, (r"{\k10}a{\k30}bcd", 0)),
            (r"{\k40}abcd", 300, (r"{\k30}abc{\k10}d", 0)),
            (r"{\k40}abcd", 200, (r"{\k20}ab{\k20}cd", 0)),
            (r"{\k40}abcd", 10, (r"{\k1}a{\k39}bcd", 0)),
            (r"{\k40}abcd", 390, (r"{\k39}abc{\k1}d", 0)),
            (r"{\k40}a\Nb", 100, (r"{\k10}a{\k30}\Nb", 0)),
            (r"{\k127}の", 600, (r"{\k60}の{\k67}", 0)),
            (
                SONG,
                400,
                (r"{\k20}ど{\b1\k15}こ{\kf5}か{\kf13}{\K22}ら", 2),
            ),
            (
                r"{\k20}a{\k30}{\k10}b",
                300,
                (r"{\k20}a{\k10}{\k20}{\k10}b", 1),
            ),
            (r"{\b1\kf40}ab", 200, (r"{\b1\kf20}a{\kf20}b", 0)),
            (r"{\K40}ab", 200, (r"{\K20}a{\K20}b", 0)),
        ];
        for (text, offset, (expected, index)) in table {
            assert_eq!(
                split_syllable(text, offset),
                Some((expected.to_owned(), index)),
                "{text} {offset}"
            );
        }
    }

    #[test]
    fn no_split_off_a_syllable() {
        for (text, offset) in [
            (SONG, -10),
            (SONG, 750),
            (SONG, 200),
            (SONG, 204),
            (SONG, 346),
            ("no tags", 0),
        ] {
            assert_eq!(split_syllable(text, offset), None, "{text} {offset}");
        }
    }

    #[test]
    fn joining_syllables() {
        let table = [
            (0, r"{\k35}ど{\b1}こ{\kf18}か{\K22}ら"),
            (1, r"{\k20}ど{\b1\k33}こか{\K22}ら"),
            (2, r"{\k20}ど{\b1\k15}こ{\kf40}から"),
        ];
        for (index, expected) in table {
            assert_eq!(join_syllable(SONG, index).as_deref(), Some(expected));
        }
        assert_eq!(
            join_syllable(r"{\k60}の{\k67}", 0).as_deref(),
            Some(r"{\k127}の")
        );
        assert_eq!(join_syllable(SONG, 3), None);
    }

    #[test]
    fn split_then_join_gives_the_text_back() {
        let (split, index) = split_syllable(r"{\b1\kf40}abc", 150).expect("splits");
        assert_eq!(
            join_syllable(&split, index).as_deref(),
            Some(r"{\b1\kf40}abc")
        );
    }
}
