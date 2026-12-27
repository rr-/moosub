//! Port of `bubblesub2/media/spectrogram.py`, without its GPU and widget
//! parts: the FFT magnitude grid, log-scaled and normalised, and the
//! bins a [`BinCache`] keeps of it.
//!
//! numpy computes every window's spectrum into one (width x bins) array;
//! here each window's spectrum is folded into the grid's column as soon
//! as it is computed, so a 5 s bin needs one window of scratch instead of
//! tens of megabytes, and [`Spectrogram`] keeps all of it between bins.

use std::fmt;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

use crate::media::backend::{AudioFormat, MediaError, MediaSource};
use crate::media::bin_cache::{BinCache, BinStore, ComputeBin, Notify};

pub const BIN_DURATION_MS: i64 = 5000;
pub const BIN_OVERLAP_MS: i64 = 250;
pub const BIN_HEIGHT_PX: usize = 256;
/// 5 ms a column.
pub const BIN_COLUMN_DENSITY_PER_SEC: i64 = 200;
pub const CORE_COLUMNS_PER_BIN: usize = 1000;
pub const OVERLAP_COLUMNS: usize = 50;

/// The store's one layer, as bubblesub2 names it.
pub const LAYER: &str = "data";

/// The cache file suffix for audio track `track` (from 1).
///
/// The bins are bubblesub2's: each one normalised on its own, with no
/// `version` array, so both editors load each other's caches. A
/// different byte format (the spectro spike's absolute dBFS bytes, say)
/// must change this suffix or set a store version; under the same name
/// and shape, each editor would load the other's bins and draw them
/// wrong.
pub fn cache_suffix(track: u32) -> String {
    if track == 1 {
        "-spectrogram.npz".to_owned()
    } else {
        format!("-a{track}-spectrogram.npz")
    }
}

/// How many bins cover `duration_ms`; at least one.
pub fn bin_count(duration_ms: i64) -> usize {
    let bins = ((duration_ms.max(0) + BIN_DURATION_MS - 1) / BIN_DURATION_MS).max(1);
    usize::try_from(bins).expect("a positive count")
}

/// The bins covering `start_ms..=end_ms`, for a viewport's request.
pub fn viewport_bins(start_ms: i64, end_ms: i64) -> (usize, usize) {
    let bin = |ms: i64| usize::try_from(ms.max(0) / BIN_DURATION_MS).expect("not negative");
    (bin(start_ms), bin(end_ms))
}

/// A bin's size in pixels: `core` columns shown, `overlap` more either
/// side computed so its edges match its neighbours'.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Geometry {
    pub height: usize,
    pub core: usize,
    pub overlap: usize,
}

impl Default for Geometry {
    fn default() -> Self {
        Self {
            height: BIN_HEIGHT_PX,
            core: CORE_COLUMNS_PER_BIN,
            overlap: OVERLAP_COLUMNS,
        }
    }
}

impl Geometry {
    pub const fn bin_shape(&self) -> [usize; 2] {
        [self.height, self.core]
    }
}

/// Spectrogram scratch: FFT plans and buffers, kept between grids.
pub struct Spectrogram {
    planner: FftPlanner<f32>,
    plan: Option<Arc<dyn Fft<f32>>>,
    window: Vec<f32>,
    segment: Vec<Complex<f32>>,
    fft_scratch: Vec<Complex<f32>>,
    cumsum: Vec<f32>,
    edges: Vec<(usize, usize)>,
    grid: Vec<f32>,
    sorted: Vec<f32>,
}

impl fmt::Debug for Spectrogram {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Spectrogram")
            .field("window", &self.window.len())
            .field("grid", &self.grid.len())
            .finish_non_exhaustive()
    }
}

impl Default for Spectrogram {
    fn default() -> Self {
        Self::new()
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "window sizes and indices stay far below 2^24"
)]
fn hanning(size: usize, out: &mut Vec<f32>) {
    out.clear();
    let last = (size - 1) as f64;
    out.extend((0..size).map(|n| {
        #[expect(clippy::cast_possible_truncation, reason = "numpy casts it to f32")]
        let value = (0.5 - 0.5 * (std::f64::consts::TAU * n as f64 / last).cos()) as f32;
        value
    }));
}

/// The value at fraction `q` of `values`, linearly interpolated, as
/// `np.percentile`'s default; reorders `values`.
fn percentile(values: &mut [f32], q: f64) -> f32 {
    #[expect(clippy::cast_precision_loss, reason = "grids are far below 2^52")]
    let rank = q * (values.len() - 1) as f64;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "rank is in 0..len"
    )]
    let below = rank.floor() as usize;
    let (_, &mut low, above) = values.select_nth_unstable_by(below, f32::total_cmp);
    let high = above.iter().copied().fold(f32::INFINITY, f32::min);
    #[expect(clippy::cast_possible_truncation, reason = "a fraction")]
    let frac = (rank - rank.floor()) as f32;
    if frac == 0.0 {
        low
    } else {
        low + (high - low) * frac
    }
}

impl Spectrogram {
    pub fn new() -> Self {
        Self {
            planner: FftPlanner::new(),
            plan: None,
            window: Vec::new(),
            segment: Vec::new(),
            fft_scratch: Vec::new(),
            cumsum: Vec::new(),
            edges: Vec::new(),
            grid: Vec::new(),
            sorted: Vec::new(),
        }
    }

    fn plan(&mut self, size: usize) -> Arc<dyn Fft<f32>> {
        if let Some(plan) = self.plan.as_ref().filter(|plan| plan.len() == size) {
            return Arc::clone(plan);
        }
        let plan = self.planner.plan_fft_forward(size);
        hanning(size, &mut self.window);
        self.fft_scratch
            .resize(plan.get_inplace_scratch_len(), Complex::default());
        self.plan = Some(Arc::clone(&plan));
        plan
    }

    /// The FFT magnitude grid of mono `samples`, log-scaled and
    /// normalised to 0..=1, row-major with `height` rows of `width`
    /// columns, row 0 the highest frequencies. `None` when there isn't
    /// enough signal for one (the caller draws a blank bin).
    pub fn grid(&mut self, samples: &[f32], width: usize, height: usize) -> Option<&[f32]> {
        let n = samples.len();
        if width == 0 || height == 0 || n < 8 {
            return None;
        }
        let raw = (n / width).max(1);
        let size = 1_usize << raw.bit_width().clamp(12, 13);
        let hop = (n.saturating_sub(size) / (width - 1).max(1)).max(1);
        let plan = self.plan(size);
        let n_bins = size / 2;
        self.band_edges(n_bins, height);
        self.grid.clear();
        self.grid.resize(width * height, 0.0);
        self.cumsum.resize(n_bins + 1, 0.0);
        for column in 0..width {
            let start = (column * hop).min(n.saturating_sub(size));
            self.segment.clear();
            self.segment.extend((0..size).map(|i| {
                let sample = samples.get(start + i).copied().unwrap_or(0.0);
                Complex::new(sample * self.window[i], 0.0)
            }));
            plan.process_with_scratch(&mut self.segment, &mut self.fft_scratch);
            let mut total = 0.0;
            for (k, value) in self.segment[1..=n_bins].iter().enumerate() {
                total += value.norm();
                self.cumsum[k + 1] = total;
            }
            for (row, &(lo, hi)) in self.edges.iter().enumerate() {
                #[expect(clippy::cast_precision_loss, reason = "band widths are small")]
                let count = (hi - lo).max(1) as f32;
                let value = (self.cumsum[hi] - self.cumsum[lo]) / count;
                self.grid[(height - 1 - row) * width + column] = value;
            }
        }
        let max = self.grid.iter().copied().fold(0.0, f32::max);
        if max <= 0.0 {
            return None;
        }
        let log_max = max.ln_1p();
        for value in &mut self.grid {
            *value = value.ln_1p() / log_max;
        }
        self.sorted.clear();
        self.sorted.extend_from_slice(&self.grid);
        let floor = percentile(&mut self.sorted, 0.5);
        let ceiling = self.grid.iter().copied().fold(f32::MIN, f32::max);
        for value in &mut self.grid {
            *value = if ceiling > floor {
                ((*value - floor) / (ceiling - floor)).clamp(0.0, 1.0)
            } else {
                0.0
            };
        }
        Some(&self.grid)
    }

    /// Each row's FFT bins `lo..hi`, spaced logarithmically.
    fn band_edges(&mut self, bins: usize, height: usize) {
        #[expect(clippy::cast_precision_loss, reason = "small counts")]
        let edge = |i: usize| {
            let value = (bins as f64)
                .powf(i as f64 / height as f64)
                .round_ties_even();
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "1 <= value <= bins"
            )]
            let value = value as usize;
            value.clamp(1, bins)
        };
        self.edges.clear();
        self.edges.extend((0..height).map(|i| {
            let lo = edge(i);
            (lo, edge(i + 1).max(lo + 1).min(bins))
        }));
    }
}

/// Fills spectrogram bins from an audio track of `source`.
#[derive(Debug)]
pub struct SpectrogramBins<S> {
    source: S,
    track: u32,
    format: AudioFormat,
    geometry: Geometry,
    spectrogram: Spectrogram,
    padded: Vec<f32>,
}

impl<S: MediaSource> SpectrogramBins<S> {
    pub fn new(source: S, track: u32, geometry: Geometry) -> Result<Self, MediaError> {
        let format = source.audio_format(track)?;
        Ok(Self {
            source,
            track,
            format,
            geometry,
            spectrogram: Spectrogram::new(),
            padded: Vec::new(),
        })
    }

    /// A cache of track `track`'s bins, saved to `file`, that opens the
    /// media with `open` on its own worker: this returns at once, and the
    /// cache reports when it is ready (see [`BinCache::spawn`]).
    pub fn spawn(
        open: impl FnOnce() -> Result<S, MediaError> + Send + 'static,
        track: u32,
        geometry: Geometry,
        file: Option<PathBuf>,
        notify: Option<Notify>,
    ) -> io::Result<BinCache>
    where
        S: 'static,
    {
        BinCache::spawn_notifying(
            file,
            move || {
                let bins = Self::new(open()?, track, geometry)?;
                let store = BinStore::new(bins.n_bins(), &[(LAYER, &geometry.bin_shape())], None);
                Ok((store, bins))
            },
            notify,
        )
    }

    pub fn n_bins(&self) -> usize {
        bin_count(self.format.max_time_ms)
    }

    pub const fn geometry(&self) -> Geometry {
        self.geometry
    }

    /// Audio for `start_ms..end_ms`, zero-padded past the file's ends:
    /// padding (not fewer samples at the same width) keeps every bin's
    /// column pitch the same, since the grid's window and hop come from
    /// samples per column.
    fn padded_samples(&mut self, start_ms: i64, end_ms: i64) -> Result<(), MediaError> {
        self.padded.clear();
        let rate = f64::from(self.format.sample_rate);
        if rate <= 0.0 {
            return Ok(());
        }
        let duration = self.format.max_time_ms.max(0);
        let (start, end) = (start_ms.max(0), end_ms.min(duration));
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "silences are short and not negative"
        )]
        let silence = |ms: i64| (ms.max(0) as f64 * rate / 1000.0).round_ties_even() as usize;
        let (lead, trail) = (silence(start - start_ms), silence(end_ms - end));
        // one buffer: the leading silence, the samples appended after it,
        // then the trailing silence
        self.padded.resize(lead, 0.0);
        if end > start {
            self.source
                .decode_audio(self.track, start..end, &mut self.padded)?;
        }
        self.padded.resize(self.padded.len() + trail, 0.0);
        Ok(())
    }
}

impl<S: MediaSource> ComputeBin for SpectrogramBins<S> {
    fn compute(&mut self, bin: usize, parts: &mut [Vec<u8>]) {
        let start = i64::try_from(bin).expect("bins fit i64") * BIN_DURATION_MS;
        if self
            .padded_samples(
                start - BIN_OVERLAP_MS,
                start + BIN_DURATION_MS + BIN_OVERLAP_MS,
            )
            .is_err()
        {
            return; // left blank, as a bin without signal
        }
        let Geometry {
            height,
            core,
            overlap,
        } = self.geometry;
        let width = core + 2 * overlap;
        let Some(grid) = self.spectrogram.grid(&self.padded, width, height) else {
            return;
        };
        for (row, out) in grid
            .chunks_exact(width)
            .zip(parts[0].chunks_exact_mut(core))
        {
            for (pixel, &value) in out.iter_mut().zip(&row[overlap..overlap + core]) {
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "clamped to 0..=255, truncated as numpy's astype"
                )]
                let byte = (value * 255.0).clamp(0.0, 255.0) as u8;
                *pixel = byte;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::media::backend::MediaBackend;
    use crate::test_support::fake_media::FakeBackend;

    /// Small bins, as the Python tests shrink them: the window floors at
    /// 4096 samples, so the column count is what costs time.
    const SMALL: Geometry = Geometry {
        height: 16,
        core: 40,
        overlap: 4,
    };

    /// A deterministic noise, standing in for numpy's normal samples.
    fn noise(n: usize) -> Vec<f32> {
        let mut state = 0x2545_f491_u32;
        (0..n)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                #[expect(clippy::cast_precision_loss, reason = "test noise")]
                let value = state as f32 / u32::MAX as f32 - 0.5;
                value
            })
            .collect()
    }

    #[test]
    fn a_grid_is_normalised_and_shaped() {
        let mut spectrogram = Spectrogram::new();
        let grid = spectrogram.grid(&noise(20_000), 64, 32).unwrap();
        assert_eq!(grid.len(), 32 * 64);
        assert!(grid.iter().all(|v| (0.0..=1.0).contains(v)));
        assert!(grid.iter().any(|&v| v > 0.99));
    }

    #[test]
    fn no_grid_without_enough_signal_or_size() {
        let mut spectrogram = Spectrogram::new();
        assert!(spectrogram.grid(&[], 64, 32).is_none());
        assert!(spectrogram.grid(&[0.5; 4], 64, 32).is_none());
        assert!(spectrogram.grid(&noise(100), 0, 32).is_none());
        assert!(spectrogram.grid(&noise(100), 64, 0).is_none());
        assert!(
            spectrogram.grid(&vec![0.0; 20_000], 64, 32).is_none(),
            "silence"
        );
    }

    #[test]
    fn a_tone_lights_its_own_band() {
        let tone: Vec<f32> = (0..20_000)
            .map(|i| {
                #[expect(clippy::cast_precision_loss, reason = "test signal")]
                let t = i as f32 / 8000.0;
                (std::f32::consts::TAU * 1000.0 * t).sin()
            })
            .collect();
        let mut spectrogram = Spectrogram::new();
        let grid = spectrogram.grid(&tone, 8, 32).unwrap();
        let row_of_max = grid
            .as_chunks::<8>()
            .0
            .iter()
            .map(|row| row.iter().sum::<f32>())
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap()
            .0;
        // 1 kHz of 4 kHz is a quarter of the bins: log-spaced rows put it
        // in the top third, far from the lowest rows
        assert!(row_of_max < 12, "{row_of_max}");
    }

    #[test]
    fn percentiles_interpolate_as_numpys() {
        assert!((percentile(&mut [4.0, 1.0, 3.0, 2.0], 0.5) - 2.5).abs() < 1e-6);
        assert!((percentile(&mut [3.0, 1.0, 2.0], 0.5) - 2.0).abs() < 1e-6);
    }

    #[test]
    fn bins_and_cache_names_follow_the_duration_and_track() {
        assert_eq!(bin_count(27_000), 6);
        assert_eq!(bin_count(0), 1);
        assert_eq!(viewport_bins(-10, 10_001), (0, 2));
        assert_eq!(cache_suffix(1), "-spectrogram.npz");
        assert_eq!(cache_suffix(2), "-a2-spectrogram.npz");
    }

    fn bins(duration_ms: i64) -> SpectrogramBins<crate::test_support::fake_media::FakeSource> {
        let backend = FakeBackend {
            duration_ms,
            ..FakeBackend::default()
        };
        SpectrogramBins::new(backend.open(Path::new("a.mkv")).unwrap(), 1, SMALL).unwrap()
    }

    #[test]
    fn every_bin_has_the_same_shape_edges_included() {
        let mut bins = bins(12_000);
        assert_eq!(bins.n_bins(), 3);
        let store = BinStore::new(bins.n_bins(), &[(LAYER, &[16, 40])], None);
        let cache = BinCache::new(store);
        let mut parts = Vec::new();
        while cache.fill_next(&mut bins, &mut parts) {}
        for bin in 0..3 {
            let len = cache.with_bin(0, bin, <[u8]>::len);
            assert_eq!(len, Some(16 * 40));
        }
        assert!(cache.with_bin(0, 3, |_| ()).is_none());
    }

    #[test]
    fn edges_are_padded_with_silence() {
        let mut bins = bins(12_000);
        bins.padded_samples(-250, 5250).unwrap();
        assert_eq!(bins.padded.len(), 5500 * 8);
        assert!(bins.padded[..2000].iter().all(|&s| s == 0.0));
        bins.padded_samples(9750, 15_250).unwrap();
        assert_eq!(bins.padded.len(), 5500 * 8);
        assert!(bins.padded[2250 * 8..].iter().all(|&s| s == 0.0));
    }

    #[test]
    fn a_viewport_request_is_filled_before_the_sweep() {
        let mut bins = bins(200_000);
        let cache = BinCache::new(BinStore::new(bins.n_bins(), &[(LAYER, &[16, 40])], None));
        let (first, last) = viewport_bins(20 * BIN_DURATION_MS, 20 * BIN_DURATION_MS + 1000);
        cache.request_range(first, last);
        let mut parts = Vec::new();
        cache.fill_next(&mut bins, &mut parts);
        assert!(cache.with_bin(0, 20, |_| ()).is_some());
        assert!(cache.with_bin(0, 0, |_| ()).is_none());
    }

    #[test]
    fn spawn_opens_the_media_on_the_worker() {
        let dir = crate::test_support::TempDir::new();
        let file = dir.path().join("a-spectrogram.npz");
        let backend = FakeBackend {
            duration_ms: 12_000,
            ..FakeBackend::default()
        };
        let worker = std::thread::current().id();
        let notifications = Arc::new(AtomicUsize::new(0));
        let notified = Arc::clone(&notifications);
        let mut cache = SpectrogramBins::spawn(
            move || {
                assert_ne!(std::thread::current().id(), worker);
                backend.open(Path::new("a.mkv"))
            },
            1,
            SMALL,
            Some(file.clone()),
            Some(Box::new(move || {
                notified.fetch_add(1, Ordering::Relaxed);
            })),
        )
        .unwrap();
        cache.wait();
        assert_eq!(cache.n_bins(), Some(3));
        assert!(cache.complete());
        assert!(
            notifications.load(Ordering::Relaxed) > 0,
            "the worker woke us"
        );
        assert!(file.exists());
    }
}
