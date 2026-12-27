//! Port of `bubblesub2/outlines.py`: text as outlines, for scripts that
//! bend letters.
//!
//! [`text_outline`] lays a line of text out the way libass does closely
//! enough for a sign (the font found by family in the fonts directory or
//! through fontconfig, sized like libass sizes it, advances and pair
//! kerning from the font) and returns its contours as polylines in
//! script pixels. Curves are flattened and long edges split, so a script
//! can move every point (a warp) and [`drawing`] turns the result into
//! an ASS drawing (`\p1`) to draw it with.
//!
//! Python reads fonts with fontTools; moosub with `skrifa`. One
//! difference: kerning pairs in GPOS extension lookups count here, as
//! they do for libass, where fontTools' walk skipped them.

use std::fmt::Write;

use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::TableProvider;
use skrifa::raw::tables::gpos::{PairPos, PositionSubtables};
use skrifa::raw::tables::kern::SubtableKind;
use skrifa::{FontRef, GlyphId, GlyphId16, MetadataProvider};

use crate::fonts::{FontBook, FontNotFoundError};

pub type Point = (f64, f64);
pub type Contour = Vec<Point>;

/// Contours of laid-out text, in script pixels from the top left of its
/// layout box (`width` by `height`).
#[derive(Debug, Clone, PartialEq)]
pub struct Outline {
    pub contours: Vec<Contour>,
    pub width: f64,
    pub height: f64,
}

/// How lines of several widths line up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

/// [`text_outline`]'s style and precision.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutlineOptions {
    pub bold: bool,
    pub italic: bool,
    /// Percent, as in a style.
    pub scale_x: f64,
    pub scale_y: f64,
    /// Extra pixels between letters.
    pub spacing: f64,
    pub align: Align,
    /// The longest segment, in pixels.
    pub step: f64,
    /// Points that stray from a straight line by less than this many
    /// pixels are dropped; 0 keeps them all.
    pub tolerance: f64,
    /// Leave contours too small to spare a point as they are.
    pub keep_specks: bool,
}

impl Default for OutlineOptions {
    fn default() -> Self {
        Self {
            bold: false,
            italic: false,
            scale_x: 100.0,
            scale_y: 100.0,
            spacing: 0.0,
            align: Align::Left,
            step: 1.0,
            tolerance: 0.0,
            keep_specks: true,
        }
    }
}

fn dist(a: Point, b: Point) -> f64 {
    (b.0 - a.0).hypot(b.1 - a.1)
}

/// The most points one `text_outline` call makes, however small its
/// `step`: a step of 0 would else ask for as many as `usize` holds. Past
/// it, segments are no longer split (a curve keeps its `least` points).
pub const MAX_POINTS: usize = 4_000_000;

/// How many pieces a segment of `length` splits into at `step`, at
/// least `least`, and at most what is left of `room`.
fn count_for(length: f64, step: f64, least: usize, room: usize) -> usize {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a small positive segment count"
    )]
    let count = (length / step).ceil() as usize;
    count.min(room).max(least)
}

#[expect(clippy::cast_precision_loss, reason = "segment counts are small")]
fn fraction(i: usize, count: usize) -> f64 {
    i as f64 / count as f64
}

/// Collects contours as polylines: curves flattened, edges split so no
/// segment is longer than `step` (in font units).
struct FlatPen {
    step: f64,
    /// How many more points may be made ([`MAX_POINTS`]).
    room: usize,
    contours: Vec<Contour>,
    current: Contour,
}

impl FlatPen {
    fn last(&self) -> Point {
        self.current.last().copied().unwrap_or_default()
    }
}

impl OutlinePen for FlatPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.current = vec![(f64::from(x), f64::from(y))];
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let (start, end) = (self.last(), (f64::from(x), f64::from(y)));
        let count = count_for(dist(start, end), self.step, 1, self.room);
        self.room = self.room.saturating_sub(count);
        for i in 1..=count {
            let t = fraction(i, count);
            self.current.push((
                start.0 + (end.0 - start.0) * t,
                start.1 + (end.1 - start.1) * t,
            ));
        }
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let p0 = self.last();
        let (p1, p2) = ((f64::from(x1), f64::from(y1)), (f64::from(x), f64::from(y)));
        let count = count_for(dist(p0, p1) + dist(p1, p2), self.step, 2, self.room);
        self.room = self.room.saturating_sub(count);
        for i in 1..=count {
            let t = fraction(i, count);
            let u = 1.0 - t;
            self.current.push((
                u * u * p0.0 + 2.0 * u * t * p1.0 + t * t * p2.0,
                u * u * p0.1 + 2.0 * u * t * p1.1 + t * t * p2.1,
            ));
        }
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let p0 = self.last();
        let p1 = (f64::from(x1), f64::from(y1));
        let p2 = (f64::from(x2), f64::from(y2));
        let p3 = (f64::from(x), f64::from(y));
        let count = count_for(
            dist(p0, p1) + dist(p1, p2) + dist(p2, p3),
            self.step,
            2,
            self.room,
        );
        self.room = self.room.saturating_sub(count);
        for i in 1..=count {
            let t = fraction(i, count);
            let u = 1.0 - t;
            let weights = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
            let at = |pick: fn(Point) -> f64| {
                weights
                    .iter()
                    .zip([p0, p1, p2, p3])
                    .map(|(weight, point)| weight * pick(point))
                    .sum()
            };
            self.current.push((at(|p| p.0), at(|p| p.1)));
        }
    }

    fn close(&mut self) {
        let current = std::mem::take(&mut self.current);
        if current.len() > 2 {
            self.contours.push(current);
        }
    }
}

/// The pair adjustment between `left` and `right`, in font units: the
/// `kern` table's (the last subtable naming the pair), else the first
/// non-zero GPOS pair adjustment.
fn kerning(face: &FontRef<'_>, left: GlyphId, right: GlyphId) -> f64 {
    let from_kern = face.kern().ok().and_then(|kern| {
        kern.subtables()
            .filter_map(Result::ok)
            .filter_map(|subtable| match subtable.kind() {
                Ok(SubtableKind::Format0(pairs)) => pairs.kerning(left, right),
                _ => None,
            })
            .last()
    });
    match from_kern {
        Some(value) => f64::from(value),
        None => gpos_kerning(face, left, right).map_or(0.0, f64::from),
    }
}

fn gpos_kerning(face: &FontRef<'_>, left: GlyphId, right: GlyphId) -> Option<i16> {
    let lookups = face.gpos().ok()?.lookup_list().ok()?;
    let second = GlyphId16::try_from(right).ok()?;
    for lookup in lookups.lookups().iter().filter_map(Result::ok) {
        let Ok(PositionSubtables::Pair(subtables)) = lookup.subtables() else {
            continue;
        };
        for pair in subtables.iter().filter_map(Result::ok) {
            let value = match &pair {
                PairPos::Format1(pairs) => pairs
                    .coverage()
                    .ok()
                    .and_then(|coverage| coverage.get(left))
                    .and_then(|index| pairs.pair_sets().get(usize::try_from(index).ok()?).ok())
                    .and_then(|set| set.find_pair_value_record(second))
                    .and_then(|record| record.value_record1().x_advance()),
                PairPos::Format2(classes) => classes
                    .coverage()
                    .ok()
                    .and_then(|coverage| coverage.get(left))
                    .and_then(|_| {
                        let first = u16::try_from(classes.class_def1().ok()?.get(left)).ok()?;
                        let second = u16::try_from(classes.class_def2().ok()?.get(right)).ok()?;
                        classes.value_record_refs(first, second)
                    })
                    .and_then(|[record, _]| record.x_advance()),
                _ => None,
            };
            if let Some(value) = value
                && value != 0
            {
                return Some(value);
            }
        }
    }
    None
}

/// The units-to-pixels divisor, ascender and descender libass sizes and
/// lays the font out with: the OS/2 table's Windows metrics where there
/// are any, as `VSFilter` did.
fn metrics(face: &FontRef<'_>) -> (f64, f64, f64) {
    let windows = face
        .os2()
        .ok()
        .map(|os2| (os2.us_win_ascent(), os2.us_win_descent()))
        .filter(|&metrics| metrics != (0, 0));
    let (ascender, descender) = match (windows, face.hhea()) {
        (Some((ascent, descent)), _) => (f64::from(ascent), -f64::from(descent)),
        (None, Ok(hhea)) => (
            f64::from(hhea.ascender().to_i16()),
            f64::from(hhea.descender().to_i16()),
        ),
        (None, Err(_)) => (800.0, -200.0),
    };
    let units = ascender - descender;
    let units = if units == 0.0 {
        face.head()
            .map_or(1000.0, |head| f64::from(head.units_per_em()))
    } else {
        units
    };
    (units, ascender, descender)
}

/// A contour no bigger than this many tolerances across (a brush font's
/// specks) keeps every point: simplifying would flatten or drop it.
const KEEP_DETAIL: f64 = 20.0;

fn extent(contour: &[Point]) -> f64 {
    if contour.is_empty() {
        return 0.0;
    }
    let fold = |pick: fn(&Point) -> f64| {
        contour
            .iter()
            .map(pick)
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                (lo.min(v), hi.max(v))
            })
    };
    let (x0, x1) = fold(|p| p.0);
    let (y0, y1) = fold(|p| p.1);
    (x1 - x0).hypot(y1 - y0)
}

/// `text` (`\N` breaking lines, `\h` hard spaces, no override tags) in
/// `family` at `size`, as contours in script pixels from the top left of
/// its layout box; no segment is longer than about `options.step`.
///
/// With a tolerance, points that stray from a straight line by less are
/// dropped ([`simplified`]) before long segments are split again: a
/// traced brush font's thousands of tiny wobbles go, the shape and the
/// step stay. Contours too small to spare a point (specks) are left as
/// they are, unless not `keep_specks` (the outline is only shown
/// blurred, say).
pub fn text_outline(
    fonts: &mut FontBook,
    text: &str,
    family: &str,
    size: f64,
    options: &OutlineOptions,
) -> Result<Outline, FontNotFoundError> {
    let face = fonts.find(family, options.bold, options.italic)?.face();
    let (units, ascender, descender) = metrics(&face);
    let scale = size / units;
    let (sx, sy) = (
        scale * options.scale_x / 100.0,
        scale * options.scale_y / 100.0,
    );
    let line_height = (ascender - descender) * sy;
    let charmap = face.charmap();
    let advances = face.glyph_metrics(Size::unscaled(), LocationRef::default());
    let glyphs = face.outline_glyphs();
    let fallback = charmap.map(' ').unwrap_or(GlyphId::NOTDEF);
    let step = options.step;
    let mut room = MAX_POINTS;

    let mut lines: Vec<(Vec<Contour>, f64)> = Vec::new();
    for line_text in text.split("\\N") {
        let mut contours = Vec::new();
        let mut x = 0.0;
        let mut previous = None;
        let line_text = line_text.replace("\\h", " ");
        for char in line_text.chars() {
            let glyph = charmap.map(char).unwrap_or(fallback);
            if let Some(previous) = previous {
                x += kerning(&face, previous, glyph) * sx;
            }
            let mut pen = FlatPen {
                step: step / sx.max(sy).max(1e-9),
                room,
                contours: Vec::new(),
                current: Vec::new(),
            };
            if let Some(outline) = glyphs.get(glyph) {
                let unscaled = DrawSettings::unhinted(Size::unscaled(), LocationRef::default());
                // a glyph that won't draw is left blank, as libass leaves it
                let _ = outline.draw(unscaled, &mut pen);
            }
            room = pen.room;
            for contour in pen.contours {
                let mut placed: Contour = contour
                    .iter()
                    .map(|&(px, py)| (x + px * sx, -py * sy))
                    .collect();
                if options.tolerance > 0.0
                    && (!options.keep_specks || extent(&placed) > KEEP_DETAIL * options.tolerance)
                {
                    placed = subdivided(&simplified(&placed, options.tolerance), step, &mut room);
                }
                contours.push(placed);
            }
            x += f64::from(advances.advance_width(glyph).unwrap_or(0.0)) * sx + options.spacing;
            previous = Some(glyph);
        }
        let width = if line_text.is_empty() {
            0.0
        } else {
            x - options.spacing
        };
        lines.push((contours, width));
    }

    let width = lines.iter().map(|&(_, width)| width).fold(0.0, f64::max);
    let mut result = Vec::new();
    let mut baseline = ascender * sy;
    for (contours, line_width) in &lines {
        let dx = match options.align {
            Align::Left => 0.0,
            Align::Center => (width - line_width) / 2.0,
            Align::Right => width - line_width,
        };
        result.extend(contours.iter().map(|contour| {
            contour
                .iter()
                .map(|&(px, py)| (px + dx, py + baseline))
                .collect()
        }));
        baseline += line_height;
    }
    #[expect(clippy::cast_precision_loss, reason = "a handful of lines")]
    let height = line_height * lines.len() as f64;
    Ok(Outline {
        contours: result,
        width,
        height,
    })
}

/// A closed polyline without the points that stray less than `tolerance`
/// from the line through the points kept around them (Ramer-Douglas-
/// Peucker).
pub fn simplified(contour: &[Point], tolerance: f64) -> Contour {
    if contour.len() < 4 || tolerance <= 0.0 {
        return contour.to_vec();
    }
    // split the loop at its first point and the point farthest from it
    let mut far = 0;
    for (i, &point) in contour.iter().enumerate() {
        if dist(contour[0], point) > dist(contour[0], contour[far]) {
            far = i;
        }
    }
    let mut second_half = contour[far..].to_vec();
    second_half.push(contour[0]);
    let mut first = rdp(&contour[..=far], tolerance);
    let second = rdp(&second_half, tolerance);
    first.pop();
    first.extend_from_slice(&second[..second.len() - 1]);
    first
}

fn rdp(points: &[Point], tolerance: f64) -> Contour {
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    let mut stack = vec![(0, points.len() - 1)];
    while let Some((start, end)) = stack.pop() {
        let ((ax, ay), (bx, by)) = (points[start], points[end]);
        let (dx, dy) = (bx - ax, by - ay);
        let length = dx.hypot(dy);
        let (mut worst, mut worst_at) = (-1.0, None);
        for (i, &(px, py)) in points.iter().enumerate().take(end).skip(start + 1) {
            let distance = if length > 0.0 {
                (dx * (ay - py) - dy * (ax - px)).abs() / length
            } else {
                (px - ax).hypot(py - ay)
            };
            if distance > worst {
                (worst, worst_at) = (distance, Some(i));
            }
        }
        if let Some(at) = worst_at
            && worst > tolerance
        {
            keep[at] = true;
            stack.push((start, at));
            stack.push((at, end));
        }
    }
    points
        .iter()
        .zip(keep)
        .filter_map(|(&point, kept)| kept.then_some(point))
        .collect()
}

/// A closed polyline with every segment longer than `step` split evenly,
/// so it can still be bent along its length.
fn subdivided(contour: &[Point], step: f64, room: &mut usize) -> Contour {
    let mut out = Vec::new();
    for (i, &start) in contour.iter().enumerate() {
        let end = contour[(i + 1) % contour.len()];
        let count = if step > 0.0 {
            count_for(dist(start, end), step, 1, *room)
        } else {
            1
        };
        *room = room.saturating_sub(count);
        // `* k / count`, not `* (k / count)`: Python rounds this way, and
        // only then does a spike's way back land on its way out's points
        #[expect(clippy::cast_precision_loss, reason = "segment counts are small")]
        let (whole, part) = (count as f64, |k: usize| k as f64);
        out.extend((0..count).map(|k| {
            (
                start.0 + (end.0 - start.0) * part(k) / whole,
                start.1 + (end.1 - start.1) * part(k) / whole,
            )
        }));
    }
    out
}

/// ASS drawing commands (for `\p1`) of closed polylines, `precision`
/// decimals a coordinate.
pub fn drawing<'a>(contours: impl IntoIterator<Item = &'a [Point]>, precision: usize) -> String {
    let mut out = String::new();
    for contour in contours {
        if contour.len() < 3 {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        for (i, (x, y)) in contour.iter().enumerate() {
            let command = match i {
                0 => "m ",
                1 => " l ",
                _ => " ",
            };
            let _ = write!(out, "{command}{x:.precision$} {y:.precision$}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawing_closes_polylines() {
        let contours: [&[Point]; 2] = [&[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)], &[(5.0, 5.0)]];
        assert_eq!(drawing(contours, 2), "m 0.00 0.00 l 1.00 0.00 1.00 1.00");
    }

    #[test]
    fn simplified_drops_wobbles_and_keeps_corners() {
        let wobbly = [
            (0.0, 0.0),
            (5.0, 0.03),
            (10.0, 0.0),
            (10.0, 10.0),
            (5.0, 9.97),
            (0.0, 10.0),
        ];
        assert_eq!(
            simplified(&wobbly, 0.05),
            [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)]
        );
        assert_eq!(simplified(&wobbly, 0.01), wobbly);
    }

    #[test]
    fn subdividing_splits_long_segments_evenly() {
        let square = [(0.0, 0.0), (2.0, 0.0), (2.0, 2.0), (0.0, 2.0)];
        let split = subdivided(&square, 1.0, &mut 1000);
        assert_eq!(split.len(), 8);
        assert_eq!(split[1], (1.0, 0.0));
    }

    #[test]
    fn a_spike_comes_back_over_the_points_it_went_out_on() {
        // a brush font's sliver, simplified to two points; Python's split
        // lands on the same points both ways, and a point between two
        // equal neighbours has no normal for a warp to push it along
        let spike = [
            (136.585_858_585_858_6, 27.898_989_898_989_903),
            (135.050_505_050_505_05, 32.141_414_141_414_145),
        ];
        let split = subdivided(&spike, 2.0, &mut 1000);
        assert_eq!(split.len(), 6);
        assert_eq!(split[1], split[5]);
        assert_eq!(split[1].1, 29.313_131_313_131_32);
    }

    #[test]
    fn counts_are_capped_by_the_room_left() {
        assert_eq!(count_for(10.0, 1.0, 1, 100), 10);
        assert_eq!(count_for(10.0, 0.0, 1, 50), 50);
        assert_eq!(count_for(10.0, f64::NAN, 2, 50), 2);
        assert_eq!(count_for(1e300, 1e-300, 2, 0), 2);
        let mut room = 5;
        let split = subdivided(&[(0.0, 0.0), (1e9, 0.0), (1e9, 1e9)], 1.0, &mut room);
        assert!(split.len() <= 7);
    }
}
