//! Port of `bubblesub2/media/video_frames.py`: a video's pixels for a
//! span of time, raw, for scripts (`moosub.video_frames`), cut and scaled
//! by the decoder, kept in memory for every runner and on disk for the
//! next run.
//!
//! The decoding itself is the backend's ([`SpanDecoder`], implemented by
//! moosub-ffmpeg with the filters Python hands the ffmpeg CLI), so core
//! links no C. [`SpanFrames`] is what the app shares, by cloning, between
//! the export's runner and the preview's: a least-recently-used set of
//! spans under a byte budget, a file per span under the cache dir, and
//! one decode for two runners that ask for the same span at once.
//!
//! Differences from Python: the spans are kept under the cache dir
//! (`frames/`, pruned like `postprocess/`) rather than the temporary
//! one, in a raw format of their own rather than `.npz`, and the key is
//! a sha256 fed field by field, not of a JSON dump. Python keeps the
//! last four spans in the scripts' own module (`_RECENT`); here the
//! cache is the native's, by bytes, and shared.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::script_cache::{private_dir, prune};
use crate::scripting::hex_digest;

/// The directory under the cache dir.
pub const DIR: &str = "frames";
/// Spans no run has read for this long are pruned.
pub const MAX_AGE: Duration = Duration::from_hours(14 * 24);
/// Past this, the least recently read spans on disk go first.
pub const MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// The bytes of pixels [`SpanFrames`] keeps in memory by default: a few
/// titles' worth (a 5.5 s line at 480x270 is about 51 MB).
pub const BUDGET: usize = 384 * 1024 * 1024;
/// The YCbCr matrices ffmpeg's `scale` filter takes as
/// `in_color_matrix`.
pub const MATRICES: &[&str] = &[
    "bt709",
    "bt601",
    "bt470",
    "smpte170m",
    "fcc",
    "smpte240m",
    "bt2020",
];

/// Bump when what a span file holds changes.
const FORMAT: u32 = 1;
const MAGIC: &[u8; 4] = b"VSF1";

/// Which frames to read, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpanRequest {
    /// The video file.
    pub video: PathBuf,
    /// The first time shown, in ms from the video's start (inclusive).
    pub start: i64,
    /// The end, in ms (exclusive).
    pub end: i64,
    /// Cut to `[x, y, width, height]` in the video's pixels first.
    pub crop: Option<[u32; 4]>,
    /// Then scaled to `[width, height]`.
    pub size: Option<[u32; 2]>,
    /// The YCbCr matrix, one of [`MATRICES`].
    pub matrix: &'static str,
}

impl SpanRequest {
    /// `name` as one of [`MATRICES`]; `None` when it isn't one.
    pub fn matrix(name: &str) -> Option<&'static str> {
        MATRICES.iter().copied().find(|&known| known == name)
    }
}

/// Frames of a video: when each is shown (ms, from the video's start)
/// and their pixels, RGB, `count × height × width × 3` bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    times: Vec<i64>,
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl Span {
    /// A span of `times.len()` frames of `width` × `height`; `None` when
    /// `pixels` isn't exactly their size.
    pub fn new(times: Vec<i64>, width: usize, height: usize, pixels: Vec<u8>) -> Option<Self> {
        (pixels.len()
            == times
                .len()
                .checked_mul(width)?
                .checked_mul(height)?
                .checked_mul(3)?)
        .then_some(Self {
            times,
            width,
            height,
            pixels,
        })
    }

    pub fn times(&self) -> &[i64] {
        &self.times
    }

    pub fn count(&self) -> usize {
        self.times.len()
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    /// Every frame's pixels, one after another.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Frame `index`'s pixels, rows of RGB triples.
    ///
    /// # Panics
    /// When `index` is out of range.
    pub fn frame(&self, index: usize) -> &[u8] {
        let size = self.width * self.height * 3;
        &self.pixels[index * size..(index + 1) * size]
    }

    /// What it costs to keep, in bytes.
    pub fn bytes(&self) -> usize {
        self.pixels.len() + self.times.len() * size_of::<i64>()
    }

    fn write(&self, out: &mut impl Write) -> io::Result<()> {
        out.write_all(MAGIC)?;
        for value in [self.times.len(), self.width, self.height] {
            out.write_all(&(value as u64).to_le_bytes())?;
        }
        for time in &self.times {
            out.write_all(&time.to_le_bytes())?;
        }
        out.write_all(&self.pixels)
    }

    fn read(input: &mut impl Read) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "not a span");
        let mut magic = [0; 4];
        input.read_exact(&mut magic)?;
        if &magic != MAGIC {
            return Err(invalid());
        }
        let mut word = [0; 8];
        let mut next = || -> io::Result<usize> {
            input.read_exact(&mut word)?;
            usize::try_from(u64::from_le_bytes(word)).map_err(|_| invalid())
        };
        let [count, width, height] = [next()?, next()?, next()?];
        let size = count
            .checked_mul(width)
            .and_then(|n| n.checked_mul(height))
            .and_then(|n| n.checked_mul(3))
            .filter(|&n| n <= 1 << 36)
            .ok_or_else(invalid)?;
        let mut times = Vec::with_capacity(count);
        for _ in 0..count {
            input.read_exact(&mut word)?;
            times.push(i64::from_le_bytes(word));
        }
        let mut pixels = vec![0; size];
        input.read_exact(&mut pixels)?;
        if input.read(&mut word)? != 0 {
            return Err(invalid());
        }
        Ok(Self {
            times,
            width,
            height,
            pixels,
        })
    }
}

/// What decodes spans: the media backend.
pub trait SpanDecoder: Send + Sync {
    /// The frames `request` names. `stop` says when to give up (the
    /// script's time limit), checked between frames.
    ///
    /// # Errors
    /// When the video can't be read, or `stop` said so.
    fn decode(&self, request: &SpanRequest, stop: &dyn Fn() -> bool) -> Result<Span, String>;
}

/// Spans by key, the least recently used first, and the slots of the
/// ones being made.
#[derive(Default)]
struct Kept {
    spans: VecDeque<(String, Arc<Span>)>,
    bytes: usize,
    making: HashMap<String, Arc<Mutex<()>>>,
}

struct Shared {
    decoder: Box<dyn SpanDecoder>,
    directory: Option<PathBuf>,
    budget: usize,
    kept: Mutex<Kept>,
    /// Whether the disk directory was checked (and pruned) yet, and was
    /// usable.
    disk: Mutex<Option<bool>>,
}

/// The spans scripts read, shared by every runner holding a clone.
#[derive(Clone)]
pub struct SpanFrames(Arc<Shared>);

impl std::fmt::Debug for SpanFrames {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kept = self.0.kept.lock().unwrap_or_else(PoisonError::into_inner);
        f.debug_struct("SpanFrames")
            .field("directory", &self.0.directory)
            .field("spans", &kept.spans.len())
            .field("bytes", &kept.bytes)
            .finish_non_exhaustive()
    }
}

impl SpanFrames {
    /// Spans from `decoder`, kept on disk in `directory`
    /// (`cache_dir()/frames`; `None`: memory only) and up to `budget`
    /// bytes in memory.
    pub fn new(decoder: Box<dyn SpanDecoder>, directory: Option<PathBuf>, budget: usize) -> Self {
        Self(Arc::new(Shared {
            decoder,
            directory,
            budget,
            kept: Mutex::default(),
            disk: Mutex::default(),
        }))
    }

    /// The bytes kept in memory.
    pub fn kept_bytes(&self) -> usize {
        self.kept().bytes
    }

    fn kept(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.0.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The frames `request` names: from memory, else from disk, else
    /// decoded (and kept both ways). A second caller asking for a span
    /// being decoded waits for that decode instead of starting its own.
    ///
    /// # Errors
    /// When the video can't be read or decoded, or `stop` said so.
    pub fn get(&self, request: &SpanRequest, stop: &dyn Fn() -> bool) -> Result<Arc<Span>, String> {
        let key = key(request).map_err(|e| format!("{}: {e}", request.video.display()))?;
        let slot = {
            let mut kept = self.kept();
            if let Some(span) = kept.take(&key) {
                return Ok(span);
            }
            Arc::clone(kept.making.entry(key.clone()).or_default())
        };
        let made = {
            let _making = slot.lock().unwrap_or_else(PoisonError::into_inner);
            let found = self.kept().take(&key);
            match found {
                Some(span) => Ok(span),
                None => self.make(&key, request, stop).map(|span| {
                    let span = Arc::new(span);
                    self.kept().put(&key, Arc::clone(&span), self.0.budget);
                    span
                }),
            }
        };
        let mut kept = self.kept();
        if kept
            .making
            .get(&key)
            .is_some_and(|other| Arc::ptr_eq(other, &slot) && Arc::strong_count(&slot) == 2)
        {
            kept.making.remove(&key);
        }
        made
    }

    fn make(
        &self,
        key: &str,
        request: &SpanRequest,
        stop: &dyn Fn() -> bool,
    ) -> Result<Span, String> {
        let path = self.directory().map(|dir| dir.join(format!("{key}.span")));
        if let Some(span) = path.as_deref().and_then(read_span) {
            return Ok(span);
        }
        let span = self.0.decoder.decode(request, stop)?;
        if let Some(path) = &path {
            write_span(path, &span);
        }
        Ok(span)
    }

    fn directory(&self) -> Option<&Path> {
        let directory = self.0.directory.as_deref()?;
        let mut disk = self.0.disk.lock().unwrap_or_else(PoisonError::into_inner);
        let usable = *disk.get_or_insert_with(|| {
            private_dir(directory)
                .inspect(|()| prune(directory, "span", MAX_AGE, MAX_BYTES))
                .is_ok()
        });
        usable.then_some(directory)
    }
}

impl Kept {
    /// The span kept under `key`, now the most recently used.
    fn take(&mut self, key: &str) -> Option<Arc<Span>> {
        let at = self.spans.iter().position(|(k, _)| k == key)?;
        let entry = self.spans.remove(at)?;
        let span = Arc::clone(&entry.1);
        self.spans.push_back(entry);
        Some(span)
    }

    /// Keeps `span`, dropping the least recently used past `budget`; one
    /// bigger than the whole budget isn't kept.
    fn put(&mut self, key: &str, span: Arc<Span>, budget: usize) {
        let bytes = span.bytes();
        if bytes > budget {
            return;
        }
        self.bytes += bytes;
        self.spans.push_back((key.to_owned(), span));
        while self.bytes > budget {
            let Some((_, old)) = self.spans.pop_front() else {
                break;
            };
            self.bytes -= old.bytes();
        }
    }
}

/// `request`'s key: everything the frames depend on, the video file's
/// size and modification time included, so a replaced file reads anew.
fn key(request: &SpanRequest) -> io::Result<String> {
    let info = fs::metadata(&request.video)?;
    let modified = info
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos());
    let path = std::path::absolute(&request.video)?;
    let mut hash = Sha256::new();
    hash.update(FORMAT.to_le_bytes());
    hash.update(path.as_os_str().as_encoded_bytes());
    hash.update([0]);
    hash.update(info.len().to_le_bytes());
    hash.update(modified.to_le_bytes());
    hash.update(request.start.to_le_bytes());
    hash.update(request.end.to_le_bytes());
    for part in request
        .crop
        .iter()
        .flatten()
        .chain(request.size.iter().flatten())
    {
        hash.update(part.to_le_bytes());
    }
    hash.update([
        u8::from(request.crop.is_some()),
        u8::from(request.size.is_some()),
    ]);
    hash.update(request.matrix.as_bytes());
    let digest = hex_digest(&hash.finalize());
    Ok(digest[..32].to_owned())
}

fn read_span(path: &Path) -> Option<Span> {
    let file = fs::File::open(path).ok()?;
    let span = Span::read(&mut BufReader::new(&file)).ok()?;
    // read: not stale
    let _ = file.set_modified(std::time::SystemTime::now());
    Some(span)
}

fn write_span(path: &Path, span: &Span) {
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let written = fs::File::create(&temporary)
        .and_then(|file| {
            let mut out = BufWriter::new(file);
            span.write(&mut out)?;
            out.flush()
        })
        .and_then(|()| fs::rename(&temporary, path));
    if written.is_err() {
        // a span that can't be kept is only decoded again
        let _ = fs::remove_file(&temporary);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;

    use super::*;
    use crate::test_support::TempDir;

    /// Decodes a frame per 40 ms of 2×1 pixels, each the frame's time
    /// mod 256, counting its calls.
    #[derive(Default)]
    struct Counting(Arc<AtomicUsize>);

    impl SpanDecoder for Counting {
        fn decode(&self, request: &SpanRequest, stop: &dyn Fn() -> bool) -> Result<Span, String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(20));
            if stop() {
                return Err("stopped".into());
            }
            let times: Vec<i64> = (request.start..request.end).step_by(40).collect();
            let pixels = times
                .iter()
                .flat_map(|&t| [u8::try_from(t.rem_euclid(256)).unwrap(); 6])
                .collect();
            Ok(Span::new(times, 2, 1, pixels).unwrap())
        }
    }

    fn request(video: &Path, start: i64) -> SpanRequest {
        SpanRequest {
            video: video.to_owned(),
            start,
            end: start + 400,
            crop: None,
            size: Some([2, 1]),
            matrix: "bt709",
        }
    }

    fn store(dir: Option<PathBuf>, budget: usize) -> (SpanFrames, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let decoder = Counting(Arc::clone(&calls));
        (SpanFrames::new(Box::new(decoder), dir, budget), calls)
    }

    fn video(dir: &TempDir) -> PathBuf {
        let path = dir.path().join("video.mkv");
        fs::write(&path, b"not really").unwrap();
        path
    }

    #[test]
    fn a_span_is_decoded_once_and_kept() {
        let dir = TempDir::new();
        let video = video(&dir);
        let (frames, calls) = store(None, BUDGET);
        let first = frames.get(&request(&video, 1000), &|| false).unwrap();
        let again = frames.get(&request(&video, 1000), &|| false).unwrap();
        assert!(Arc::ptr_eq(&first, &again));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            first.times(),
            &[1000, 1040, 1080, 1120, 1160, 1200, 1240, 1280, 1320, 1360]
        );
        assert_eq!(first.frame(1), &[16; 6]);
    }

    #[test]
    fn the_budget_drops_the_least_recently_used() {
        let dir = TempDir::new();
        let video = video(&dir);
        let one = 10 * 6 + 10 * 8;
        let (frames, calls) = store(None, 2 * one);
        for start in [0, 1000, 0, 2000] {
            frames.get(&request(&video, start), &|| false).unwrap();
        }
        assert_eq!(frames.kept_bytes(), 2 * one);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        // 0 was used after 1000, so 1000 went
        frames.get(&request(&video, 0), &|| false).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        frames.get(&request(&video, 1000), &|| false).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn a_span_bigger_than_the_budget_isnt_kept() {
        let dir = TempDir::new();
        let video = video(&dir);
        let (frames, calls) = store(None, 10);
        frames.get(&request(&video, 0), &|| false).unwrap();
        frames.get(&request(&video, 0), &|| false).unwrap();
        assert_eq!((frames.kept_bytes(), calls.load(Ordering::SeqCst)), (0, 2));
    }

    #[test]
    fn spans_on_disk_outlive_the_store() {
        let dir = TempDir::new();
        let video = video(&dir);
        let cache = dir.path().join("cache").join(DIR);
        let (frames, _) = store(Some(cache.clone()), BUDGET);
        let decoded = frames.get(&request(&video, 0), &|| false).unwrap();
        let (frames, calls) = store(Some(cache), BUDGET);
        let read = frames.get(&request(&video, 0), &|| false).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(decoded, read);
    }

    #[test]
    fn a_replaced_video_is_decoded_again() {
        let dir = TempDir::new();
        let video = video(&dir);
        let cache = dir.path().join(DIR);
        let (frames, calls) = store(Some(cache), 0);
        frames.get(&request(&video, 0), &|| false).unwrap();
        fs::write(&video, b"something longer").unwrap();
        frames.get(&request(&video, 0), &|| false).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_damaged_file_is_decoded_again() {
        let dir = TempDir::new();
        let video = video(&dir);
        let cache = dir.path().join(DIR);
        let (frames, calls) = store(Some(cache.clone()), 0);
        frames.get(&request(&video, 0), &|| false).unwrap();
        let file = fs::read_dir(&cache)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let bytes = fs::read(&file).unwrap();
        fs::write(&file, &bytes[..bytes.len() - 1]).unwrap();
        let span = frames.get(&request(&video, 0), &|| false).unwrap();
        assert_eq!((calls.load(Ordering::SeqCst), span.count()), (2, 10));
    }

    #[test]
    fn two_runners_asking_at_once_share_one_decode() {
        let dir = TempDir::new();
        let video = video(&dir);
        let (frames, calls) = store(None, BUDGET);
        let spans: Vec<Arc<Span>> = thread::scope(|scope| {
            let handles: Vec<_> = (0..4)
                .map(|_| scope.spawn(|| frames.get(&request(&video, 0), &|| false).unwrap()))
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(spans.windows(2).all(|w| Arc::ptr_eq(&w[0], &w[1])));
        assert!(frames.kept().making.is_empty());
    }

    #[test]
    fn a_stopped_decode_keeps_nothing() {
        let dir = TempDir::new();
        let video = video(&dir);
        let (frames, calls) = store(Some(dir.path().join(DIR)), BUDGET);
        let error = frames.get(&request(&video, 0), &|| true).unwrap_err();
        assert_eq!(error, "stopped");
        assert_eq!(frames.kept_bytes(), 0);
        frames.get(&request(&video, 0), &|| false).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_missing_video_is_an_error() {
        let dir = TempDir::new();
        let (frames, calls) = store(None, BUDGET);
        let error = frames
            .get(&request(&dir.path().join("gone.mkv"), 0), &|| false)
            .unwrap_err();
        assert!(error.contains("gone.mkv"), "{error}");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn matrices_are_ffmpegs_names() {
        assert_eq!(SpanRequest::matrix("bt709"), Some("bt709"));
        assert_eq!(SpanRequest::matrix("bt709:x=1"), None);
    }
}
