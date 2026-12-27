//! `moosub.text_outline` and `moosub.Outline`: text as outlines for the
//! scripts that bend letters (port of `bubblesub2.scripting`'s
//! `text_outline` and `drawing`, plus the warp the Mako scripts loop
//! over in Python).
//!
//! An outline lives in Rust as one flat run of points and is never
//! copied into Lua tables unless a script asks (`outline:contours()`):
//! moving every point ([`Outline::warped`]) and writing the `\p1`
//! drawing ([`Outline::drawing`]) are whole-outline calls, because one
//! call per point from Lua would cost more than the work.

use std::cell::{OnceCell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use mlua::{Lua, Result, Table, UserData, UserDataFields, UserDataMethods, Value};
use moosub_render::fonts::FontBook;
use moosub_render::outlines::{self, Align, OutlineOptions, Point};

use crate::api::{Class, Group, Scope, lua_api, lua_fields};

/// The fonts `moosub.text_outline` finds families in: the `fonts_dir`
/// setting's directory, then the installed ones. Cloning shares the
/// fonts already found, so every runner handed the same `Fonts` reads
/// each font once, as Python's `find_font` cache does.
#[derive(Debug, Clone)]
pub struct Fonts(Arc<Mutex<FontBook>>);

impl Fonts {
    /// Fonts from `dir` (the resolved `fonts_dir` setting) and the
    /// system's.
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self(Arc::new(Mutex::new(FontBook::new(dir))))
    }

    /// Fonts from a book of the caller's, such as one with a stand-in
    /// matcher.
    pub fn from_book(book: FontBook) -> Self {
        Self(Arc::new(Mutex::new(book)))
    }

    /// Makes these the fonts `lua`'s scripts lay text out with.
    pub(crate) fn install(&self, lua: &Lua) {
        lua.set_app_data(self.clone());
    }

    /// The fonts installed in `lua`; the system's alone when none were.
    fn of(lua: &Lua) -> Self {
        if let Some(fonts) = lua.app_data_ref::<Self>() {
            return fonts.clone();
        }
        let fonts = Self::new(None);
        fonts.install(lua);
        fonts
    }
}

/// Text as contours of points in script pixels: immutable, every method
/// making a new one.
#[derive(Debug, Clone)]
pub(crate) struct Outline {
    points: Vec<Point>,
    /// Where each contour ends in `points` (exclusive).
    ends: Vec<usize>,
    width: f64,
    height: f64,
    /// Each point's outward unit normal, found the first time a warp
    /// asks.
    normals: OnceCell<Vec<Point>>,
    /// Each point's `(sin, cos)` of a wave's angle without its time
    /// terms, by [`AngleKey`]: a warp redone frame after frame then only
    /// turns them by `w*t + phase` instead of calling `sin` again.
    angles: RefCell<Vec<(AngleKey, Rc<[Point]>)>>,
}

/// What a wave's per-point angle `kx*X + ky*Y` depends on, as bits.
type AngleKey = [u64; 5];

/// The most angle tables an outline keeps; a script cycling through
/// more fields than this just computes the rest afresh.
const MOST_ANGLES: usize = 8;

impl Outline {
    fn new(points: Vec<Point>, ends: Vec<usize>, width: f64, height: f64) -> Self {
        Self {
            points,
            ends,
            width,
            height,
            normals: OnceCell::new(),
            angles: RefCell::default(),
        }
    }

    fn from_contours(contours: Vec<Vec<Point>>, width: f64, height: f64) -> Self {
        let mut points = Vec::with_capacity(contours.iter().map(Vec::len).sum());
        let mut ends = Vec::with_capacity(contours.len());
        for contour in contours {
            points.extend(contour);
            ends.push(points.len());
        }
        Self::new(points, ends, width, height)
    }

    /// The same contours with every point moved by `f`.
    fn mapped(&self, width: f64, height: f64, f: impl Fn(Point) -> Point) -> Self {
        let points = self.points.iter().map(|&p| f(p)).collect();
        Self::new(points, self.ends.clone(), width, height)
    }

    pub(crate) fn contours(&self) -> impl Iterator<Item = &[Point]> {
        let starts = std::iter::once(0).chain(self.ends.iter().copied());
        starts
            .zip(&self.ends)
            .map(|(start, &end)| &self.points[start..end])
    }

    /// The smallest box around the points: left, top, right, bottom;
    /// all 0 without points.
    fn bounds(&self) -> (f64, f64, f64, f64) {
        if self.points.is_empty() {
            return (0.0, 0.0, 0.0, 0.0);
        }
        self.points.iter().fold(
            (
                f64::INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NEG_INFINITY,
            ),
            |(left, top, right, bottom), &(x, y)| {
                (left.min(x), top.min(y), right.max(x), bottom.max(y))
            },
        )
    }

    /// The mean of the points; 0, 0 without points.
    fn centroid(&self) -> Point {
        let (sx, sy) = self
            .points
            .iter()
            .fold((0.0, 0.0), |(sx, sy), &(x, y)| (sx + x, sy + y));
        #[expect(clippy::cast_precision_loss, reason = "far fewer than 2^52 points")]
        let count = self.points.len().max(1) as f64;
        (sx / count, sy / count)
    }

    /// Each point's unit normal, pointing out of the fill (into holes),
    /// as the Mako scripts' `_normals`: the direction is the biggest
    /// contour's winding.
    fn normals(&self) -> &[Point] {
        self.normals.get_or_init(|| {
            let area = |contour: &[Point]| {
                let next = contour.iter().cycle().skip(1);
                contour
                    .iter()
                    .zip(next)
                    .map(|(&(x0, y0), &(x1, y1))| x0 * y1 - x1 * y0)
                    .sum::<f64>()
            };
            let biggest = self
                .contours()
                .map(area)
                .fold(None, |best: Option<f64>, a| match best {
                    Some(b) if b.abs() >= a.abs() => Some(b),
                    _ => Some(a),
                });
            let sign = if biggest.is_none_or(|a| a > 0.0) {
                1.0
            } else {
                -1.0
            };
            let mut normals = Vec::with_capacity(self.points.len());
            for contour in self.contours() {
                let n = contour.len();
                for i in 0..n {
                    let (xa, ya) = contour[(i + n - 1) % n];
                    let (xb, yb) = contour[(i + 1) % n];
                    let (tx, ty) = (xb - xa, yb - ya);
                    let length = match tx.hypot(ty) {
                        0.0 => 1.0,
                        length => length,
                    };
                    normals.push((sign * ty / length, -sign * tx / length));
                }
            }
            normals
        })
    }

    /// Each point's `(sin, cos)` of `kx*X + ky*Y`, X and Y read as
    /// `warp`'s frame says.
    fn angles(&self, warp: &Warp, kx: f64, ky: f64) -> Rc<[Point]> {
        let (ax, ay) = if warp.absolute {
            warp.offset
        } else {
            (-warp.origin.0, -warp.origin.1)
        };
        let key = [
            kx.to_bits(),
            ky.to_bits(),
            ax.to_bits(),
            ay.to_bits(),
            u64::from(warp.absolute),
        ];
        let mut cache = self.angles.borrow_mut();
        if let Some((_, angles)) = cache.iter().find(|(known, _)| *known == key) {
            return Rc::clone(angles);
        }
        let angles: Rc<[Point]> = self
            .points
            .iter()
            .map(|&(x, y)| (kx * (ax + x) + ky * (ay + y)).sin_cos())
            .collect();
        if cache.len() == MOST_ANGLES {
            cache.remove(0);
        }
        cache.push((key, Rc::clone(&angles)));
        angles
    }

    fn warped(&self, warp: &Warp, t: f64) -> Self {
        let normals = (warp.normal != 0.0).then(|| self.normals());
        let (ox, oy) = warp.origin;
        let (sx, sy) = warp.stretch;
        let (px, py) = warp.push;
        let mut points: Vec<Point> = self
            .points
            .iter()
            .map(|&(x, y)| (x + sx * (x - ox) + px, y + sy * (y - oy) + py))
            .collect();
        if let Some(normals) = normals {
            for (point, (nx, ny)) in points.iter_mut().zip(normals) {
                point.0 += warp.normal * nx;
                point.1 += warp.normal * ny;
            }
        }
        for wave in &warp.waves {
            if wave.amp == 0.0 {
                continue;
            }
            // sin(a + c) = sin a cos c + cos a sin c, a from the table
            let (sin_c, cos_c) = (wave.w * t + wave.phase).sin_cos();
            let (amp_cos, amp_sin) = (wave.amp * cos_c, wave.amp * sin_c);
            let angles = self.angles(warp, wave.kx, wave.ky);
            for (point, &(sin_a, cos_a)) in points.iter_mut().zip(angles.iter()) {
                let moved = sin_a * amp_cos + cos_a * amp_sin;
                if wave.y {
                    point.1 += moved;
                } else {
                    point.0 += moved;
                }
            }
        }
        Self::new(points, self.ends.clone(), self.width, self.height)
    }

    /// ASS drawing commands (`\p1`) of the contours moved by `dx`, `dy`,
    /// `precision` decimals a coordinate, as Python's `drawing`: a
    /// contour of fewer than 3 points is left out.
    fn drawing(&self, dx: f64, dy: f64, precision: usize) -> String {
        // "123.45 " is 7 bytes a coordinate at precision 2, a few more with
        // a sign or a fourth digit
        let mut out = Vec::with_capacity(self.points.len() * (2 * precision + 12));
        for contour in self.contours().filter(|contour| contour.len() >= 3) {
            if !out.is_empty() {
                out.push(b' ');
            }
            for (i, &(x, y)) in contour.iter().enumerate() {
                out.extend_from_slice(match i {
                    0 => b"m ".as_slice(),
                    1 => b" l ",
                    _ => b" ",
                });
                push_fixed(&mut out, x + dx, precision);
                out.push(b' ');
                push_fixed(&mut out, y + dy, precision);
            }
        }
        // push_fixed writes ASCII alone
        String::from_utf8(out).unwrap_or_default()
    }
}

/// Powers of ten [`push_fixed`] scales by, one a decimal.
const SCALES: [f64; 7] = [1.0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6];

/// `value` with `precision` decimals, as `format!("{value:.precision$}")`
/// and Python's `f"{value:.{precision}f}"` write it, about five times as
/// fast: scaled to an integer and written digit by digit. A value whose
/// scaled form lies within a hair of a half (where the scaling's
/// rounding could pick the other neighbour) goes the exact, slow way.
fn push_fixed(out: &mut Vec<u8>, value: f64, precision: usize) {
    if let Some(&scale) = SCALES.get(precision) {
        // casts, not fract and round: those are libm calls on x86-64
        let scaled = (value * scale).abs();
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "used only under 1e9, where it fits"
        )]
        let whole = scaled as u64;
        #[expect(clippy::cast_precision_loss, reason = "exact under 1e9")]
        let fraction = scaled - whole as f64;
        if scaled < 1e9 && (fraction - 0.5).abs() > 1e-6 {
            let digits = whole + u64::from(fraction > 0.5);
            // right to left: the decimals, the point, the whole part
            let mut buffer = [0u8; 24];
            let mut at = buffer.len();
            let mut rest = digits;
            for _ in 0..precision {
                at -= 1;
                let digit = (rest % 10) as u8;
                buffer[at] = b'0' + digit;
                rest /= 10;
            }
            if precision > 0 {
                at -= 1;
                buffer[at] = b'.';
            }
            loop {
                at -= 1;
                let digit = (rest % 10) as u8;
                buffer[at] = b'0' + digit;
                rest /= 10;
                if rest == 0 {
                    break;
                }
            }
            if value.is_sign_negative() {
                at -= 1;
                buffer[at] = b'-';
            }
            out.extend_from_slice(&buffer[at..]);
            return;
        }
    }
    out.extend_from_slice(format!("{value:.precision$}").as_bytes());
}

/// One `waves` entry of a [`Warp`]: `amp * sin(kx*X + ky*Y + w*t + phase)`
/// added to x or y.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Wave {
    y: bool,
    amp: f64,
    kx: f64,
    ky: f64,
    w: f64,
    phase: f64,
}

/// A displacement field (`outline:warped(field, t)`), in the order its
/// terms add up for a point p: `r = p - origin`, then
/// `p + stretch * r + push + normal * n̂`, then each wave, reading
/// `X, Y = r` or, in the absolute frame, `offset + p`.
#[derive(Debug, Clone, PartialEq)]
struct Warp {
    origin: Point,
    stretch: Point,
    push: Point,
    normal: f64,
    absolute: bool,
    offset: Point,
    waves: Vec<Wave>,
}

/// A table's entries, refusing any key not in `known` so a typo fails
/// loudly instead of being ignored.
fn check_keys(table: &Table, what: &str, known: &[&str]) -> Result<()> {
    for pair in table.pairs::<Value, Value>() {
        let (key, _) = pair?;
        let name = match &key {
            Value::String(name) => name.to_str()?.to_owned(),
            other => format!("{other:?}"),
        };
        if !known.contains(&name.as_str()) {
            return Err(mlua::Error::runtime(format!(
                "{what}: unknown key {name:?} (known: {})",
                known.join(", ")
            )));
        }
    }
    Ok(())
}

/// A `{x, y}` pair from `table[key]`, or `default`.
fn pair(table: &Table, key: &str, default: Point) -> Result<Point> {
    match table.get::<Option<Table>>(key)? {
        None => Ok(default),
        Some(pair) => Ok((pair.get(1)?, pair.get(2)?)),
    }
}

impl Warp {
    fn from_lua(field: &Table) -> Result<Self> {
        check_keys(
            field,
            "warp field",
            &[
                "origin", "stretch", "push", "normal", "frame", "offset", "waves",
            ],
        )?;
        let absolute = match field.get::<Option<mlua::String>>("frame")? {
            None => false,
            Some(frame) => match &*frame.to_str()? {
                "relative" => false,
                "absolute" => true,
                other => {
                    return Err(mlua::Error::runtime(format!(
                        "warp field: frame is \"absolute\" or \"relative\", not {other:?}"
                    )));
                }
            },
        };
        let mut waves = Vec::new();
        if let Some(list) = field.get::<Option<Table>>("waves")? {
            for wave in list.sequence_values::<Table>() {
                let wave = wave?;
                check_keys(&wave, "wave", &["axis", "amp", "kx", "ky", "w", "phase"])?;
                let y = match &*wave.get::<mlua::String>("axis")?.to_str()? {
                    "x" => false,
                    "y" => true,
                    other => {
                        return Err(mlua::Error::runtime(format!(
                            "wave: axis is \"x\" or \"y\", not {other:?}"
                        )));
                    }
                };
                let number =
                    |key: &str| -> Result<f64> { Ok(wave.get::<Option<f64>>(key)?.unwrap_or(0.0)) };
                waves.push(Wave {
                    y,
                    amp: number("amp")?,
                    kx: number("kx")?,
                    ky: number("ky")?,
                    w: number("w")?,
                    phase: number("phase")?,
                });
            }
        }
        Ok(Self {
            origin: pair(field, "origin", (0.0, 0.0))?,
            stretch: pair(field, "stretch", (0.0, 0.0))?,
            push: pair(field, "push", (0.0, 0.0))?,
            normal: field.get::<Option<f64>>("normal")?.unwrap_or(0.0),
            absolute,
            offset: pair(field, "offset", (0.0, 0.0))?,
            waves,
        })
    }
}

/// `text_outline`'s options from Lua.
fn options(opts: Option<&Table>) -> Result<OutlineOptions> {
    let mut options = OutlineOptions::default();
    let Some(opts) = opts else {
        return Ok(options);
    };
    check_keys(
        opts,
        "text_outline options",
        &[
            "bold",
            "italic",
            "scale_x",
            "scale_y",
            "spacing",
            "align",
            "step",
            "tolerance",
            "keep_specks",
        ],
    )?;
    let flag = |key: &str, default: bool| -> Result<bool> {
        Ok(opts.get::<Option<bool>>(key)?.unwrap_or(default))
    };
    let number = |key: &str, default: f64| -> Result<f64> {
        Ok(opts.get::<Option<f64>>(key)?.unwrap_or(default))
    };
    options.bold = flag("bold", options.bold)?;
    options.italic = flag("italic", options.italic)?;
    options.keep_specks = flag("keep_specks", options.keep_specks)?;
    options.scale_x = number("scale_x", options.scale_x)?;
    options.scale_y = number("scale_y", options.scale_y)?;
    options.spacing = number("spacing", options.spacing)?;
    options.step = number("step", options.step)?;
    if !(options.step.is_finite() && options.step > 0.0) {
        return Err(mlua::Error::runtime(format!(
            "text_outline: step is a number above 0, not {}",
            options.step
        )));
    }
    options.tolerance = number("tolerance", options.tolerance)?;
    if let Some(align) = opts.get::<Option<mlua::String>>("align")? {
        options.align = match &*align.to_str()? {
            "left" => Align::Left,
            "center" => Align::Center,
            "right" => Align::Right,
            other => {
                return Err(mlua::Error::runtime(format!(
                    "text_outline: align is \"left\", \"center\" or \"right\", not {other:?}"
                )));
            }
        };
    }
    Ok(options)
}

/// `{x1, y1, x2, y2, ...}` as points.
fn points_of(flat: &Table) -> Result<Vec<Point>> {
    let len = flat.raw_len();
    if !len.is_multiple_of(2) {
        return Err(mlua::Error::runtime(format!(
            "a contour is x, y pairs: {len} numbers"
        )));
    }
    (1..=len / 2)
        .map(|i| Ok((flat.raw_get(2 * i - 1)?, flat.raw_get(2 * i)?)))
        .collect()
}

impl UserData for Outline {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("width", |_, this| Ok(this.width));
        fields.add_field_method_get("height", |_, this| Ok(this.height));
        fields.add_field_method_get("count", |_, this| Ok(this.points.len()));
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("bounds", |_, this, ()| Ok(this.bounds()));
        methods.add_method("centroid", |_, this, ()| Ok(this.centroid()));
        methods.add_method("scaled", |_, this, (sx, sy): (f64, Option<f64>)| {
            let sy = sy.unwrap_or(sx);
            Ok(this.mapped(this.width * sx, this.height * sy, |(x, y)| (x * sx, y * sy)))
        });
        methods.add_method("translated", |_, this, (dx, dy): (f64, f64)| {
            Ok(this.mapped(this.width, this.height, |(x, y)| (x + dx, y + dy)))
        });
        methods.add_method("contours", |lua, this, ()| {
            let list = lua.create_table_with_capacity(this.ends.len(), 0)?;
            for contour in this.contours() {
                let flat = lua.create_table_with_capacity(2 * contour.len(), 0)?;
                for (i, &(x, y)) in contour.iter().enumerate() {
                    flat.raw_set(2 * i + 1, x)?;
                    flat.raw_set(2 * i + 2, y)?;
                }
                list.raw_push(flat)?;
            }
            Ok(list)
        });
        methods.add_method("drawing", |_, this, opts: Option<Table>| {
            let Some(opts) = opts else {
                return Ok(this.drawing(0.0, 0.0, 2));
            };
            check_keys(&opts, "drawing options", &["dx", "dy", "precision"])?;
            let dx = opts.get::<Option<f64>>("dx")?.unwrap_or(0.0);
            let dy = opts.get::<Option<f64>>("dy")?.unwrap_or(0.0);
            let precision = opts.get::<Option<usize>>("precision")?.unwrap_or(2);
            if precision > 17 {
                return Err(mlua::Error::runtime(format!(
                    "drawing: precision {precision} is past what a number holds (17)"
                )));
            }
            Ok(this.drawing(dx, dy, precision))
        });
        methods.add_method("warped", |_, this, (field, t): (Table, Option<f64>)| {
            Ok(this.warped(&Warp::from_lua(&field)?, t.unwrap_or(0.0)))
        });
    }
}

/// `moosub.text_outline`.
fn text_outline(
    lua: &Lua,
    (text, family, size, opts): (String, String, f64, Option<Table>),
) -> Result<Outline> {
    let options = options(opts.as_ref())?;
    if !(size.is_finite() && size > 0.0) {
        return Err(mlua::Error::runtime(format!(
            "text_outline: size is a number above 0, not {size}"
        )));
    }
    let text = text.replace('\n', "\\N");
    let fonts = Fonts::of(lua);
    let mut book = fonts.0.lock().unwrap_or_else(PoisonError::into_inner);
    let outline = outlines::text_outline(&mut book, &text, &family, size, &options)
        .map_err(|e| mlua::Error::runtime(e.to_string()))?;
    Ok(Outline::from_contours(
        outline.contours,
        outline.width,
        outline.height,
    ))
}

/// `moosub.outline_from`.
fn outline_from(
    _: &Lua,
    (contours, width, height): (Table, Option<f64>, Option<f64>),
) -> Result<Outline> {
    let contours = contours
        .sequence_values::<Table>()
        .map(|contour| points_of(&contour?))
        .collect::<Result<Vec<_>>>()?;
    let mut outline = Outline::from_contours(contours, 0.0, 0.0);
    let (_, _, right, bottom) = outline.bounds();
    outline.width = width.unwrap_or(right.max(0.0));
    outline.height = height.unwrap_or(bottom.max(0.0));
    Ok(outline)
}

/// Text as outlines.
pub(crate) const OUTLINES: Group = Group {
    title: "Outlines",
    module: "moosub",
    doc: "Text as outlines, for scripts that bend letters: lay a line out \
          with `moosub.text_outline`, move its points with \
          `outline:warped` and draw the result as an ASS drawing with \
          `outline:drawing`, all three in Rust. An outline is immutable: \
          every method returns a new one. Points are in script pixels from \
          the top left of the text's layout box.",
    aliases: &[],
    fields: &[],
    classes: &[
        Class {
            name: "moosub.OutlineOpts",
            scope: Scope::Both,
            since: 3,
            doc: "How `moosub.text_outline` lays text out, as Python's \
                  keyword arguments. Unknown keys are an error.",
            fields: lua_fields![scope Both since 3;
                /// Bold letters (false).
                bold: "boolean?",
                /// Italic letters (false).
                italic: "boolean?",
                /// Horizontal scale in percent (100).
                scale_x: "number?",
                /// Vertical scale in percent (100).
                scale_y: "number?",
                /// Extra pixels between letters (0).
                spacing: "number?",
                /// `"left"`, `"center"` (the default) or `"right"`: how
                /// lines of several widths line up.
                align: "string?",
                /// The longest segment in pixels (1).
                step: "number?",
                /// Points straying less than this from a straight line
                /// are dropped (0 keeps them all).
                tolerance: "number?",
                /// Leave contours too small to simplify as they are
                /// (true).
                keep_specks: "boolean?",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.DrawingOpts",
            scope: Scope::Both,
            since: 3,
            doc: "Where `outline:drawing` puts the points and how it \
                  writes them.",
            fields: lua_fields![scope Both since 3;
                /// Added to every x (0).
                dx: "number?",
                /// Added to every y (0).
                dy: "number?",
                /// Decimals a coordinate (2, at most 17).
                precision: "integer?",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.Wave",
            scope: Scope::Both,
            since: 3,
            doc: "One wave of a warp: `amp * sin(kx*X + ky*Y + w*t + \
                  phase)` added to the point's `axis`, X and Y being what \
                  the field's `frame` says. Missing numbers are 0.",
            fields: lua_fields![scope Both since 3;
                /// `"x"` or `"y"`: the coordinate the wave moves.
                axis: "string",
                /// How far it moves points, in pixels.
                amp: "number?",
                /// Radians a pixel along X.
                kx: "number?",
                /// Radians a pixel along Y.
                ky: "number?",
                /// Radians a millisecond of `t`.
                w: "number?",
                /// Radians added to the angle.
                phase: "number?",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.WarpField",
            scope: Scope::Both,
            since: 3,
            doc: "A displacement field for `outline:warped`. For each \
                  point p, with `r = p - origin`, the moved point is \
                  `p + stretch * r + push + normal * n` (n the point's \
                  unit normal, out of the fill), plus each of `waves`. \
                  Pairs are `{x, y}`; missing terms are 0 and unknown keys \
                  an error.",
            fields: lua_fields![scope Both since 3;
                /// `{x, y}`: the point `r` is measured from.
                origin: "number[]?",
                /// `{x, y}`: how much of `r` is added, per axis.
                stretch: "number[]?",
                /// `{x, y}`: added to every point.
                push: "number[]?",
                /// Pixels every point moves along its normal.
                normal: "number?",
                /// What a wave reads as X, Y: `"relative"` (the default)
                /// is `r`; `"absolute"` is `offset + p`.
                frame: "string?",
                /// `{x, y}`: where the outline is placed (its `\pos`),
                /// for the absolute frame.
                offset: "number[]?",
                /// The waves, added in order.
                waves: "moosub.Wave[]?",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.Outline",
            scope: Scope::Both,
            since: 3,
            doc: "Text as closed polylines, kept in Rust. Methods return new \
              outlines; `contours` copies the points into Lua when a \
              script needs them one by one.",
            fields: lua_fields![
                scope Both since 3;
                /// The layout box's width in pixels: the widest line's advance.
                width: "number",
                /// The layout box's height in pixels: the lines' heights.
                height: "number",
                /// How many points there are, over all contours.
                count: "integer",
            ],
            methods: lua_api! {
                /// The smallest box around the points; all 0 without points.
                fn "bounds"() -> (
                    /// The leftmost x.
                    left: "number",
                    /// The topmost y.
                    top: "number",
                    /// The rightmost x.
                    right: "number",
                    /// The bottommost y.
                    bottom: "number",
                )
                scope Both since 3;

                /// The mean of the points (`water_in`'s centre); 0, 0
                /// without points.
                fn "centroid"() -> (
                    /// The mean x.
                    x: "number",
                    /// The mean y.
                    y: "number",
                )
                scope Both since 3;

                /// The outline scaled from the origin, its box too: the
                /// squeeze libass gives drawings on a video of another shape
                /// than the script's.
                fn "scaled"(
                    /// The factor for x.
                    sx: "number",
                    /// The factor for y; `sx` when left out.
                    sy: "number?",
                ) -> (
                    /// The scaled outline.
                    outline: "moosub.Outline",
                )
                example "local narrow = outline:scaled(0.75, 1)"
                scope Both since 3;

                /// The outline moved by `dx`, `dy`; its box keeps its size.
                fn "translated"(
                    /// Pixels to the right.
                    dx: "number",
                    /// Pixels down.
                    dy: "number",
                ) -> (
                    /// The moved outline.
                    outline: "moosub.Outline",
                )
                scope Both since 3;

                /// The points copied into Lua, a flat `{x1, y1, x2, y2, ...}`
                /// list a contour: for a script that moves points in a way no
                /// warp field covers. `moosub.outline_from` turns the lists
                /// back into an outline.
                fn "contours"() -> (
                    /// The contours.
                    contours: "number[][]",
                )
                scope Both since 3;

                /// The outline as ASS drawing commands, for an event's text
                /// after `\p1`: `m x y l x y x y ...` a contour, contours of
                /// fewer than 3 points left out. Formatted in Rust, as
                /// Python's `drawing`.
                fn "drawing"(
                    /// An offset for every point, and the decimals.
                    opts: "moosub.DrawingOpts?",
                ) -> (
                    /// The drawing.
                    drawing: "string",
                )
                errors "When `opts` has a key other than `dx`, `dy` and \
                       `precision`, or a precision past 17."
                example r"local text = '{\\an7\\pos(10,20)\\p1}' .. outline:drawing()"
                scope Both since 3;

                /// The outline with every point moved by the field `field` at
                /// `t` ms, the loop run in Rust. Normals, when the field has
                /// a `normal` term, are found once per outline and kept.
                fn "warped"(
                    /// The displacement field.
                    field: "moosub.WarpField",
                    /// The time the waves' `w` multiplies, in ms; 0 when left
                    /// out.
                    t: "number?",
                ) -> (
                    /// The moved outline.
                    outline: "moosub.Outline",
                )
                errors "When `field` or a wave has an unknown key, or a \
                       `frame` or `axis` that isn't one of the names above."
                example r#"local k = 2 * math.pi / 60
local bent = outline:warped({
  frame = "absolute", offset = {left, top},
  waves = {{axis = "y", amp = 4, kx = k, w = 2 * math.pi / 700}},
}, t)"#
                scope Both since 3;
            },
        },
    ],
    functions: lua_api! {
        /// `text` (`\N` or a newline breaking lines, as a line's text
        /// holds them, `\h` hard spaces, no override tags) in the font `family` at `size`, as an outline in script
        /// pixels from the top left of its layout box, laid out the way
        /// libass lays it out closely enough for a sign: the font's
        /// advances and pair kerning, sized like libass sizes it. No
        /// segment is longer than about `opts.step` pixels, so a warp
        /// can bend every edge.
        ///
        /// The font is looked for in the `fonts_dir` setting's directory,
        /// then among the installed ones.
        fn "moosub.text_outline"(
            /// The text, without override tags.
            text: "string",
            /// The font's family name, as a style's `Fontname`.
            family: "string",
            /// The size, as a style's `Fontsize`.
            size: "number",
            /// The style and precision.
            opts: "moosub.OutlineOpts?",
        ) -> (
            /// The outline.
            outline: "moosub.Outline",
        )
        errors "When no font of the family is found, or `opts` has an \
               unknown key or an `align` other than the three."
        example r#"local outline = moosub.text_outline("Tears", "Arial", 32, {bold = true})
    local left, top, right, bottom = outline:bounds()"#
        scope Both since 3
        = |lua, _| Ok(Value::Function(lua.create_function(text_outline)?));

        /// An outline from flat `{x1, y1, x2, y2, ...}` lists, one a
        /// contour: the inverse of `outline:contours()`.
        fn "moosub.outline_from"(
            /// The contours.
            contours: "number[][]",
            /// The layout box's width; the rightmost x (at least 0) when
            /// left out.
            width: "number?",
            /// The layout box's height; the bottommost y (at least 0)
            /// when left out.
            height: "number?",
        ) -> (
            /// The outline.
            outline: "moosub.Outline",
        )
        errors "When a contour has an odd count of numbers."
        scope Both since 3
        = |lua, _| Ok(Value::Function(lua.create_function(outline_from)?));
    },
};

#[cfg(test)]
mod tests {
    use super::*;

    fn square() -> Outline {
        Outline::from_contours(
            vec![vec![(0.0, 0.0), (2.0, 0.0), (2.0, 2.0), (0.0, 2.0)]],
            2.0,
            2.0,
        )
    }

    fn text_outline_error(source: &str) -> String {
        let lua = Lua::new();
        lua.globals()
            .set("text_outline", lua.create_function(text_outline).unwrap())
            .unwrap();
        // refused before a font is looked for
        lua.load(source).exec().unwrap_err().to_string()
    }

    #[test]
    fn a_step_or_size_that_is_not_above_zero_is_an_error() {
        for (call, said) in [
            ("'a', 'Arial', 40, {step = 0}", "step is a number above 0"),
            ("'a', 'Arial', 40, {step = 0/0}", "step is a number above 0"),
            ("'a', 'Arial', 40, {step = -1}", "step is a number above 0"),
            ("'a', 'Arial', 40, {step = 1/0}", "step is a number above 0"),
            ("'a', 'Arial', 0", "size is a number above 0"),
            ("'a', 'Arial', 0/0", "size is a number above 0"),
            ("'a', 'Arial', -3", "size is a number above 0"),
        ] {
            let error = text_outline_error(&format!("text_outline({call})"));
            assert!(error.contains(said), "{call}: {error}");
        }
    }

    #[test]
    fn drawing_matches_python_s_and_takes_an_offset() {
        let outline = Outline::from_contours(
            vec![
                vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)],
                vec![(5.0, 5.0)],
                vec![(-0.004, 0.125), (1.0, 0.0), (1.0, 1.0)],
            ],
            1.0,
            1.0,
        );
        assert_eq!(
            outline.drawing(0.0, 0.0, 2),
            "m 0.00 0.00 l 1.00 0.00 1.00 1.00 m -0.00 0.12 l 1.00 0.00 1.00 1.00"
        );
        let contours: Vec<&[Point]> = outline.contours().collect();
        assert_eq!(outline.drawing(0.0, 0.0, 2), outlines::drawing(contours, 2));
        assert_eq!(
            square().drawing(10.0, 0.5, 1),
            "m 10.0 0.5 l 12.0 0.5 12.0 2.5 10.0 2.5"
        );
    }

    #[test]
    fn fast_fixed_formatting_writes_what_rust_and_python_write() {
        let mut samples = vec![
            0.0,
            -0.0,
            0.125,
            0.375,
            -0.125,
            1.005,
            2.675,
            -0.004,
            0.005,
            9.995,
            99.995,
            123.456,
            -123.456,
            1e9,
            -1e9 + 0.5,
            1e15,
            1e20,
            0.5,
            1.5,
            2.5,
        ];
        let mut x: f64 = 0.1;
        for _ in 0..20_000 {
            x = (x * 7919.0 + 0.123_456_7).rem_euclid(2000.0) - 1000.0;
            samples.push(x);
            samples.push(x / 1000.0);
        }
        for precision in 0..=8 {
            for &value in &samples {
                let mut fast = Vec::new();
                push_fixed(&mut fast, value, precision);
                assert_eq!(
                    String::from_utf8(fast).unwrap(),
                    format!("{value:.precision$}"),
                    "{value} at {precision}"
                );
            }
        }
    }

    #[test]
    fn normals_point_out_of_the_fill_whichever_way_it_winds() {
        let normals = square().normals().to_vec();
        let reversed = Outline::from_contours(
            vec![vec![(0.0, 2.0), (2.0, 2.0), (2.0, 0.0), (0.0, 0.0)]],
            2.0,
            2.0,
        );
        let half = std::f64::consts::FRAC_1_SQRT_2;
        assert!((normals[0].0 + half).abs() < 1e-12 && (normals[0].1 + half).abs() < 1e-12);
        let flipped = reversed.normals()[3];
        assert!((flipped.0 + half).abs() < 1e-12 && (flipped.1 + half).abs() < 1e-12);
    }

    #[test]
    fn a_warp_adds_its_terms_up() {
        let warp = Warp {
            origin: (1.0, 1.0),
            stretch: (0.5, 0.0),
            push: (0.0, 3.0),
            normal: 0.0,
            absolute: false,
            offset: (0.0, 0.0),
            waves: vec![],
        };
        let moved = square().warped(&warp, 0.0);
        assert_eq!(moved.points[0], (-0.5, 3.0));
        assert_eq!(moved.points[2], (2.5, 5.0));
        let wave = Warp {
            origin: (0.0, 0.0),
            stretch: (0.0, 0.0),
            push: (0.0, 0.0),
            normal: 0.0,
            absolute: true,
            offset: (100.0, 0.0),
            waves: vec![Wave {
                y: true,
                amp: 2.0,
                kx: 1.0,
                ky: 0.0,
                w: 0.5,
                phase: 0.25,
            }],
        };
        // the same outline twice: the second warp reads the cached angles
        let outline = square();
        for t in [2.0, 7.0] {
            let moved = outline.warped(&wave, t);
            let (x, y) = outline.points[1];
            assert_eq!(moved.points[1].0, x);
            let expected = y + 2.0 * (100.0 + x + 0.5 * t + 0.25).sin();
            assert!((moved.points[1].1 - expected).abs() < 1e-12);
        }
        assert_eq!(outline.angles.borrow().len(), 1);
    }
}
