//! The grid's text helpers, from `bubblesub2_qt/grid.py`: override blocks
//! shown as one glyph, the runs a highlighted cell is drawn in, and the
//! spell-check underline's zigzag.
//!
//! Differences from Python: offsets are byte offsets, as the core's
//! search, spell-check and problem spans are, so [`TAG_GLYPH`] takes three
//! bytes of the shown text where Python counts one character.

use std::ops::Range;

/// What rows other than the current one show for each `{...}` override
/// block, as bubblesub1 did, so tags don't crowd out the text.
pub(crate) const TAG_GLYPH: &str = "\u{ff0a}";

/// `text` with each `{...}` block as one [`TAG_GLYPH`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompactedText {
    pub(crate) shown: String,
    /// Where each glyph starts in `shown`.
    pub(crate) glyphs: Vec<usize>,
    /// For each offset `0..=text.len()` of the original text, the offset
    /// in `shown` a span starting (`starts`) or ending (`ends`) there maps
    /// to: a span reaching into a block covers its glyph.
    starts: Vec<usize>,
    ends: Vec<usize>,
}

impl CompactedText {
    /// `spans` of the original text as spans of `shown`, into `out`.
    pub(crate) fn remap(&self, spans: &[(usize, usize)], out: &mut Vec<(usize, usize)>) {
        let last = self.starts.len() - 1;
        out.clear();
        out.extend(
            spans
                .iter()
                .map(|&(start, end)| (self.starts[start.min(last)], self.ends[end.min(last)])),
        );
    }

    pub(crate) fn is_glyph(&self, at: usize) -> bool {
        self.glyphs.binary_search(&at).is_ok()
    }
}

/// The next `{...}` block (no newline or `}` inside) at or after `from`.
fn next_block(text: &str, mut from: usize) -> Option<Range<usize>> {
    let bytes = text.as_bytes();
    while let Some(offset) = text[from..].find('{') {
        let open = from + offset;
        let close = bytes[open + 1..]
            .iter()
            .position(|&byte| byte == b'}' || byte == b'\n')
            .map(|at| open + 1 + at);
        match close {
            Some(close) if bytes[close] == b'}' => return Some(open..close + 1),
            _ => from = open + 1,
        }
    }
    None
}

/// `text` with its override blocks compacted; `None` if it has none.
pub(crate) fn compact_tags(text: &str) -> Option<CompactedText> {
    let first = next_block(text, 0)?;
    let mut shown = String::with_capacity(text.len());
    let mut glyphs = Vec::new();
    let mut starts = Vec::with_capacity(text.len() + 1);
    let mut ends = Vec::with_capacity(text.len() + 1);
    let mut cursor = 0;
    let mut block = Some(first);
    while let Some(found) = block {
        let plain = &text[cursor..found.start];
        starts.extend((0..plain.len()).map(|i| shown.len() + i));
        ends.extend((0..plain.len()).map(|i| shown.len() + i));
        shown.push_str(plain);
        // inside the block a start maps onto the glyph, an end past it
        let at = shown.len();
        starts.extend(found.clone().map(|_| at));
        ends.extend(found.clone().map(|_| at + TAG_GLYPH.len()));
        ends[found.start] = at;
        shown.push_str(TAG_GLYPH);
        glyphs.push(at);
        cursor = found.end;
        block = next_block(text, cursor);
    }
    let plain = &text[cursor..];
    starts.extend((0..=plain.len()).map(|i| shown.len() + i));
    ends.extend((0..=plain.len()).map(|i| shown.len() + i));
    shown.push_str(plain);
    Some(CompactedText {
        shown,
        glyphs,
        starts,
        ends,
    })
}

/// How a run of a cell's text is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Run {
    Plain,
    /// A [`TAG_GLYPH`], in its own colour.
    Glyph,
    /// Inside a search match.
    Match,
}

/// `text` cut into runs at its character boundaries, into `out`: matches
/// (any of `spans`) first, then the glyphs `is_glyph` names, the rest
/// plain.
pub(crate) fn runs(
    text: &str,
    spans: &[(usize, usize)],
    is_glyph: impl Fn(usize) -> bool,
    out: &mut Vec<(Range<usize>, Run)>,
) {
    out.clear();
    for (at, character) in text.char_indices() {
        let kind = if spans.iter().any(|&(start, end)| start <= at && at < end) {
            Run::Match
        } else if is_glyph(at) {
            Run::Glyph
        } else {
            Run::Plain
        };
        let end = at + character.len_utf8();
        match out.last_mut() {
            Some((range, last)) if *last == kind && kind != Run::Glyph => range.end = end,
            _ => out.push((at..end, kind)),
        }
    }
}

/// Each line of `text` with its offset in `text`.
pub(crate) fn layout_lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.split('\n').scan(0, |offset, piece| {
        let at = *offset;
        *offset += piece.len() + 1;
        Some((at, piece))
    })
}

/// The zigzag of a spell-check underline `width` long from `(x, y)`:
/// between `y` (peak) and `y + 2` (trough) every 2 points.
pub(crate) fn wavy_points(x: f32, y: f32, width: f32, out: &mut Vec<(f32, f32)>) {
    const AMPLITUDE: f32 = 2.0;
    const HALF_PERIOD: f32 = 2.0;
    out.push((x, y));
    let mut pos = HALF_PERIOD;
    let mut up = false;
    while pos <= width {
        out.push((x + pos, if up { y } else { y + AMPLITUDE }));
        pos += HALF_PERIOD;
        up = !up;
    }
    out.push((x + width, y));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_tags_turns_each_block_into_one_glyph() {
        let compacted = compact_tags(r"{\fad(0,500)}Ala {\i1}ma{\i0} kota").unwrap();
        let g = TAG_GLYPH;
        assert_eq!(compacted.shown, format!("{g}Ala {g}ma{g} kota"));
        assert_eq!(compacted.glyphs, [0, 7, 12]);
    }

    #[test]
    fn compact_tags_leaves_text_without_blocks_alone() {
        assert_eq!(compact_tags("Ala ma kota"), None);
        assert_eq!(compact_tags("a { b"), None);
        assert_eq!(compact_tags("a {b\n} c"), None);
    }

    #[test]
    fn compact_tags_remaps_spans_onto_the_shown_text() {
        let text = r"{\i1}ma{\i0} kota";
        let compacted = compact_tags(text).unwrap();
        let kota = text.find("kota").unwrap();
        let ma = text.find("ma").unwrap();
        // plain words keep their letters; a span reaching into a block
        // covers its glyph
        let mut out = Vec::new();
        compacted.remap(&[(kota, kota + 4), (ma, ma + 2), (1, 3)], &mut out);
        assert_eq!(out, [(9, 13), (3, 5), (0, 3)]);
        compacted.remap(&[(0, text.len())], &mut out);
        assert_eq!(out, [(0, compacted.shown.len())]);
    }

    #[test]
    fn runs_put_matches_over_glyphs_and_keep_each_glyph_apart() {
        let compacted = compact_tags("{a}{b}xy").unwrap();
        let mut found = Vec::new();
        runs(
            &compacted.shown,
            &[(6, 7)],
            |at| compacted.is_glyph(at),
            &mut found,
        );
        let kinds: Vec<Run> = found.iter().map(|(_, kind)| *kind).collect();
        assert_eq!(kinds, [Run::Glyph, Run::Glyph, Run::Match, Run::Plain]);
        assert_eq!(found[2].0, 6..7);
    }

    #[test]
    fn lines_know_their_offsets() {
        let lines: Vec<(usize, &str)> = layout_lines("ab\ncde\n").collect();
        assert_eq!(lines, [(0, "ab"), (3, "cde"), (7, "")]);
    }

    #[test]
    fn the_underline_zigzags_and_ends_on_the_line() {
        let mut points = Vec::new();
        wavy_points(10.0, 5.0, 5.0, &mut points);
        assert_eq!(points, [(10.0, 5.0), (12.0, 7.0), (14.0, 5.0), (15.0, 5.0)]);
    }
}
