//! The packet index ffms2 builds before it decodes anything: each video
//! frame's presentation time and which frames are keyframes, and how
//! far each audio stream runs. One demux pass, no decoding.
//!
//! Frame `n` is the `n`th frame in presentation order, as in ffms2, so
//! the times are sorted; they are the packets' own timestamps (the
//! decode timestamp where a container has no presentation one), not
//! shifted to start at 0.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, TryLockError};
use std::thread;
use std::time::{Duration, SystemTime};

use ff::Rational;
use ff::format::context::Input;
use ff::media::Type;
use ffmpeg_next as ff;

use crate::demux;

/// Video frame times, in the stream's time base and in ms.
#[derive(Debug, Clone)]
pub(crate) struct VideoIndex {
    pub(crate) stream: usize,
    pub(crate) time_base: Rational,
    /// Each frame's timestamp, ascending.
    pub(crate) pts: Vec<i64>,
    /// The keyframes' timestamps, ascending.
    pub(crate) keyframe_pts: Vec<i64>,
    pub(crate) timecodes_ms: Arc<[i64]>,
    pub(crate) keyframes_ms: Arc<[i64]>,
}

impl VideoIndex {
    /// The latest keyframe at or before `pts`, skipping `back` more; the
    /// first keyframe when there is none that early.
    pub(crate) fn keyframe_at_or_before(&self, pts: i64, back: usize) -> Option<i64> {
        let at = self.keyframe_pts.partition_point(|&key| key <= pts);
        let at = at.saturating_sub(1 + back);
        self.keyframe_pts.get(at).copied()
    }
}

/// How far an audio stream's packets run, in its time base.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AudioSpan {
    pub(crate) stream: usize,
    pub(crate) time_base: Rational,
    pub(crate) first_pts: i64,
    pub(crate) end_pts: i64,
}

/// What one pass over a file's packets found.
#[derive(Debug, Clone)]
pub(crate) struct Index {
    pub(crate) video: Option<VideoIndex>,
    /// One per audio stream, in stream order.
    pub(crate) audio: Vec<AudioSpan>,
}

/// An [`Index`] with its video part behind an `Arc`, which the decoders
/// share, and which [`shared`] hands to every opener of the same file.
#[derive(Debug, Clone)]
pub(crate) struct SharedIndex {
    pub(crate) video: Option<Arc<VideoIndex>>,
    pub(crate) audio: Vec<AudioSpan>,
}

impl From<Index> for SharedIndex {
    fn from(index: Index) -> Self {
        Self {
            video: index.video.map(Arc::new),
            audio: index.audio,
        }
    }
}

/// A file as the cache tells it apart: path, modification time, size.
type Key = (PathBuf, SystemTime, u64);

/// How many files' indexes are kept; the band, the track list, the
/// player and the scan open the same one, one at a time or in a burst. They stay for
/// the life of the process, even after the video closes: about a
/// megabyte for an episode, so two files cost little.
const KEPT: usize = 2;

/// How often a waiter looks at whether the build is done and whether
/// it is cancelled itself.
const WAIT: Duration = Duration::from_millis(10);

type Slot = Arc<Mutex<Option<SharedIndex>>>;

static CACHE: Mutex<Vec<(Key, Slot)>> = Mutex::new(Vec::new());

fn key_of(path: &Path) -> Option<Key> {
    let meta = fs::metadata(path).ok()?;
    Some((path.to_owned(), meta.modified().ok()?, meta.len()))
}

/// The index of `path`, from `build` the first time and shared after,
/// as long as the file's modification time and size stay. An opener that
/// arrives while another one builds waits and takes its result, or
/// gives up with `Exit` once its own `cancelled` says so. A build that
/// fails or is cancelled leaves nothing, so the next opener builds.
pub(crate) fn shared(
    path: &Path,
    cancelled: impl Fn() -> bool,
    build: impl FnOnce() -> Result<Index, ff::Error>,
) -> Result<SharedIndex, ff::Error> {
    let Some(key) = key_of(path) else {
        return build().map(SharedIndex::from);
    };
    let slot = {
        let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = cache.iter().position(|(kept, _)| *kept == key) {
            let entry = cache.remove(at);
            cache.insert(0, entry);
        } else {
            cache.insert(0, (key, Slot::default()));
            cache.truncate(KEPT);
        }
        Arc::clone(&cache[0].1)
    };
    let mut slot = loop {
        match slot.try_lock() {
            Ok(slot) => break slot,
            Err(TryLockError::Poisoned(poisoned)) => break poisoned.into_inner(),
            Err(TryLockError::WouldBlock) if cancelled() => return Err(ff::Error::Exit),
            Err(TryLockError::WouldBlock) => thread::sleep(WAIT),
        }
    };
    if let Some(index) = &*slot {
        return Ok(index.clone());
    }
    let index = SharedIndex::from(build()?);
    *slot = Some(index.clone());
    Ok(index)
}

/// `pts` in the time base `tb`, in ms as ffms2 gives them: the exact
/// quotient, rounded half to even as Python's `round()`.
pub(crate) fn pts_to_ms(pts: i64, tb: Rational) -> i64 {
    #[expect(
        clippy::cast_precision_loss,
        reason = "timestamps are far below 2^52, as in ffms2's double"
    )]
    let ms = pts as f64 * f64::from(tb.numerator()) * 1000.0 / f64::from(tb.denominator());
    #[expect(clippy::cast_possible_truncation, reason = "rounded ms fit in i64")]
    let rounded = ms.round_ties_even() as i64;
    rounded
}

/// `ms` in the time base `tb`, rounded down.
pub(crate) fn ms_to_pts(ms: i64, tb: Rational) -> i64 {
    let num = i128::from(tb.numerator()).max(1);
    let den = i128::from(tb.denominator());
    let pts = (i128::from(ms) * den).div_euclid(num * 1000);
    i64::try_from(pts).unwrap_or(if ms < 0 { i64::MIN } else { i64::MAX })
}

/// `pts` in the time base `tb` as `AV_TIME_BASE` (µs) units, rounded
/// up, which is what `Input::seek` takes.
pub(crate) fn pts_to_us(pts: i64, tb: Rational) -> i64 {
    let num = i128::from(pts) * i128::from(tb.numerator()) * 1_000_000;
    let den = i128::from(tb.denominator()).max(1);
    let us = num.div_euclid(den) + i128::from(num.rem_euclid(den) != 0);
    i64::try_from(us).unwrap_or(if pts < 0 { i64::MIN } else { i64::MAX })
}

/// Consecutive unreadable packets taken for the end of the file (by a
/// decoder) or for a broken file (by the index).
pub(crate) const READ_ERRORS: usize = 64;

/// Index `input`'s best video stream and every audio stream, reading it
/// to the end; an error if reads keep failing before the end, or once
/// `cancelled` says so (checked at every packet).
pub(crate) fn build(input: &mut Input, cancelled: impl Fn() -> bool) -> Result<Index, ff::Error> {
    let video_stream = input.streams().best(Type::Video).map(|s| s.index());
    let mut audio: Vec<(AudioSpan, bool)> = input
        .streams()
        .filter(|s| s.parameters().medium() == Type::Audio)
        .map(|s| {
            let span = AudioSpan {
                stream: s.index(),
                time_base: s.time_base(),
                first_pts: 0,
                end_pts: 0,
            };
            (span, false)
        })
        .collect();
    let mut video = video_stream.map(|stream| VideoIndex {
        stream,
        time_base: input
            .stream(stream)
            .map_or(Rational(1, 1), |s| s.time_base()),
        pts: Vec::new(),
        keyframe_pts: Vec::new(),
        timecodes_ms: Arc::from([]),
        keyframes_ms: Arc::from([]),
    });
    let mut packet = ff::Packet::empty();
    let mut errors = 0;
    loop {
        if cancelled() {
            return Err(ff::Error::Exit);
        }
        match demux::next_packet(&mut packet, input) {
            Ok(()) => errors = 0,
            Err(ff::Error::Eof) => break,
            // a demuxer can fail a read and go on, but one that never
            // reaches the end would hold the open forever
            Err(_) if errors < READ_ERRORS => {
                errors += 1;
                continue;
            }
            Err(error) => return Err(error),
        }
        let Some(pts) = packet.pts().or(packet.dts()) else {
            continue;
        };
        if let Some(video) = video.as_mut().filter(|v| v.stream == packet.stream()) {
            video.pts.push(pts);
            if packet.is_key() {
                video.keyframe_pts.push(pts);
            }
        } else if let Some((span, seen)) = audio
            .iter_mut()
            .find(|(span, _)| span.stream == packet.stream())
        {
            let end = pts.saturating_add(packet.duration().max(0));
            if *seen {
                span.first_pts = span.first_pts.min(pts);
                span.end_pts = span.end_pts.max(end);
            } else {
                (span.first_pts, span.end_pts, *seen) = (pts, end, true);
            }
        }
    }
    if let Some(video) = video.as_mut() {
        video.pts.sort_unstable();
        video.keyframe_pts.sort_unstable();
        let tb = video.time_base;
        video.timecodes_ms = video.pts.iter().map(|&pts| pts_to_ms(pts, tb)).collect();
        video.keyframes_ms = video
            .keyframe_pts
            .iter()
            .map(|&pts| pts_to_ms(pts, tb))
            .collect();
    }
    let audio = audio
        .into_iter()
        .map(|(mut span, _)| {
            // a codec's priming packets (AAC's 1024 samples before 0) are
            // decoded and dropped: the first sample heard is at the
            // stream's start time, as ffms2 counts it
            if let Some(start) = input
                .stream(span.stream)
                .map(|s| s.start_time())
                .filter(|&start| start != ff::ffi::AV_NOPTS_VALUE)
            {
                span.first_pts = span.first_pts.max(start).min(span.end_pts);
            }
            span
        })
        .collect();
    Ok(Index { video, audio })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_convert_between_time_bases() {
        let ntsc = Rational(1001, 24_000);
        assert_eq!(pts_to_ms(1, ntsc), 42); // 41.708
        assert_eq!(pts_to_ms(0, ntsc), 0);
        // 1/1000 * 2.5 ms is a tie: Python rounds it to even
        assert_eq!(pts_to_ms(5, Rational(1, 2000)), 2);
        assert_eq!(pts_to_ms(7, Rational(1, 2000)), 4);
        assert_eq!(ms_to_pts(1000, Rational(1, 48_000)), 48_000);
        assert_eq!(ms_to_pts(-1, Rational(1, 1000)), -1);
        assert_eq!(pts_to_us(1, ntsc), 41_709);
        assert_eq!(pts_to_us(3, Rational(1, 1000)), 3000);
    }

    #[test]
    fn a_keyframe_is_found_at_or_before_a_time() {
        let index = VideoIndex {
            stream: 0,
            time_base: Rational(1, 1000),
            pts: Vec::new(),
            keyframe_pts: vec![0, 500, 1000],
            timecodes_ms: Arc::from([]),
            keyframes_ms: Arc::from([]),
        };
        assert_eq!(index.keyframe_at_or_before(499, 0), Some(0));
        assert_eq!(index.keyframe_at_or_before(500, 0), Some(500));
        assert_eq!(index.keyframe_at_or_before(1200, 1), Some(500));
        assert_eq!(index.keyframe_at_or_before(1200, 9), Some(0));
        assert_eq!(index.keyframe_at_or_before(-5, 0), Some(0));
    }
}

#[cfg(test)]
mod shared_tests {
    use std::fs;
    use std::path::PathBuf;
    use std::process;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Mutex, MutexGuard, PoisonError};
    use std::thread;
    use std::time::{Duration, Instant};

    use ffmpeg_next as ff;

    use super::{Index, shared};

    #[expect(clippy::unnecessary_wraps, reason = "what a build returns")]
    fn empty() -> Result<Index, ff::Error> {
        Ok(Index {
            video: None,
            audio: Vec::new(),
        })
    }

    /// The cache keeps two files and is the process's, so one test at a
    /// time uses it.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    /// A file of its own, so the cache tells it from the other tests'.
    fn file(name: &str, content: &[u8]) -> (PathBuf, MutexGuard<'static, ()>) {
        let turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        let path = std::env::temp_dir().join(format!("moosub-index-{}-{name}.bin", process::id()));
        fs::write(&path, content).unwrap();
        (path, turn)
    }

    fn wait_until(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(10), "{what}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn one_build_serves_every_opener_of_a_file() {
        let (path, _turn) = file("serves", b"one");
        let builds = AtomicUsize::new(0);
        let build = || {
            builds.fetch_add(1, Ordering::SeqCst);
            empty()
        };
        shared(&path, || false, build).unwrap();
        shared(&path, || false, build).unwrap();
        assert_eq!(builds.load(Ordering::SeqCst), 1);
        // a different size is a different file
        fs::write(&path, b"three").unwrap();
        shared(&path, || false, build).unwrap();
        assert_eq!(builds.load(Ordering::SeqCst), 2);
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn two_openers_at_once_build_once() {
        let (path, _turn) = file("burst", b"burst");
        let builds = AtomicUsize::new(0);
        let started = AtomicBool::new(false);
        let release = AtomicBool::new(false);
        thread::scope(|scope| {
            let first = scope.spawn(|| {
                shared(
                    &path,
                    || false,
                    || {
                        builds.fetch_add(1, Ordering::SeqCst);
                        started.store(true, Ordering::SeqCst);
                        wait_until("released", || release.load(Ordering::SeqCst));
                        empty()
                    },
                )
            });
            wait_until("building", || started.load(Ordering::SeqCst));
            let second = scope.spawn(|| {
                shared(
                    &path,
                    || false,
                    || {
                        builds.fetch_add(1, Ordering::SeqCst);
                        empty()
                    },
                )
            });
            thread::sleep(Duration::from_millis(50));
            release.store(true, Ordering::SeqCst);
            first.join().unwrap().unwrap();
            second.join().unwrap().unwrap();
        });
        assert_eq!(builds.load(Ordering::SeqCst), 1);
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_cancelled_waiter_returns_while_the_build_runs() {
        let (path, _turn) = file("waiter", b"waiter");
        let started = AtomicBool::new(false);
        let release = AtomicBool::new(false);
        let cancel = AtomicBool::new(false);
        thread::scope(|scope| {
            let builder = scope.spawn(|| {
                shared(
                    &path,
                    || false,
                    || {
                        started.store(true, Ordering::SeqCst);
                        wait_until("released", || release.load(Ordering::SeqCst));
                        empty()
                    },
                )
            });
            wait_until("building", || started.load(Ordering::SeqCst));
            let waiter = scope.spawn(|| {
                shared(
                    &path,
                    || cancel.load(Ordering::SeqCst),
                    || panic!("the waiter does not build"),
                )
            });
            thread::sleep(Duration::from_millis(50));
            assert!(!waiter.is_finished());
            cancel.store(true, Ordering::SeqCst);
            assert!(matches!(waiter.join().unwrap(), Err(ff::Error::Exit)));
            // the build was still running when the waiter left
            assert!(!builder.is_finished());
            release.store(true, Ordering::SeqCst);
            builder.join().unwrap().unwrap();
        });
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_cancelled_build_does_not_poison_the_next_open() {
        let (path, _turn) = file("cancelled", b"cancelled");
        let cancelled = shared(&path, || false, || Err(ff::Error::Exit));
        assert!(matches!(cancelled, Err(ff::Error::Exit)));
        let builds = AtomicUsize::new(0);
        shared(
            &path,
            || false,
            || {
                builds.fetch_add(1, Ordering::SeqCst);
                empty()
            },
        )
        .unwrap();
        assert_eq!(builds.load(Ordering::SeqCst), 1);
        fs::remove_file(&path).unwrap();
    }
}
