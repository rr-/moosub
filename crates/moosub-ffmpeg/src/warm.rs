//! A cache of decoded frames over the whole video, warmed in the
//! background.
//!
//! The video is cut into chunks (a keyframe's group of pictures, split
//! where it is long). While the player is idle or plays a region, a
//! thread of its own decodes the chunks around the frames the frontend
//! hints at first (the selected subtitle and its neighbours, with the
//! half second either side a region play reaches), then those nearest
//! the playhead, then outward, into chunk entries of shared
//! [`VideoFrame`]s. A
//! chunk deep in a long group of pictures is reached through the cold
//! chunks before it, which are kept on the way rather than decoded and
//! dropped. A seek into a warm chunk is a lookup. The thread
//! stands aside the moment the player is busy (a seek, playing, a
//! decode of its own), keeping the part of the chunk it got through, so
//! warming never delays what the user sees and is never thrown away.
//! The frames the player decodes as it plays are kept too: what has
//! played once seeks back warm. Chunks furthest from the playhead make
//! way when the memory budget is spent.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use ffmpeg_next as ff;
use moosub_core::media::backend::PlayerEvent;
use moosub_core::media::video_frame::{FramePool, VideoFrame};

use crate::index::{VideoIndex, pts_to_ms};
use crate::player::Waker;
use crate::video::{Decode, PlaybackConverter, VideoDecoder};

/// The most frames one chunk holds.
const MAX_CHUNK_FRAMES: usize = 48;
/// How long the warming thread waits when it has nothing to do.
const HOLD: Duration = Duration::from_millis(30);
/// How far either side of a hinted time the region plays reach
/// (`play_region_around`'s half second), in ms: every chunk within it
/// is warmed with the time's own.
const REACH_MS: i64 = 500;
/// The default memory budget, in MiB.
pub const DEFAULT_CACHE_MIB: usize = 1024;

/// Where a video's chunks start, as frame numbers.
#[derive(Debug)]
struct Chunks {
    starts: Vec<usize>,
    /// Each chunk's group of pictures' first chunk.
    gops: Vec<usize>,
    frames: usize,
}

impl Chunks {
    fn new(index: &VideoIndex) -> Self {
        let frames = index.pts.len();
        let mut keys: Vec<usize> = index
            .keyframe_pts
            .iter()
            .map(|&key| index.pts.partition_point(|&pts| pts < key))
            .filter(|&at| at < frames)
            .collect();
        keys.insert(0, 0);
        keys.dedup();
        let mut starts = Vec::new();
        let mut gops = Vec::new();
        for (i, &from) in keys.iter().enumerate() {
            let to = keys.get(i + 1).copied().unwrap_or(frames);
            let first = starts.len();
            starts.extend((from..to).step_by(MAX_CHUNK_FRAMES));
            gops.resize(starts.len(), first);
        }
        if frames == 0 {
            starts.clear();
            gops.clear();
        }
        Self {
            starts,
            gops,
            frames,
        }
    }

    fn len(&self) -> usize {
        self.starts.len()
    }

    fn of(&self, frame: usize) -> usize {
        self.starts
            .partition_point(|&start| start <= frame)
            .saturating_sub(1)
    }

    /// The chunk to decode on the way to `chunk`: the first of the cold
    /// chunks right before it in its group of pictures, since reaching
    /// `chunk` decodes those anyway; `chunk` itself if there are none.
    fn lead_in(&self, chunk: usize, warm: impl Fn(usize) -> bool) -> usize {
        let gop = self.gops[chunk];
        (gop..chunk)
            .rev()
            .take_while(|&c| !warm(c))
            .last()
            .unwrap_or(chunk)
    }

    fn range(&self, chunk: usize) -> Range<usize> {
        let end = self.starts.get(chunk + 1).copied().unwrap_or(self.frames);
        self.starts[chunk]..end
    }
}

/// Each chunk's place in the order to warm them: each of `focus` first
/// (what the next region play reaches; the playhead is mostly among
/// them, and what plays now is kept as it plays), then `around`'s, then
/// the neighbours of those, then outward from `around`.
fn ranks(chunks: usize, around: usize, focus: &[usize]) -> Vec<usize> {
    let mut rank = vec![usize::MAX; chunks];
    let mut next = 0;
    let mut take = |chunk: Option<usize>| {
        if let Some(chunk) = chunk.filter(|&c| c < chunks && rank[c] == usize::MAX) {
            rank[chunk] = next;
            next += 1;
        }
    };
    let seeds: Vec<usize> = focus
        .iter()
        .copied()
        .chain(std::iter::once(around))
        .collect();
    for &seed in &seeds {
        take(Some(seed));
    }
    for &seed in &seeds {
        take(seed.checked_add(1));
        take(seed.checked_sub(1));
    }
    for d in 2..chunks {
        take(around.checked_add(d));
        take(around.checked_sub(d));
    }
    rank
}

struct Cache {
    chunks: Option<Arc<Chunks>>,
    times: Arc<[i64]>,
    end_ms: i64,
    /// Each warm chunk's frames from its start: all of them, or the
    /// part decoded before the thread stood aside.
    held: BTreeMap<usize, Vec<Arc<VideoFrame>>>,
    bytes: usize,
    frame_bytes: usize,
    ranges: Arc<[Range<i64>]>,
}

impl Cache {
    /// Whether all of `chunk` is warm.
    fn full(&self, chunk: usize) -> bool {
        let Some(chunks) = &self.chunks else {
            return false;
        };
        self.held
            .get(&chunk)
            .is_some_and(|frames| frames.len() >= chunks.range(chunk).len())
    }

    fn refresh_ranges(&mut self) {
        let Some(chunks) = &self.chunks else { return };
        let mut ranges: Vec<Range<i64>> = Vec::new();
        for (&chunk, frames) in &self.held {
            let span = chunks.range(chunk);
            let start = self.times[span.start];
            let end = self.times.get(span.start + frames.len()).copied();
            let end = end.unwrap_or(self.end_ms);
            match ranges.last_mut() {
                Some(last) if last.end == start => last.end = end,
                _ => ranges.push(start..end),
            }
        }
        self.ranges = ranges.into();
    }
}

/// What the player and its warming thread share.
pub(crate) struct Warm {
    cache: Mutex<Cache>,
    /// The player is busy: the warming thread stands aside.
    busy: AtomicBool,
    playhead_ms: AtomicI64,
    focus_ms: Mutex<Vec<i64>>,
    budget: AtomicUsize,
    stop: AtomicBool,
    events: Sender<(u64, PlayerEvent)>,
    wake: Option<Waker>,
    /// The frames the player decoded in a row, from a chunk's start.
    harvest: Mutex<Option<Harvest>>,
}

/// The frames of one chunk the player is decoding as it plays.
struct Harvest {
    chunk: usize,
    /// The frame number of the next frame that belongs to it.
    next: usize,
    frames: Vec<Arc<VideoFrame>>,
}

impl Warm {
    pub(crate) fn new(
        cache_mib: usize,
        events: Sender<(u64, PlayerEvent)>,
        wake: Option<Waker>,
    ) -> Self {
        let warm = Self {
            cache: Mutex::new(Cache {
                chunks: None,
                times: Arc::from([]),
                end_ms: 0,
                held: BTreeMap::new(),
                bytes: 0,
                frame_bytes: 0,
                ranges: Arc::from([]),
            }),
            busy: AtomicBool::new(false),
            playhead_ms: AtomicI64::new(0),
            focus_ms: Mutex::new(Vec::new()),
            budget: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
            events,
            wake,
            harvest: Mutex::new(None),
        };
        warm.set_budget_mib(cache_mib);
        warm
    }

    fn cache(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The frame `frame` (a frame number), if its chunk is warm.
    pub(crate) fn get(&self, frame: usize) -> Option<Arc<VideoFrame>> {
        let cache = self.cache();
        let chunks = cache.chunks.as_ref()?;
        if frame >= chunks.frames {
            return None;
        }
        let chunk = chunks.of(frame);
        let at = frame - chunks.range(chunk).start;
        cache.held.get(&chunk)?.get(at).cloned()
    }

    /// Keep `image`, the player's decode of frame `frame` (a frame
    /// number), once all of its chunk has come in a row; a frame that
    /// does not follow the one before starts over.
    pub(crate) fn keep(&self, frame: usize, image: &Arc<VideoFrame>) {
        let Some((chunk, span)) = ({
            let cache = self.cache();
            cache
                .chunks
                .as_ref()
                .filter(|chunks| frame < chunks.frames)
                .map(|chunks| {
                    let chunk = chunks.of(frame);
                    (chunk, chunks.range(chunk))
                })
                .filter(|&(chunk, _)| !cache.full(chunk))
        }) else {
            return;
        };
        let mut harvest = self.harvest.lock().unwrap_or_else(PoisonError::into_inner);
        let follows = harvest
            .as_ref()
            .is_some_and(|h| h.chunk == chunk && h.next == frame);
        if !follows {
            *harvest = (frame == span.start).then(|| Harvest {
                chunk,
                next: frame,
                frames: Vec::with_capacity(span.len()),
            });
        }
        let Some(h) = harvest.as_mut() else { return };
        h.frames.push(Arc::clone(image));
        h.next += 1;
        if h.next == span.end {
            let done = harvest.take().map(|h| h.frames);
            drop(harvest);
            if let Some(frames) = done {
                self.insert(chunk, frames);
            }
        }
    }

    /// Whether the frame `frame` (a frame number) is warm.
    pub(crate) fn has(&self, frame: usize) -> bool {
        self.get(frame).is_some()
    }

    /// The warm stretches of the video, in ms, ascending and merged.
    pub(crate) fn ranges(&self) -> Arc<[Range<i64>]> {
        Arc::clone(&self.cache().ranges)
    }

    pub(crate) fn set_busy(&self, busy: bool) {
        self.busy.store(busy, Ordering::Relaxed);
    }

    pub(crate) fn set_playhead(&self, ms: i64) {
        self.playhead_ms.store(ms, Ordering::Relaxed);
    }

    pub(crate) fn set_focus(&self, times: Vec<i64>) {
        *self.focus_ms.lock().unwrap_or_else(PoisonError::into_inner) = times;
    }

    pub(crate) fn set_budget_mib(&self, mib: usize) {
        self.budget.store(mib << 20, Ordering::Relaxed);
    }

    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    fn preempted(&self) -> bool {
        self.busy.load(Ordering::Relaxed) || self.stop.load(Ordering::Relaxed)
    }

    fn frame_of(times: &[i64], ms: i64) -> usize {
        times.partition_point(|&t| t <= ms).saturating_sub(1)
    }

    /// The next chunk worth warming, with room made for it by dropping
    /// chunks further from the playhead, and its frames still cold;
    /// `None` when all that fit are warm.
    fn next_chunk(&self) -> Option<(usize, Range<usize>)> {
        let mut cache = self.cache();
        let chunks = Arc::clone(cache.chunks.as_ref()?);
        if chunks.len() == 0 {
            return None;
        }
        let playhead = Self::frame_of(&cache.times, self.playhead_ms.load(Ordering::Relaxed));
        let focus: Vec<usize> = self
            .focus_ms
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .flat_map(|&ms| {
                // what Alt+1/Alt+3 play (the half second before), then
                // what playing from there plays, then the rest of the
                // reach
                let chunk = |ms| chunks.of(Self::frame_of(&cache.times, ms));
                let reach = chunk(ms - REACH_MS)..=chunk(ms + REACH_MS);
                [chunk(ms - REACH_MS), chunk(ms)].into_iter().chain(reach)
            })
            .collect();
        let rank = ranks(chunks.len(), chunks.of(playhead), &focus);
        let budget = self.budget.load(Ordering::Relaxed);
        let worst = |cache: &Cache| cache.held.keys().copied().max_by_key(|&c| rank[c]);
        let mut changed = false;
        while cache.bytes > budget {
            let Some(far) = worst(&cache) else { break };
            Self::evict(&mut cache, far);
            changed = true;
        }
        let candidate = (0..chunks.len())
            .filter(|&c| !cache.full(c))
            .min_by_key(|&c| rank[c]);
        let mut found = None;
        if let Some(candidate) = candidate {
            let had = cache.held.get(&candidate).map_or(0, Vec::len);
            let need = cache.frame_bytes * (chunks.range(candidate).len() - had);
            found = Some(candidate);
            while cache.bytes + need > budget {
                match worst(&cache) {
                    Some(far) if rank[far] > rank[candidate] => {
                        Self::evict(&mut cache, far);
                        changed = true;
                    }
                    _ => {
                        found = None;
                        break;
                    }
                }
            }
        }
        let found = found.map(|chunk| {
            let chunk = chunks.lead_in(chunk, |c| cache.full(c));
            let span = chunks.range(chunk);
            let had = cache.held.get(&chunk).map_or(0, Vec::len);
            (chunk, span.start + had..span.end)
        });
        if changed {
            cache.refresh_ranges();
            drop(cache);
            self.notify();
        }
        found
    }

    /// The frame number `chunk` starts at.
    fn chunk_start(&self, chunk: usize) -> usize {
        self.cache()
            .chunks
            .as_ref()
            .map_or(0, |chunks| chunks.range(chunk).start)
    }

    fn evict(cache: &mut Cache, chunk: usize) {
        if let Some(frames) = cache.held.remove(&chunk) {
            cache.bytes = cache.bytes.saturating_sub(frames.len() * cache.frame_bytes);
        }
    }

    /// Hold `frames`, `chunk`'s from its start, unless more of it is
    /// held already.
    fn insert(&self, chunk: usize, frames: Vec<Arc<VideoFrame>>) {
        self.extend(chunk, 0, frames);
    }

    /// Hold `frames`, `chunk`'s from its frame `from` (counted from the
    /// chunk's start) on: added to what is held if that ends there,
    /// otherwise in its place if they start the chunk and are more.
    fn extend(&self, chunk: usize, from: usize, frames: Vec<Arc<VideoFrame>>) {
        let mut cache = self.cache();
        let had = cache.held.get(&chunk).map_or(0, Vec::len);
        let added = match from {
            _ if from == had => frames.len(),
            0 if frames.len() > had => frames.len() - had,
            _ => return,
        };
        if added == 0 {
            return;
        }
        if let Some(first) = frames.first() {
            cache.frame_bytes = first.planes.iter().map(|plane| plane.data.len()).sum();
        }
        cache.bytes += added * cache.frame_bytes;
        if from == had && from > 0 {
            cache.held.entry(chunk).or_default().extend(frames);
        } else {
            cache.held.insert(chunk, frames);
        }
        cache.refresh_ranges();
        drop(cache);
        self.notify();
    }

    fn notify(&self) {
        let _ = self.events.send((u64::MAX, PlayerEvent::WarmChanged));
        if let Some(wake) = &self.wake {
            wake();
        }
    }
}

/// Start warming `index`'s video of `path`; the thread ends with
/// [`Warm::stop`].
pub(crate) fn spawn(
    warm: &Arc<Warm>,
    path: PathBuf,
    index: Arc<VideoIndex>,
    end_ms: i64,
) -> Option<JoinHandle<()>> {
    {
        let mut cache = warm.cache();
        cache.chunks = Some(Arc::new(Chunks::new(&index)));
        cache.times = Arc::clone(&index.timecodes_ms);
        cache.end_ms = end_ms;
    }
    let warm = Arc::clone(warm);
    thread::Builder::new()
        .name("moosub-warm".to_owned())
        .spawn(move || run(&warm, &path, &index))
        .ok()
}

fn run(warm: &Warm, path: &std::path::Path, index: &Arc<VideoIndex>) {
    let Ok(mut decoder) = VideoDecoder::open(path, Arc::clone(index), Decode::Playback) else {
        return;
    };
    let mut converter = PlaybackConverter::new();
    let pool = FramePool::new(0);
    while !warm.stop.load(Ordering::Relaxed) {
        if warm.preempted() {
            thread::sleep(HOLD);
            continue;
        }
        let Some((chunk, span)) = warm.next_chunk() else {
            thread::sleep(HOLD);
            continue;
        };
        let from = span.start - warm.chunk_start(chunk);
        match decode_chunk(warm, &mut decoder, &mut converter, &pool, index, &span) {
            Ok(frames) if !frames.is_empty() => warm.extend(chunk, from, frames),
            Ok(_) => {}
            // an undecodable chunk is left cold; do not spin on it
            Err(_) => thread::sleep(HOLD * 10),
        }
    }
}

/// The frames of `span`, or as many from its start as were decoded
/// before the player got busy.
fn decode_chunk(
    warm: &Warm,
    decoder: &mut VideoDecoder,
    converter: &mut PlaybackConverter,
    pool: &FramePool,
    index: &VideoIndex,
    span: &Range<usize>,
) -> Result<Vec<Arc<VideoFrame>>, ff::Error> {
    let cancelled = || warm.preempted();
    match decoder.seek_until(index.pts[span.start], &cancelled) {
        Ok(true) => {}
        Ok(false) | Err(ff::Error::Exit) => return Ok(Vec::new()),
        Err(error) => return Err(error),
    }
    let mut frames = Vec::with_capacity(span.len());
    loop {
        let Some(pts) = decoder.last_pts() else {
            return Ok(frames);
        };
        let ms = pts_to_ms(pts, index.time_base);
        frames.push(converter.convert(decoder.frame(), pool, ms, 0)?);
        if frames.len() == span.len() || cancelled() || !decoder.next_frame()? {
            return Ok(frames);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hinted_chunks_come_first_then_the_playhead_then_outward() {
        let rank = ranks(10, 5, &[1]);
        // 1, 5; 2, 0, 6, 4; 7, 3; 8; 9
        assert_eq!(rank, [3, 0, 2, 7, 5, 1, 4, 6, 8, 9]);
    }

    #[test]
    fn a_chunk_is_reached_through_its_cold_lead_in() {
        let chunks = Chunks {
            starts: vec![0, 48, 96, 120, 168],
            gops: vec![0, 0, 0, 3, 3],
            frames: 200,
        };
        assert_eq!(chunks.lead_in(2, |_| false), 0);
        assert_eq!(chunks.lead_in(2, |c| c == 0), 1);
        assert_eq!(chunks.lead_in(2, |c| c == 1), 2);
        // never across a keyframe
        assert_eq!(chunks.lead_in(3, |_| false), 3);
        assert_eq!(chunks.lead_in(4, |_| false), 3);
    }

    #[test]
    fn every_chunk_gets_a_rank() {
        let mut rank = ranks(7, 6, &[0, 9]);
        rank.sort_unstable();
        assert_eq!(rank, (0..7).collect::<Vec<_>>());
    }
}
