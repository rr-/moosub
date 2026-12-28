//! `moosub.video_frames`, `moosub.Frames` and `moosub.Mask`: the video's
//! pixels for scripts that read burned-in text off it (the frame arithmetic
//! scripts run on its frames).
//!
//! The pixels stay in Rust, decoded and kept by core's
//! [`SpanFrames`], which every runner handed the same one shares; a
//! script gets whole-frame answers (counts, means, a mask's extent) and
//! never one call per pixel. Every method checks the call's time limit
//! between frames, as the Lua hook can't interrupt a native.
//!
//! The arithmetic is numpy's where its rounding shows: a masked mean
//! adds `float32`s in order and divides in `float32` (Python's
//! `astype(np.float32).mean(axis=…)`), a brightness divides an exact sum
//! in `float64`, and a mask's extent interpolates as `np.percentile`'s
//! `linear` method does. A fade's opacity (`projections`) divides
//! exact sums rounded to `float32`, and a picture's shift (`shifts`)
//! correlates in `float32` as numpy's `rfft2` of `float32` frames does.

use std::sync::Arc;
use std::thread;

use mlua::{
    AnyUserData, FromLua, Lua, ObjectLike, Result, Table, UserData, UserDataFields,
    UserDataMethods, Value,
};
use moosub_core::media::span_frames::{Span, SpanFrames, SpanRequest};
use rustfft::FftPlanner;
use rustfft::num_complex::Complex;

use crate::api::{Class, Group, Scope, lua_api, lua_fields};
use crate::engine::{check_clock, clock_deadline};

/// Makes `frames` what `lua`'s scripts read the video through.
pub(crate) fn install(lua: &Lua, frames: &SpanFrames) {
    lua.set_app_data(frames.clone());
}

/// A span of frames, shared with the cache that keeps it.
#[derive(Debug, Clone)]
pub(crate) struct Frames(Arc<Span>);

/// Which pixels of a frame, row by row.
#[derive(Debug, Clone)]
pub(crate) struct Mask {
    width: usize,
    height: usize,
    set: Vec<bool>,
}

/// An RGB box: the pixels within `tolerance` of a colour in every
/// channel, as Python's uint8 `low`/`high` compare.
#[derive(Debug, Clone, Copy)]
struct Near {
    low: [u8; 3],
    high: [u8; 3],
}

impl Near {
    fn new(rgb: &Table, tolerance: i64) -> Result<Self> {
        let mut low = [0; 3];
        let mut high = [0; 3];
        for (k, (low, high)) in low.iter_mut().zip(&mut high).enumerate() {
            let c: i64 = rgb.raw_get(k + 1)?;
            *low = u8::try_from((c - tolerance).clamp(0, 255)).unwrap_or(u8::MAX);
            *high = u8::try_from((c + tolerance).clamp(0, 255)).unwrap_or(u8::MAX);
        }
        Ok(Self { low, high })
    }

    fn holds(self, pixel: [u8; 3]) -> bool {
        // one unsigned compare a channel, and no early exit to guess
        // wrong at: `low <= p <= high` is `p - low <= high - low`
        let within = |k: usize| pixel[k].wrapping_sub(self.low[k]) <= self.high[k] - self.low[k];
        within(0) & within(1) & within(2)
    }
}

impl Frames {
    fn index(&self, i: i64) -> Result<usize> {
        usize::try_from(i - 1)
            .ok()
            .filter(|&i| i < self.0.count())
            .ok_or_else(|| mlua::Error::runtime(format!("no frame {i} of {}", self.0.count())))
    }

    fn fits(&self, mask: &Mask) -> Result<()> {
        if (mask.width, mask.height) == (self.0.width(), self.0.height()) {
            Ok(())
        } else {
            Err(mlua::Error::runtime(format!(
                "a {}x{} mask on {}x{} frames",
                mask.width,
                mask.height,
                self.0.width(),
                self.0.height()
            )))
        }
    }

    /// `Frames:mask`.
    fn mask(&self, (i, rgb, tolerance): (i64, Table, i64)) -> Result<Mask> {
        let this = self;
        let i = this.index(i)?;
        let near = Near::new(&rgb, tolerance)?;
        let set = this
            .0
            .frame(i)
            .as_chunks::<3>()
            .0
            .iter()
            .map(|&p| near.holds(p))
            .collect();
        Ok(Mask {
            width: this.0.width(),
            height: this.0.height(),
            set,
        })
    }

    /// The pixels of frame `i` near the colour, on every `step`th row
    /// and column.
    fn near_count(&self, i: usize, near: Near, step: usize) -> usize {
        let row_bytes = self.0.width() * 3;
        self.0
            .frame(i)
            .chunks_exact(row_bytes)
            .step_by(step)
            .map(|row| {
                row.as_chunks::<3>()
                    .0
                    .iter()
                    .step_by(step)
                    .filter(|&&p| near.holds(p))
                    .count()
            })
            .sum()
    }

    /// What `mask` then `count`, `bbox(low, high)` and `mean_color_at`
    /// answer for the pixels of frame `i` near the colour, in one pass:
    /// the count, then (when it reaches `min`) the extent and the mean.
    fn near_stat(&self, i: usize, near: Near, (low, high, min): (f64, f64, usize)) -> NearStat {
        let width = self.0.width();
        let mut columns = vec![0_usize; width];
        let mut rows = vec![0_usize; self.0.height()];
        let mut sum = [0_f32; 3];
        let mut total = 0_usize;
        for (row, count) in self.0.frame(i).chunks_exact(width * 3).zip(rows.iter_mut()) {
            for (pixel, column) in row.as_chunks::<3>().0.iter().zip(columns.iter_mut()) {
                if near.holds(*pixel) {
                    *column += 1;
                    *count += 1;
                    for (acc, &value) in sum.iter_mut().zip(pixel) {
                        *acc += f32::from(value);
                    }
                }
            }
            total += *count;
        }
        if total == 0 || total < min {
            return NearStat {
                count: total,
                extent: None,
                mean: None,
            };
        }
        // the same float32 divide as `mean_color`
        #[expect(clippy::cast_precision_loss, reason = "as numpy's float32 divide")]
        let divisor = total as f32;
        NearStat {
            count: total,
            extent: Some(extent(&columns, &rows, total, low, high)),
            mean: Some(sum.map(|t| t / divisor)),
        }
    }

    /// The mean colour of frame `i` under `mask`: numpy's float32 sum, in
    /// order, over the count.
    fn mean_color(&self, i: usize, mask: &Mask) -> Option<[f32; 3]> {
        let positions: Vec<usize> = mask.positions();
        self.mean_color_over(i, &positions)
    }

    /// `mean_color` for a mask's `positions`, which a mask read on many
    /// frames lists once.
    fn mean_color_over(&self, i: usize, positions: &[usize]) -> Option<[f32; 3]> {
        let frame = self.0.frame(i).as_chunks::<3>().0;
        let mut sum = [0_f32; 3];
        for &at in positions {
            for (total, &value) in sum.iter_mut().zip(&frame[at]) {
                *total += f32::from(value);
            }
        }
        // a count past 2^24 rounds as numpy's float32 does
        #[expect(clippy::cast_precision_loss, reason = "as numpy's float32 divide")]
        let count = positions.len() as f32;
        (count > 0.0).then(|| sum.map(|total| total / count))
    }

    /// The masked pixels of frame `i`, channel by channel, as signed
    /// values.
    fn masked<'a>(&'a self, i: usize, mask: &'a Mask) -> impl Iterator<Item = [i64; 3]> + 'a {
        self.0
            .frame(i)
            .as_chunks::<3>()
            .0
            .iter()
            .zip(&mask.set)
            .filter(|&(_, &set)| set)
            .map(|(pixel, _)| pixel.map(i64::from))
    }

    /// The masked pixels of frames `i` and `j` side by side.
    fn masked_pairs<'a>(
        &'a self,
        i: usize,
        j: usize,
        mask: &'a Mask,
    ) -> impl Iterator<Item = ([i64; 3], [i64; 3])> + 'a {
        self.masked(i, mask).zip(self.masked(j, mask))
    }
}

/// `work` of each of the frames, in order. Frames are independent, so a
/// batch of them at a time goes one a thread; the time limit is checked
/// between batches.
fn each_frame<T: Send>(
    lua: &Lua,
    indices: &[usize],
    work: impl Fn(usize) -> T + Sync,
) -> Result<Vec<T>> {
    let threads = thread::available_parallelism().map_or(1, usize::from);
    let mut found = Vec::with_capacity(indices.len());
    for batch in indices.chunks(threads) {
        check_clock(lua)?;
        thread::scope(|scope| {
            let spawned: Vec<_> = batch
                .iter()
                .map(|&i| {
                    let work = &work;
                    scope.spawn(move || work(i))
                })
                .collect();
            for handle in spawned {
                found.push(handle.join().expect("a frame's work does not panic"));
            }
        });
    }
    Ok(found)
}

/// What `Frames::near_stat` found in one frame.
struct NearStat {
    count: usize,
    /// Left, top, right and bottom.
    extent: Option<[f64; 4]>,
    mean: Option<[f32; 3]>,
}

/// The pixels' percentile extent: left, top, right, bottom, from
/// per-column and per-row counts of `total` pixels.
fn extent(columns: &[usize], rows: &[usize], total: usize, low: f64, high: f64) -> [f64; 4] {
    [
        percentile(columns, total, low),
        percentile(rows, total, low),
        percentile(columns, total, high),
        percentile(rows, total, high),
    ]
}

/// `Σ a·b` over three channels.
fn dot(a: [i64; 3], b: [i64; 3]) -> i64 {
    a.iter().zip(&b).map(|(a, b)| a * b).sum()
}

/// `a - b`, channel by channel.
fn minus(a: [i64; 3], b: [i64; 3]) -> [i64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// An exact sum as numpy's `float32` holds it.
#[expect(clippy::cast_precision_loss, reason = "rounded as numpy's float32 is")]
fn as_f32(sum: i64) -> f32 {
    sum as f32
}

/// `np.hanning(n)`: `0.5 + 0.5 cos(πk / (n - 1))` for `k` from `1 - n`
/// to `n - 1` by 2.
fn hanning(n: usize) -> Vec<f64> {
    if n == 1 {
        return vec![1.0];
    }
    #[expect(clippy::cast_precision_loss, reason = "a patch's side")]
    let last = (n - 1) as f64;
    (0..n)
        .map(|k| {
            #[expect(clippy::cast_precision_loss, reason = "a patch's side")]
            let at = 2.0 * k as f64 - last;
            0.5 + 0.5 * (std::f64::consts::PI * at / last).cos()
        })
        .collect()
}

/// The largest of `2^k`, `3·2^k` and `5·2^k` up to `n` (at least 1):
/// sizes the FFT is quick at.
fn quick(n: usize) -> usize {
    [1, 3, 5]
        .into_iter()
        .filter(|&factor| factor <= n)
        .map(|mut size| {
            while size * 2 <= n {
                size *= 2;
            }
            size
        })
        .max()
        .unwrap_or(1)
}

/// The vertex of the parabola through three samples, as an offset from
/// the middle one (0 when they lie on a line).
fn fraction(before: f32, at: f32, after: f32) -> f32 {
    let curve = before - 2.0 * at + after;
    if curve == 0.0 {
        0.0
    } else {
        0.5 * (before - after) / curve
    }
}

/// A 2D FFT of a `height` by `width` grid, in place, forward or back
/// (unscaled).
fn fft2(
    planner: &mut FftPlanner<f32>,
    grid: &mut [Complex<f32>],
    width: usize,
    height: usize,
    inverse: bool,
) {
    let (rows, columns) = if inverse {
        (
            planner.plan_fft_inverse(width),
            planner.plan_fft_inverse(height),
        )
    } else {
        (
            planner.plan_fft_forward(width),
            planner.plan_fft_forward(height),
        )
    };
    rows.process(grid);
    let mut column = vec![Complex::default(); height];
    for x in 0..width {
        for (y, value) in column.iter_mut().enumerate() {
            *value = grid[y * width + x];
        }
        columns.process(&mut column);
        for (y, value) in column.iter().enumerate() {
            grid[y * width + x] = *value;
        }
    }
}

impl Frames {
    /// The green channel's indices whose mean over every frame (and
    /// every row, or column) is above `dark`: the picture less black
    /// bars, as `(first, last)` columns and rows.
    fn lit(&self, dark: f64) -> Option<((usize, usize), (usize, usize))> {
        let (w, h, n) = (self.0.width(), self.0.height(), self.0.count());
        let mut columns = vec![0_u64; w];
        let mut rows = vec![0_u64; h];
        for i in 0..n {
            for (y, row) in self.0.frame(i).chunks_exact(w * 3).enumerate() {
                for (x, pixel) in row.as_chunks::<3>().0.iter().enumerate() {
                    columns[x] += u64::from(pixel[1]);
                    rows[y] += u64::from(pixel[1]);
                }
            }
        }
        let span = |sums: &[u64], per: usize| {
            #[expect(clippy::cast_precision_loss, reason = "sums stay below 2^53")]
            let lit = |&sum: &u64| sum as f64 / per as f64 > dark;
            Some((sums.iter().position(lit)?, sums.iter().rposition(lit)?))
        };
        Some((span(&columns, n * h)?, span(&rows, n * w)?))
    }

    /// How far (x, y, in pixels) each frame's picture moved from the
    /// first's, read by phase correlation over the lit middle of the
    /// green channel, at most `patch` square.
    fn shifts(&self, lua: &Lua, dark: f64, patch: usize) -> Result<Vec<(f64, f64)>> {
        let n = self.0.count();
        let Some(((left, right), (top, bottom))) = (n > 0).then(|| self.lit(dark)).flatten() else {
            return Ok(vec![(0.0, 0.0); n]);
        };
        let height = quick((bottom + 1 - top).min(patch));
        let width = quick((right + 1 - left).min(patch));
        let top = top + (bottom + 1 - top - height) / 2;
        let left = left + (right + 1 - left - width) / 2;
        let (rows, columns) = (hanning(height), hanning(width));
        #[expect(clippy::cast_possible_truncation, reason = "numpy's astype(float32)")]
        let window: Vec<f32> = rows
            .iter()
            .flat_map(|&r| columns.iter().map(move |&c| (r * c) as f32))
            .collect();
        let frame_width = self.0.width();
        let mut planner = FftPlanner::new();
        let mut spectra = Vec::with_capacity(n);
        for i in 0..n {
            check_clock(lua)?;
            let frame = self.0.frame(i);
            let green: Vec<u8> = (top..top + height)
                .flat_map(|y| (left..left + width).map(move |x| (y, x)))
                .map(|(y, x)| frame[(y * frame_width + x) * 3 + 1])
                .collect();
            let sum: u64 = green.iter().map(|&v| u64::from(v)).sum();
            #[expect(clippy::cast_precision_loss, reason = "numpy's float32 mean")]
            let mean = sum as f32 / green.len() as f32;
            let mut grid: Vec<Complex<f32>> = green
                .iter()
                .zip(&window)
                .map(|(&v, &w)| Complex::new((f32::from(v) - mean) * w, 0.0))
                .collect();
            fft2(&mut planner, &mut grid, width, height, false);
            spectra.push(grid);
        }
        let mut shifts = Vec::with_capacity(n);
        for spectrum in &spectra {
            check_clock(lua)?;
            let mut cross: Vec<Complex<f32>> = spectrum
                .iter()
                .zip(&spectra[0])
                .map(|(s, first)| {
                    let c = s * first.conj();
                    c / (c.norm() + 1e-9)
                })
                .collect();
            fft2(&mut planner, &mut cross, width, height, true);
            let surface: Vec<f32> = cross.iter().map(|c| c.re).collect();
            let peak = surface
                .iter()
                .enumerate()
                .fold(0, |best, (k, &v)| if v > surface[best] { k } else { best });
            let (row, col) = (peak / width, peak % width);
            let at = |y: usize, x: usize| surface[y * width + x];
            let up = (row + height - 1) % height;
            let down = (row + 1) % height;
            let back = (col + width - 1) % width;
            let next = (col + 1) % width;
            #[expect(clippy::cast_precision_loss, reason = "a pixel index")]
            let dy = row as f64 + f64::from(fraction(at(up, col), at(row, col), at(down, col)));
            #[expect(clippy::cast_precision_loss, reason = "a pixel index")]
            let dx = col as f64 + f64::from(fraction(at(row, back), at(row, col), at(row, next)));
            #[expect(clippy::cast_precision_loss, reason = "a patch's side")]
            let (w, h) = (width as f64, height as f64);
            shifts.push((
                if dx > w / 2.0 { dx - w } else { dx },
                if dy > h / 2.0 { dy - h } else { dy },
            ));
        }
        Ok(shifts)
    }
}

/// The table `{r, g, b}` of a mean colour.
fn rgb_table(lua: &Lua, rgb: [f32; 3]) -> Result<Table> {
    lua.create_sequence_from(rgb.map(f64::from))
}

/// `Frames:near_stats`.
fn near_stats(
    lua: &Lua,
    this: &Frames,
    (rgb, tolerance, opts): (Table, i64, Option<Table>),
) -> Result<Table> {
    let near = Near::new(&rgb, tolerance)?;
    let get =
        |name: &str| -> Result<Option<f64>> { opts.as_ref().map_or(Ok(None), |o| o.get(name)) };
    let (low, high) = (get("low")?.unwrap_or(1.0), get("high")?.unwrap_or(99.0));
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a small count"
    )]
    let min = get("min")?.map_or(1, |m| m.max(1.0) as usize);
    let which: Option<Vec<i64>> = opts.as_ref().map_or(Ok(None), |o| o.get("frames"))?;
    let indices = match which {
        Some(listed) => listed
            .into_iter()
            .map(|i| this.index(i))
            .collect::<Result<Vec<_>>>()?,
        None => (0..this.0.count()).collect(),
    };
    let stats = lua.create_table_with_capacity(indices.len(), 0)?;
    for stat in each_frame(lua, &indices, |i| this.near_stat(i, near, (low, high, min)))? {
        let entry = lua.create_table_with_capacity(0, 8)?;
        entry.raw_set("count", stat.count)?;
        if let Some([left, top, right, bottom]) = stat.extent {
            entry.raw_set("left", left)?;
            entry.raw_set("top", top)?;
            entry.raw_set("right", right)?;
            entry.raw_set("bottom", bottom)?;
        }
        if let Some([r, g, b]) = stat.mean {
            entry.raw_set("r", f64::from(r))?;
            entry.raw_set("g", f64::from(g))?;
            entry.raw_set("b", f64::from(b))?;
        }
        stats.raw_push(entry)?;
    }
    Ok(stats)
}

/// `frames:distances`.
fn distances(lua: &Lua, this: &Frames, (mask, reference): (AnyUserData, i64)) -> Result<Table> {
    let mask = mask.borrow::<Mask>()?;
    this.fits(&mask)?;
    let reference = this.index(reference)?;
    let distances = lua.create_table_with_capacity(this.0.count(), 0)?;
    for i in 0..this.0.count() {
        check_clock(lua)?;
        let sum: i64 = this
            .masked_pairs(i, reference, &mask)
            .map(|(p, r)| minus(p, r).iter().map(|d| d.abs()).sum::<i64>())
            .sum();
        distances.raw_push(sum)?;
    }
    Ok(distances)
}

/// `frames:projections`.
fn projections(
    lua: &Lua,
    this: &Frames,
    (mask, full, faint): (AnyUserData, i64, i64),
) -> Result<Table> {
    let mask = mask.borrow::<Mask>()?;
    this.fits(&mask)?;
    let (full, faint) = (this.index(full)?, this.index(faint)?);
    let span: i64 = this
        .masked_pairs(full, faint, &mask)
        .map(|(a, b)| {
            let d = minus(a, b);
            dot(d, d)
        })
        .sum();
    let span = if span == 0 { 1.0 } else { as_f32(span) };
    let opacities = lua.create_table_with_capacity(this.0.count(), 0)?;
    for i in 0..this.0.count() {
        check_clock(lua)?;
        let along: i64 = this
            .masked_pairs(i, faint, &mask)
            .zip(this.masked(full, &mask))
            .map(|((p, b), a)| dot(minus(p, b), minus(a, b)))
            .sum();
        opacities.raw_push(f64::from((as_f32(along) / span).clamp(0.0, 1.0)))?;
    }
    Ok(opacities)
}

/// `frames:shifts`.
#[expect(clippy::needless_pass_by_value, reason = "mlua hands the options over")]
fn shifts(lua: &Lua, this: &Frames, opts: Option<Table>) -> Result<Table> {
    let dark: Option<f64> = opts.as_ref().map_or(Ok(None), |o| o.get("dark"))?;
    let patch: Option<i64> = opts.as_ref().map_or(Ok(None), |o| o.get("patch"))?;
    let patch = usize::try_from(patch.unwrap_or(384))
        .ok()
        .filter(|&p| p > 0)
        .ok_or_else(|| mlua::Error::runtime("shifts: patch is 1 or more"))?;
    let shifts = this.shifts(lua, dark.unwrap_or(20.0), patch)?;
    lua.create_sequence_from(
        shifts
            .into_iter()
            .map(|(dx, dy)| lua.create_sequence_from([dx, dy]))
            .collect::<Result<Vec<_>>>()?,
    )
}

impl UserData for Frames {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("count", |_, this| Ok(this.0.count()));
        fields.add_field_method_get("width", |_, this| Ok(this.0.width()));
        fields.add_field_method_get("height", |_, this| Ok(this.0.height()));
        fields.add_field_method_get("times", |lua, this| {
            lua.create_sequence_from(this.0.times().iter().copied())
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method(
            "near_counts",
            |lua, this, (rgb, tolerance, opts): (Table, i64, Option<Table>)| {
                let near = Near::new(&rgb, tolerance)?;
                let step: i64 = opts
                    .as_ref()
                    .map_or(Ok(None), |o| o.get("step"))?
                    .unwrap_or(1);
                let step = usize::try_from(step)
                    .ok()
                    .filter(|&s| s > 0)
                    .ok_or_else(|| mlua::Error::runtime("near_counts: step is 1 or more"))?;
                let which: Option<Vec<i64>> =
                    opts.as_ref().map_or(Ok(None), |o| o.get("frames"))?;
                let indices = match which {
                    Some(listed) => listed
                        .into_iter()
                        .map(|i| this.index(i))
                        .collect::<Result<Vec<_>>>()?,
                    None => (0..this.0.count()).collect(),
                };
                let counts = lua.create_table_with_capacity(indices.len(), 0)?;
                for count in each_frame(lua, &indices, |i| this.near_count(i, near, step))? {
                    counts.raw_push(count)?;
                }
                Ok(counts)
            },
        );
        methods.add_method("near_stats", near_stats);
        methods.add_method("mask", |_, this, args: (i64, Table, i64)| this.mask(args));
        methods.add_method("brightness", |lua, this, opts: Option<Table>| {
            let channel: Option<String> = opts.as_ref().map_or(Ok(None), |o| o.get("channel"))?;
            let channel = match channel.as_deref() {
                None => None,
                Some("r") => Some(0),
                Some("g") => Some(1),
                Some("b") => Some(2),
                Some(other) => {
                    return Err(mlua::Error::runtime(format!(
                        "brightness: channel is \"r\", \"g\" or \"b\", not {other:?}"
                    )));
                }
            };
            let means = lua.create_table_with_capacity(this.0.count(), 0)?;
            for i in 0..this.0.count() {
                check_clock(lua)?;
                let frame = this.0.frame(i);
                let (sum, count): (u64, usize) = match channel {
                    None => (frame.iter().map(|&v| u64::from(v)).sum(), frame.len()),
                    Some(k) => (
                        frame.iter().skip(k).step_by(3).map(|&v| u64::from(v)).sum(),
                        frame.len() / 3,
                    ),
                };
                // an exact sum over the count: numpy's float64 mean
                #[expect(clippy::cast_precision_loss, reason = "sums stay below 2^53")]
                means.raw_push(sum as f64 / count.max(1) as f64)?;
            }
            Ok(means)
        });
        methods.add_method("mean_colors", |lua, this, mask: AnyUserData| {
            let mask = mask.borrow::<Mask>()?;
            this.fits(&mask)?;
            let colors = lua.create_table_with_capacity(this.0.count(), 0)?;
            let positions = mask.positions();
            for i in 0..this.0.count() {
                check_clock(lua)?;
                match this.mean_color_over(i, &positions) {
                    Some(rgb) => colors.raw_push(rgb_table(lua, rgb)?)?,
                    None => return Err(mlua::Error::runtime("mean_colors: the mask is empty")),
                }
            }
            Ok(colors)
        });
        methods.add_method("distances", distances);
        methods.add_method("projections", projections);
        methods.add_method("shifts", shifts);
        methods.add_method("mean_color_at", |_, this, (i, mask): (i64, AnyUserData)| {
            let i = this.index(i)?;
            let mask = mask.borrow::<Mask>()?;
            this.fits(&mask)?;
            let [r, g, b] = this
                .mean_color(i, &mask)
                .ok_or_else(|| mlua::Error::runtime("mean_color_at: the mask is empty"))?;
            Ok((f64::from(r), f64::from(g), f64::from(b)))
        });
    }
}

impl Mask {
    fn count(&self) -> usize {
        self.set.iter().filter(|&&set| set).count()
    }

    /// Python's `inner`: set where the pixel and its neighbours above,
    /// below, left and right (those inside the frame) all are.
    fn eroded(&self) -> Self {
        let (w, h) = (self.width, self.height);
        let at = |x: usize, y: usize| self.set[y * w + x];
        let set = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| {
                at(x, y)
                    && (y == 0 || at(x, y - 1))
                    && (y + 1 == h || at(x, y + 1))
                    && (x == 0 || at(x - 1, y))
                    && (x + 1 == w || at(x + 1, y))
            })
            .collect();
        Self {
            width: w,
            height: h,
            set,
        }
    }

    /// Where its pixels are, in order.
    fn positions(&self) -> Vec<usize> {
        self.set
            .iter()
            .enumerate()
            .filter_map(|(at, &set)| set.then_some(at))
            .collect()
    }

    /// The set pixels' columns (`by_row` false) or rows, counted by
    /// value.
    fn histogram(&self, by_row: bool) -> Vec<usize> {
        let mut counts = vec![0; if by_row { self.height } else { self.width }];
        for (k, _) in self.set.iter().enumerate().filter(|&(_, &set)| set) {
            counts[if by_row {
                k / self.width
            } else {
                k % self.width
            }] += 1;
        }
        counts
    }
}

/// `np.percentile(values, q)` (the `linear` method) of the values
/// `counts` holds, `counts[v]` of each `v`, `total` in all.
fn percentile(counts: &[usize], total: usize, q: f64) -> f64 {
    let nth = |n: usize| -> f64 {
        let mut seen = 0;
        for (value, &count) in counts.iter().enumerate() {
            seen += count;
            if seen > n {
                #[expect(clippy::cast_precision_loss, reason = "a pixel index")]
                return value as f64;
            }
        }
        unreachable!("n is below the total")
    };
    #[expect(clippy::cast_precision_loss, reason = "a pixel count")]
    let last = (total - 1) as f64;
    let virtual_index = last * (q / 100.0);
    if virtual_index >= last {
        return nth(total - 1);
    }
    let virtual_index = virtual_index.max(0.0);
    let below = virtual_index.floor();
    let gamma = virtual_index - below;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "floor of an index in range"
    )]
    let below = below as usize;
    let (a, b) = (nth(below), nth(below + 1));
    // numpy's `_lerp`, which works from the nearer end
    let diff = b - a;
    if gamma >= 0.5 {
        b - diff * (1.0 - gamma)
    } else {
        a + diff * gamma
    }
}

impl UserData for Mask {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("width", |_, this| Ok(this.width));
        fields.add_field_method_get("height", |_, this| Ok(this.height));
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("count", |_, this, ()| Ok(this.count()));
        methods.add_method("eroded", |_, this, ()| Ok(this.eroded()));
        methods.add_method("bbox", |_, this, (low, high): (f64, f64)| {
            let total = this.count();
            if total == 0 {
                return Ok((None, None, None, None));
            }
            let (columns, rows) = (this.histogram(false), this.histogram(true));
            let [left, top, right, bottom] = extent(&columns, &rows, total, low, high);
            Ok((Some(left), Some(top), Some(right), Some(bottom)))
        });
    }
}

/// A field of `line` (a script line or a table like one).
fn field<T: FromLua>(line: &Value, name: &str) -> Result<T> {
    match line {
        Value::UserData(data) => data.get(name),
        Value::Table(table) => table.get(name),
        _ => Err(mlua::Error::runtime("video_frames: line is a script line")),
    }
}

/// `n` as a pixel count or position.
fn pixels(n: i64, what: &str) -> Result<u32> {
    u32::try_from(n).map_err(|_| mlua::Error::runtime(format!("video_frames: {what} is {n}")))
}

/// `moosub.video_frames`.
fn video_frames(lua: &Lua, (line, opts): (Value, Option<Table>)) -> Result<Frames> {
    let opt =
        |name: &str| -> Result<Value> { opts.as_ref().map_or(Ok(Value::Nil), |o| o.get(name)) };
    let video: Option<String> = field(&line, "video")?;
    let video = video.ok_or_else(|| mlua::Error::runtime("the document has no video"))?;
    let start: i64 = match opt("start")? {
        Value::Nil => field(&line, "start_time")?,
        given => i64::from_lua(given, lua)?,
    };
    let end: i64 = match opt("end")? {
        Value::Nil => field(&line, "end_time")?,
        given => i64::from_lua(given, lua)?,
    };
    let crop = match opt("crop")? {
        Value::Nil => match field::<Option<Table>>(&line, "video_crop")? {
            Some(crop) => Some([
                pixels(crop.get("x")?, "x")?,
                pixels(crop.get("y")?, "y")?,
                pixels(crop.get("width")?, "width")?,
                pixels(crop.get("height")?, "height")?,
            ]),
            None => None,
        },
        given => {
            let [x, y, w, h] = <[i64; 4]>::from_lua(given, lua)?;
            Some([
                pixels(x, "x")?,
                pixels(y, "y")?,
                pixels(w, "width")?,
                pixels(h, "height")?,
            ])
        }
    };
    let size = match opt("size")? {
        Value::Nil => None,
        given => {
            let [w, h] = <[i64; 2]>::from_lua(given, lua)?;
            Some([pixels(w, "width")?, pixels(h, "height")?])
        }
    };
    if size.is_some_and(|[w, h]| w == 0 || h == 0)
        || crop.is_some_and(|[_, _, w, h]| w == 0 || h == 0)
    {
        return Err(mlua::Error::runtime("video_frames: a size is 0"));
    }
    let matrix = match opt("matrix")? {
        Value::Nil => "bt709",
        given => {
            let name = String::from_lua(given, lua)?;
            SpanRequest::matrix(&name)
                .ok_or_else(|| mlua::Error::runtime(format!("video_frames: no matrix {name:?}")))?
        }
    };
    let request = SpanRequest {
        video: video.into(),
        start,
        end,
        crop,
        size,
        matrix,
    };
    let frames = lua
        .app_data_ref::<SpanFrames>()
        .map(|frames| frames.clone())
        .ok_or_else(|| mlua::Error::runtime("video_frames: no video decoder here"))?;
    let deadline = clock_deadline(lua);
    let stop = || deadline.is_some_and(|at| std::time::Instant::now() >= at);
    let span = frames.get(&request, &stop).map_err(mlua::Error::runtime)?;
    check_clock(lua)?;
    Ok(Frames(span))
}

/// The video frames module.
pub(crate) const FRAMES: Group = Group {
    title: "Video frames",
    module: "moosub",
    doc: "The document's video, raw, for scripts that read burned-in text \
          off it: `moosub.video_frames` decodes a span (cut, scaled, RGB) \
          and keeps it in memory, shared with every other runner, and on \
          disk under the cache dir. The pixels stay in Rust: a script asks \
          a whole frame at a time for counts, masks, mean colours, fades \
          and shifts. Frames and pixels count from 1 in what a script passes; a colour \
          is a `{r, g, b}` list of 0 to 255.",
    aliases: &[],
    fields: &[],
    classes: &[
        Class {
            name: "moosub.FramesOpts",
            scope: Scope::Script,
            since: 5,
            doc: "Which frames `moosub.video_frames` reads, and how.",
            fields: lua_fields![scope Script since 5;
                /// The first time, in ms (the line's start).
                start: "integer?",
                /// The end, in ms, exclusive (the line's end).
                end: "integer?",
                /// `{x, y, width, height}` in the video's pixels, cut first
                /// (the `Video Crop` header's).
                crop: "integer[]?",
                /// `{width, height}` to scale to (the video's own size).
                size: "integer[]?",
                /// The YCbCr matrix, as ffmpeg names it (`"bt709"`).
                matrix: "string?",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.NearOpts",
            scope: Scope::Script,
            since: 5,
            doc: "Which pixels and frames `frames:near_counts` counts.",
            fields: lua_fields![scope Script since 5;
                /// Every `step`th row and column only (1).
                step: "integer?",
                /// These frames only, in this order (all).
                frames: "integer[]?",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.NearStatsOpts",
            scope: Scope::Script,
            since: 7,
            doc: "Which percentiles and frames `frames:near_stats` reports, \
                  and when a frame has too few pixels to.",
            fields: lua_fields![scope Script since 7;
                /// The low percentile of `left` and `top`, 0 to 100 (1).
                low: "number?",
                /// The high percentile of `right` and `bottom` (99).
                high: "number?",
                /// Frames with fewer pixels get only their `count` (1).
                min: "integer?",
                /// These frames only, in this order (all).
                frames: "integer[]?",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.NearStat",
            scope: Scope::Script,
            since: 7,
            doc: "What `frames:near_stats` found in one frame.",
            fields: lua_fields![scope Script since 7;
                /// How many pixels are near the colour.
                count: "integer",
                /// The columns' low percentile, as `Mask:bbox`'s `left`
                /// (nil below `min` pixels).
                left: "number?",
                /// The rows' low percentile.
                top: "number?",
                /// The columns' high percentile.
                right: "number?",
                /// The rows' high percentile.
                bottom: "number?",
                /// The pixels' mean red, as `mean_color_at`'s (nil
                /// below `min` pixels).
                r: "number?",
                /// Their mean green.
                g: "number?",
                /// Their mean blue.
                b: "number?",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.Frames",
            scope: Scope::Script,
            since: 5,
            doc: "A span of decoded frames, RGB, kept in Rust.",
            fields: lua_fields![scope Script since 5;
                /// How many frames.
                count: "integer",
                /// Their width in pixels.
                width: "integer",
                /// Their height in pixels.
                height: "integer",
                /// When each is shown, in ms from the video's start (a
                /// new list each time it's read).
                times: "integer[]",
            ],
            methods: lua_api! {
                /// How many pixels of each frame are near `rgb`: within
                /// `tolerance` in every channel, the bounds clamped to 0
                /// and 255.
                fn "near_counts"(
                    /// The colour.
                    rgb: "integer[]",
                    /// How far each channel may be from it.
                    tolerance: "integer",
                    /// Which pixels and frames.
                    opts: "moosub.NearOpts?",
                ) -> (
                    /// A count a frame, in the order asked.
                    counts: "integer[]",
                )
                example r"local rough = frames:near_counts({255, 255, 255}, 48, {step = 2})"
                scope Script since 5;

                /// What `mask`, `Mask:count`, `Mask:bbox` and
                /// `mean_color_at` tell of each frame's pixels near
                /// `rgb`, in one pass: for a script that reads every
                /// frame's mask, an order of magnitude quicker.
                fn "near_stats"(
                    /// The colour.
                    rgb: "integer[]",
                    /// How far each channel may be from it.
                    tolerance: "integer",
                    /// Which percentiles and frames.
                    opts: "moosub.NearStatsOpts?",
                ) -> (
                    /// A table a frame, in the order asked.
                    stats: "moosub.NearStat[]",
                )
                example r"local stats = frames:near_stats({255, 255, 255}, 48, {min = 50})"
                scope Script since 7;

                /// The pixels of frame `i` near `rgb`, as `near_counts`
                /// counts them.
                fn "mask"(
                    /// The frame, from 1.
                    i: "integer",
                    /// The colour.
                    rgb: "integer[]",
                    /// How far each channel may be from it.
                    tolerance: "integer",
                ) -> (
                    /// The pixels.
                    mask: "moosub.Mask",
                )
                scope Script since 5;

                /// Each frame's mean value, over every channel or over
                /// one.
                fn "brightness"(
                    /// `{channel = "r"}`, `"g"` or `"b"` for one channel.
                    opts: "table?",
                ) -> (
                    /// A mean a frame, 0 to 255.
                    means: "number[]",
                )
                scope Script since 5;

                /// Each frame's mean colour under `mask`.
                fn "mean_colors"(
                    /// The pixels, the frames' size.
                    mask: "moosub.Mask",
                ) -> (
                    /// An `{r, g, b}` of numbers a frame.
                    colors: "number[][]",
                )
                errors "When the mask is empty or not the frames' size."
                scope Script since 5;

                /// Frame `i`'s mean colour under `mask`.
                fn "mean_color_at"(
                    /// The frame, from 1.
                    i: "integer",
                    /// The pixels, the frames' size.
                    mask: "moosub.Mask",
                ) -> (
                    /// Red.
                    r: "number",
                    /// Green.
                    g: "number",
                    /// Blue.
                    b: "number",
                )
                errors "When the mask is empty or not the frames' size."
                scope Script since 5;

                /// How far each frame is from frame `reference` under
                /// `mask`: the sum of every masked pixel's channels'
                /// absolute differences.
                fn "distances"(
                    /// The pixels, the frames' size.
                    mask: "moosub.Mask",
                    /// The frame to measure from, from 1.
                    reference: "integer",
                ) -> (
                    /// A distance a frame.
                    distances: "integer[]",
                )
                errors "When the mask is not the frames' size."
                scope Script since 7;

                /// How far each frame went from frame `faint` towards
                /// frame `full` under `mask`, 0 to 1: the masked pixels'
                /// offsets from `faint` projected on `full`'s (a fade's
                /// opacity).
                fn "projections"(
                    /// The pixels, the frames' size.
                    mask: "moosub.Mask",
                    /// The frame at full strength, from 1.
                    full: "integer",
                    /// The faintest frame, from 1.
                    faint: "integer",
                ) -> (
                    /// An opacity a frame.
                    opacities: "number[]",
                )
                errors "When the mask is not the frames' size."
                scope Script since 7;

                /// How far (in pixels) each frame's picture moved from
                /// the first's: the peak of their phase correlation, to
                /// a fraction of a pixel, over the middle of the green
                /// channel less black bars. `{dark = 20}` is how bright
                /// a bar's rows and columns are at most (their mean over
                /// every frame), `{patch = 384}` the side of the middle
                /// square correlated, cut to a size the FFT is quick at.
                fn "shifts"(
                    /// `dark` and `patch`.
                    opts: "table?",
                ) -> (
                    /// An `{dx, dy}` a frame, the first `{0, 0}`.
                    shifts: "number[][]",
                )
                example r"local dx, dy = table.unpack(frames:shifts({dark = 20})[2])"
                scope Script since 7;
            },
        },
        Class {
            name: "moosub.Mask",
            scope: Scope::Script,
            since: 5,
            doc: "Some pixels of a frame, kept in Rust.",
            fields: lua_fields![scope Script since 5;
                /// Its width in pixels.
                width: "integer",
                /// Its height in pixels.
                height: "integer",
            ],
            methods: lua_api! {
                /// How many pixels are in it.
                fn "count"() -> (
                    /// The count.
                    count: "integer",
                )
                scope Script since 5;

                /// The pixels whose neighbours above, below, left and
                /// right (those inside the frame) are all in it too: the
                /// mask less its edges.
                fn "eroded"() -> (
                    /// The smaller mask.
                    mask: "moosub.Mask",
                )
                scope Script since 5;

                /// Its extent less stray pixels: percentiles of its
                /// pixels' columns and rows, interpolated as numpy's
                /// `percentile`. All nil for an empty mask.
                fn "bbox"(
                    /// The low percentile, 0 to 100.
                    low: "number",
                    /// The high percentile.
                    high: "number",
                ) -> (
                    /// The columns' low percentile.
                    left: "number?",
                    /// The rows' low percentile.
                    top: "number?",
                    /// The columns' high percentile.
                    right: "number?",
                    /// The rows' high percentile.
                    bottom: "number?",
                )
                example r"local left, top, right, bottom = mask:bbox(1, 99)"
                scope Script since 5;
            },
        },
    ],
    functions: lua_api! {
        /// The frames of the document's video shown from `start` to `end`,
        /// cut to `crop` and scaled to `size`, decoded as Python's
        /// `video_frames` decodes them (ffmpeg's `scale`, fast bilinear,
        /// the TV range), and kept for the next call.
        fn "moosub.video_frames"(
            /// The line whose span and video to read.
            line: "moosub.ScriptLine",
            /// Another span, crop, size or matrix.
            opts: "moosub.FramesOpts?",
        ) -> (
            /// The frames.
            frames: "moosub.Frames",
        )
        errors "When the document has no video, it can't be decoded, an \
               option is out of range, or the time limit runs out while \
               decoding."
        example r"local frames = moosub.video_frames(line, {size = {480, 270}})
    local means = frames:brightness()"
        scope Script since 5
        = |lua, _| Ok(Value::Function(lua.create_function(video_frames)?));
    },
};

#[cfg(test)]
mod tests {
    use super::*;
    use moosub_core::media::span_frames::SpanDecoder;

    fn mask(rows: &[&str]) -> Mask {
        Mask {
            width: rows[0].len(),
            height: rows.len(),
            set: rows
                .iter()
                .flat_map(|r| r.bytes().map(|b| b == b'#'))
                .collect(),
        }
    }

    fn rows(mask: &Mask) -> Vec<String> {
        mask.set
            .chunks(mask.width)
            .map(|row| row.iter().map(|&s| if s { '#' } else { '.' }).collect())
            .collect()
    }

    #[test]
    fn erosion_keeps_the_frames_edges_as_python_does() {
        let eroded = mask(&["###.", "###.", "####", "...."]).eroded();
        assert_eq!(rows(&eroded), ["##..", "##..", "....", "...."]);
    }

    #[test]
    fn percentiles_are_numpys() {
        // np.percentile([0, 1, 1, 5, 9], [1, 25, 50, 99]) and of 0..=99
        let counts = [1, 2, 0, 0, 0, 1, 0, 0, 0, 1];
        let got: Vec<f64> = [1.0, 25.0, 50.0, 99.0]
            .iter()
            .map(|&q| percentile(&counts, 5, q))
            .collect();
        assert_eq!(got, [0.04, 1.0, 1.0, 8.84]);
        let even = [1; 100];
        assert_eq!(percentile(&even, 100, 1.0), 0.99);
        assert_eq!(percentile(&even, 100, 99.0), 98.01);
        assert_eq!(percentile(&even, 100, 100.0), 99.0);
    }

    /// Three 2x2 frames, the `k`th with `k` red pixels and the rest
    /// a dark blue.
    struct Reds;

    impl SpanDecoder for Reds {
        fn decode(
            &self,
            _: &SpanRequest,
            _: &dyn Fn() -> bool,
        ) -> std::result::Result<Span, String> {
            let pixels = (1..=3)
                .flat_map(|k| {
                    (0..4).flat_map(move |p| if p < k { [200, 0, 0] } else { [0, 0, 30] })
                })
                .collect();
            Span::new(vec![0, 40, 80], 2, 2, pixels).ok_or_else(|| "bad".into())
        }
    }

    #[test]
    fn scripts_read_the_frames() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("v.mkv");
        std::fs::write(&video, b"x").unwrap();
        let lua = Lua::new();
        install(&lua, &SpanFrames::new(Box::new(Reds), None, 1 << 20));
        lua.globals()
            .set("video_frames", lua.create_function(video_frames).unwrap())
            .unwrap();
        lua.globals().set("video", video.to_str().unwrap()).unwrap();
        lua.load(
            r#"
            local f = video_frames({video = video, start_time = 0, end_time = 100}, {size = {2, 2}})
            assert(f.count == 3 and f.width == 2 and f.height == 2)
            assert(table.concat(f.times, ",") == "0,40,80")
            assert(table.concat(f:near_counts({190, 5, 0}, 10), ",") == "1,2,3")
            assert(table.concat(f:near_counts({190, 5, 0}, 10, {step = 2}), ",") == "1,1,1")
            assert(table.concat(f:near_counts({190, 5, 0}, 10, {frames = {3, 1}}), ",") == "3,1")
            local mask = f:mask(3, {200, 0, 0}, 0)
            assert(mask:count() == 3 and mask:eroded():count() == 1)
            local left, top, right, bottom = mask:bbox(0, 100)
            assert(left == 0 and top == 0 and right == 1 and bottom == 1)
            local r, g, b = f:mean_color_at(1, mask)
            assert(math.abs(r - 200 / 3) < 1e-4 and g == 0 and math.abs(b - 20) < 1e-4)
            assert(f:mean_colors(mask)[3][1] == 200)
            assert(f:brightness()[1] == (200 + 90) / 12)
            assert(f:brightness({channel = "b"})[3] == 7.5)
            -- frame 1 has two of the mask's three pixels blue, 230 off red
            assert(table.concat(f:distances(mask, 3), ",") == "460,230,0")
            assert(table.concat(f:projections(mask, 3, 1), ",") == "0.0,0.5,1.0")
            -- near_stats tells what the mask, bbox and mean tell, in one call
            local stats = f:near_stats({190, 5, 0}, 10, {low = 0, high = 100, min = 2})
            assert(#stats == 3 and stats[1].count == 1 and stats[1].left == nil)
            for i = 2, 3 do
                local m = f:mask(i, {190, 5, 0}, 10)
                local l, t, r2, b2 = m:bbox(0, 100)
                local r, g, b = f:mean_color_at(i, m)
                local s = stats[i]
                assert(s.count == m:count() and s.left == l and s.top == t)
                assert(s.right == r2 and s.bottom == b2 and s.r == r and s.g == g and s.b == b)
            end
            assert(f:near_stats({0, 255, 0}, 0)[1].count == 0)
            "#,
        )
        .exec()
        .unwrap();
    }

    #[test]
    fn quick_sizes_are_small_primes_times_a_power_of_two() {
        let got: Vec<usize> = [1, 2, 7, 100, 384, 450].into_iter().map(quick).collect();
        assert_eq!(got, [1, 2, 6, 96, 384, 384]);
    }

    #[test]
    fn the_window_is_numpys_hanning() {
        // np.hanning(5)
        let got = hanning(5);
        let want = [0.0, 0.5, 1.0, 0.5, 0.0];
        assert!(
            got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-12),
            "{got:?}"
        );
        assert_eq!(hanning(1), [1.0]);
    }

    /// Noise on a 96x80 picture with 8-pixel black bars at the sides,
    /// the picture moved right 3 and up 2 in the second frame.
    struct Moving;

    impl SpanDecoder for Moving {
        fn decode(
            &self,
            _: &SpanRequest,
            _: &dyn Fn() -> bool,
        ) -> std::result::Result<Span, String> {
            let noise = |x: i64, y: i64| -> u8 {
                let h = ((x * 73_856_093) ^ (y * 19_349_663)).rem_euclid(1 << 20);
                u8::try_from(40 + h % 180).unwrap()
            };
            let (w, h) = (96, 80);
            let pixels = [(0, 0), (3, -2)]
                .into_iter()
                .flat_map(|(dx, dy)| {
                    (0..h).flat_map(move |y| {
                        (0..w).flat_map(move |x| {
                            let v = if (8..w - 8).contains(&x) {
                                noise(x - dx, y - dy)
                            } else {
                                0
                            };
                            [v, v, v]
                        })
                    })
                })
                .collect();
            Span::new(vec![0, 40], 96, 80, pixels).ok_or_else(|| "bad".into())
        }
    }

    #[test]
    fn shifts_follow_the_picture() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("v.mkv");
        std::fs::write(&video, b"x").unwrap();
        let lua = Lua::new();
        install(&lua, &SpanFrames::new(Box::new(Moving), None, 1 << 20));
        lua.globals()
            .set("video_frames", lua.create_function(video_frames).unwrap())
            .unwrap();
        lua.globals().set("video", video.to_str().unwrap()).unwrap();
        let (dx, dy): (f64, f64) = lua
            .load(
                r"
                local f = video_frames({video = video, start_time = 0, end_time = 80})
                local shifts = f:shifts({dark = 20, patch = 64})
                assert(#shifts == 2 and shifts[1][1] == 0 and shifts[1][2] == 0)
                return shifts[2][1], shifts[2][2]
                ",
            )
            .eval()
            .unwrap();
        assert!(
            (dx - 3.0).abs() < 0.25 && (dy + 2.0).abs() < 0.25,
            "{dx} {dy}"
        );
    }

    #[test]
    fn without_a_decoder_the_frames_are_an_error() {
        let lua = Lua::new();
        lua.globals()
            .set("video_frames", lua.create_function(video_frames).unwrap())
            .unwrap();
        let error = lua
            .load(r#"video_frames({video = "v.mkv", start_time = 0, end_time = 1})"#)
            .exec()
            .unwrap_err();
        assert!(
            error.to_string().contains("no video decoder here"),
            "{error}"
        );
    }
}
