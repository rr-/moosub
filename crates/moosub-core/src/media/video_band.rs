//! The video band's per-frame colour stripes and the small thumbnails the
//! scene cuts are found from, as a [`BinCache`] with one bin per frame.
//!
//! Each frame is decoded straight to [`DECODE_WIDTH`] x [`BAND_HEIGHT`]
//! (the backend scales, as ffms2's area resizer did): the band shows only
//! the middle column, and the cuts need only a [`THUMB_HEIGHT`] x
//! [`THUMB_WIDTH`] thumbnail. The decoded picture is a borrowed
//! [`Frame`], read and dropped on the worker.
//!
//! The document-scoped video band manager is in `managers`.

use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::media::backend::{Frame, FrameFormat, MediaError, MediaSource};
use crate::media::bin_cache::{BinCache, BinStore, ComputeBin};
use crate::media::scene_changes::SceneChanges;

pub const BAND_HEIGHT: usize = 45;
pub const DECODE_WIDTH: u32 = 64;
pub const THUMB_WIDTH: usize = 16;
pub const THUMB_HEIGHT: usize = 9;
/// Bump when what the cache holds changes: an older file is rebuilt, not
/// read. (1: the middle column only, no version stored; 2: and the cut
/// thumbnails.)
pub const CACHE_VERSION: i64 = 2;
/// Find the cuts again at most this often while the band fills (an
/// episode takes ~16 ms, too much for every poll).
pub const SCENE_CHANGES_REFRESH: Duration = Duration::from_secs(1);
pub const CACHE_SUFFIX: &str = "-video-band.npz";

/// The store's layers: each frame's stripe, then its thumbnail.
pub const STRIPES: usize = 0;
pub const THUMBS: usize = 1;
pub const STRIPE_LEN: usize = BAND_HEIGHT * 3;
pub const THUMB_LEN: usize = THUMB_HEIGHT * THUMB_WIDTH * 3;
const LAYERS: &[(&str, &[usize])] = &[
    ("data", &[BAND_HEIGHT, 3]),
    ("thumbs", &[THUMB_HEIGHT, THUMB_WIDTH, 3]),
];

/// An empty band store for `n_frames` frames.
pub fn store(n_frames: usize) -> BinStore {
    BinStore::new(n_frames, LAYERS, Some(CACHE_VERSION))
}

#[expect(
    clippy::cast_precision_loss,
    reason = "picture sizes are far below 2^52"
)]
/// numpy's `linspace(start, stop, num)`: `start + i * step`, with the last
/// point exactly `stop`.
fn linspace(start: f64, stop: f64, num: usize, i: usize) -> f64 {
    if i + 1 == num {
        return stop;
    }
    start + i as f64 * ((stop - start) / (num - 1) as f64)
}

/// `frame`'s middle column at [`BAND_HEIGHT`] evenly spaced rows, into
/// `out` ([`STRIPE_LEN`] bytes).
pub fn stripe(frame: &Frame<'_>, out: &mut [u8]) {
    let last = f64::from(frame.height.saturating_sub(1));
    for (i, pixel) in out.as_chunks_mut::<3>().0.iter_mut().enumerate() {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a row index, truncated as numpy's astype(int)"
        )]
        let row = linspace(0.0, last, BAND_HEIGHT, i) as u32;
        *pixel = frame.pixel(frame.width / 2, row);
    }
}

/// Block edges along a side of `len` pixels split into `blocks`, as
/// numpy's `linspace(0, len, blocks + 1).round()`.
fn edges<const N: usize>(len: u32) -> [usize; N] {
    std::array::from_fn(|i| {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a pixel index within the picture"
        )]
        let edge = linspace(0.0, f64::from(len), N, i).round_ties_even() as usize;
        edge
    })
}

/// `frame` as [`THUMB_HEIGHT`] x [`THUMB_WIDTH`] block means into `out`
/// ([`THUMB_LEN`] bytes); `false` when it is too small for one.
pub fn thumbnail(frame: &Frame<'_>, out: &mut [u8]) -> bool {
    if (frame.height as usize) < THUMB_HEIGHT || (frame.width as usize) < THUMB_WIDTH {
        return false;
    }
    let rows: [usize; THUMB_HEIGHT + 1] = edges(frame.height);
    let cols: [usize; THUMB_WIDTH + 1] = edges(frame.width);
    for (by, block_row) in out
        .as_chunks_mut::<{ THUMB_WIDTH * 3 }>()
        .0
        .iter_mut()
        .enumerate()
    {
        for (bx, block) in block_row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let mut sum = [0u32; 3];
            for y in rows[by]..rows[by + 1] {
                let row = frame.row(u32::try_from(y).expect("within the frame"));
                for pixel in row[cols[bx] * 3..cols[bx + 1] * 3].as_chunks::<3>().0 {
                    for (total, &value) in sum.iter_mut().zip(pixel) {
                        *total += u32::from(value);
                    }
                }
            }
            let area = (rows[by + 1] - rows[by]) * (cols[bx + 1] - cols[bx]);
            #[expect(
                clippy::cast_precision_loss,
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a mean of bytes, rounded as numpy's rint"
            )]
            for (value, total) in block.iter_mut().zip(sum) {
                *value = (f64::from(total) / area as f64).round_ties_even() as u8;
            }
        }
    }
    true
}

/// Fills band bins from the video of a source.
#[derive(Debug)]
pub struct VideoBandBins<S> {
    source: S,
}

impl<S: MediaSource> VideoBandBins<S> {
    pub const fn new(source: S) -> Self {
        Self { source }
    }

    pub fn n_frames(&self) -> usize {
        self.source
            .info()
            .video
            .as_ref()
            .map_or(0, |video| video.timecodes_ms.len())
    }

    /// A band cache saved to `file`, opening the media with `open` on its
    /// worker; returns at once (see [`BinCache::spawn`]).
    pub fn spawn(
        open: impl FnOnce() -> Result<S, MediaError> + Send + 'static,
        file: Option<PathBuf>,
    ) -> io::Result<BinCache>
    where
        S: 'static,
    {
        BinCache::spawn(file, move || {
            let bins = Self::new(open()?);
            Ok((store(bins.n_frames()), bins))
        })
    }
}

impl<S: MediaSource> ComputeBin for VideoBandBins<S> {
    fn compute(&mut self, bin: usize, parts: &mut [Vec<u8>]) {
        let format = FrameFormat {
            size: Some((DECODE_WIDTH, u32::try_from(BAND_HEIGHT).expect("small"))),
        };
        // a frame that fails to decode is left black, as in Python
        let Ok(frame) = self.source.frame(bin, format) else {
            return;
        };
        let [stripes, thumbs] = parts else {
            return;
        };
        if !thumbnail(&frame, thumbs) {
            return;
        }
        stripe(&frame, stripes);
    }
}

/// A band cache and the cuts found in it so far.
#[derive(Debug)]
pub struct VideoBand {
    cache: BinCache,
    finder: SceneChanges,
    cuts: Vec<usize>,
    /// Frames computed when the cuts were found, and when.
    found: Option<(usize, Instant)>,
    pub refresh: Duration,
}

impl VideoBand {
    pub fn new(cache: BinCache) -> Self {
        Self {
            cache,
            finder: SceneChanges::new(),
            cuts: Vec::new(),
            found: None,
            refresh: SCENE_CHANGES_REFRESH,
        }
    }

    /// Stop the cache's worker and wait for it to save.
    pub fn stop(&mut self) {
        self.cache.stop();
    }

    pub const fn cache(&self) -> &BinCache {
        &self.cache
    }

    pub fn n_frames(&self) -> usize {
        self.cache.n_bins().unwrap_or(0)
    }

    /// Put the frames `first..=last` ahead of the sweep.
    pub fn request_frames(&self, first: usize, last: usize) {
        self.cache.request_range(first, last);
    }

    /// The stripes of `frames` (clamped to the last frame) into
    /// `stripes`, [`STRIPE_LEN`] bytes each, zeros where not computed, and
    /// which are into `computed`: one lock for a whole view.
    pub fn stripes(&self, frames: &[usize], stripes: &mut Vec<u8>, computed: &mut Vec<bool>) {
        stripes.clear();
        computed.clear();
        self.cache.with_store(|store| {
            let Some(last) = store.n_bins().checked_sub(1) else {
                return;
            };
            let data = store.layer(STRIPES).data();
            for &frame in frames {
                let frame = frame.min(last);
                stripes.extend_from_slice(&data[frame * STRIPE_LEN..(frame + 1) * STRIPE_LEN]);
                computed.push(store.computed()[frame]);
            }
        });
    }

    /// The frames that start a new shot among those computed so far;
    /// found again once more are, but at most every `refresh` until the
    /// band is complete, when the last ones are found at once. The search
    /// reads the thumbnails in place under the store's read lock, which
    /// holds back only the worker's next store.
    pub fn scene_change_frames(&mut self) -> &[usize] {
        let Some((done, complete)) = self
            .cache
            .with_store(|store| (store.done(), store.complete()))
        else {
            return &[];
        };
        let now = Instant::now();
        if let Some((found_at, when)) = self.found
            && (done == found_at || (!complete && now.duration_since(when) < self.refresh))
        {
            return &self.cuts;
        }
        let (finder, cuts) = (&mut self.finder, &mut self.cuts);
        self.cache.with_store(|store| {
            finder.find(
                store.layer(THUMBS).data(),
                THUMB_LEN,
                store.computed(),
                cuts,
            );
        });
        self.found = Some((done, now));
        &self.cuts
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::media::backend::MediaBackend;
    use crate::test_support::TempDir;
    use crate::test_support::fake_media::{FakeBackend, frame_pixel};

    fn frame(width: u32, height: u32, data: &[u8]) -> Frame<'_> {
        Frame {
            width,
            height,
            stride: width as usize * 3,
            data,
        }
    }

    #[test]
    fn a_thumbnail_is_the_mean_of_each_block() {
        let (width, height) = (DECODE_WIDTH as usize, BAND_HEIGHT);
        let mut data = vec![0u8; width * height * 3];
        let mut paint = |rows: std::ops::Range<usize>, cols: std::ops::Range<usize>, v| {
            for y in rows {
                data[(y * width + cols.start) * 3..(y * width + cols.end) * 3].fill(v);
            }
        };
        paint(0..5, 0..4, 200); // exactly the top left block
        paint(5..10, 0..2, 100); // half of the next one down
        let mut thumb = [0; THUMB_LEN];
        assert!(thumbnail(&frame(64, 45, &data), &mut thumb));
        assert_eq!(thumb[..3], [200; 3]);
        assert_eq!(thumb[THUMB_WIDTH * 3..][..3], [50; 3]);
        let total: u32 = thumb.iter().map(|&b| u32::from(b)).sum();
        assert_eq!(total, (200 + 50) * 3);
    }

    #[test]
    fn a_frame_too_small_has_no_thumbnail() {
        let data = [0; 8 * 8 * 3];
        assert!(!thumbnail(&frame(8, 8, &data), &mut [0; THUMB_LEN]));
    }

    #[test]
    fn a_stripe_is_the_middle_column() {
        let mut data = vec![0u8; 64 * 45 * 3];
        for y in 0..45 {
            data[(y * 64 + 32) * 3] = u8::try_from(y).unwrap();
        }
        let mut out = [0; STRIPE_LEN];
        stripe(&frame(64, 45, &data), &mut out);
        let reds: Vec<u8> = out.chunks(3).map(|pixel| pixel[0]).collect();
        assert_eq!(reds, (0..45).collect::<Vec<u8>>());
    }

    fn spawn(frames: usize, file: Option<PathBuf>) -> BinCache {
        let backend = FakeBackend {
            frames,
            ..FakeBackend::default()
        };
        VideoBandBins::spawn(move || backend.open(Path::new("a.mkv")), file).unwrap()
    }

    #[test]
    fn the_cache_fills_every_frame_and_saves_its_version() {
        let dir = TempDir::new();
        let file = dir.path().join("a-video-band.npz");
        let mut cache = spawn(6, Some(file.clone()));
        cache.wait();
        assert_eq!(cache.n_bins(), Some(6));
        assert!(cache.complete());
        let first = cache.with_bin(STRIPES, 1, |stripe| [stripe[0], stripe[1], stripe[2]]);
        assert_eq!(first, Some(frame_pixel(1, 0)));
        let mut again = store(6);
        assert!(again.load(&file).unwrap(), "a version 2 file");
    }

    #[test]
    fn a_cache_of_an_older_version_is_rebuilt() {
        let dir = TempDir::new();
        let file = dir.path().join("a-video-band.npz");
        // what version 1 saved: the band and which frames, no thumbnails
        let mut old = BinStore::new(3, &[("data", &[BAND_HEIGHT, 3])], None);
        old.store(1, &[vec![77; STRIPE_LEN]]);
        old.save(&file).unwrap();
        let mut cache = spawn(3, Some(file.clone()));
        cache.wait();
        let red = cache.with_bin(STRIPES, 1, |stripe| stripe[0]);
        assert_eq!(red, Some(frame_pixel(1, 0)[0]));
        assert!(store(3).load(&file).unwrap(), "saved at this version");
    }

    #[test]
    fn stripes_read_many_frames_at_once() {
        let mut cache = spawn(5, None);
        cache.wait();
        let band = VideoBand::new(cache);
        let (mut stripes, mut computed) = (Vec::new(), Vec::new());
        band.stripes(&[0, 4, 4, 9], &mut stripes, &mut computed);
        assert_eq!(stripes.len(), 4 * STRIPE_LEN);
        assert_eq!(computed, [true; 4]);
        // an index past the end reads the last frame
        assert_eq!(
            stripes[3 * STRIPE_LEN..],
            stripes[STRIPE_LEN..2 * STRIPE_LEN]
        );
    }

    #[test]
    fn scene_changes_are_found_again_only_now_and_then() {
        let mut cache = spawn(30, None);
        cache.wait();
        let mut band = VideoBand::new(cache);
        let cuts = band.scene_change_frames().to_vec();
        let (done, when) = band.found.unwrap();
        assert_eq!(done, 30);
        // nothing new: kept, without searching again
        assert_eq!(band.scene_change_frames(), cuts);
        assert_eq!(band.found.unwrap().1, when);
        // as if more came in as the band completed: found at once, even
        // within `refresh` of the last search
        band.found = Some((29, when));
        band.scene_change_frames();
        assert_eq!(band.found.unwrap().0, 30);
        assert_ne!(band.found.unwrap().1, when, "searched again");
    }
}
