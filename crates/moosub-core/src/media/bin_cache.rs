//! A persistent, bin-indexed cache filled in the background (5 s audio
//! windows for the spectrogram, single frames for the video band), where a
//! viewport's request preempts the sequential sweep.
//!
//! - [`BinQueue`] orders the work: tier 1 is the sweep, seeded once in
//!   bin order; tier 0 is a request, first come first served. A bin
//!   already queued at an equal or better tier, or computed, is skipped.
//! - [`BinStore`] holds the bins: one or more byte layers (the band keeps
//!   stripes and thumbnails) and which bins are done. It saves to and
//!   loads from `.npz` cache files.
//! - [`BinCache`] shares a store and queue between the owner and one
//!   worker thread that fills bins through a [`ComputeBin`].
//!   [`BinCache::spawn`] returns at once: the worker opens the media,
//!   makes the store and loads the cache file, then sweeps, so the
//!   owner never waits on decode or disk work. The store sits behind a
//!   read-write lock and the queue behind its own mutex: readers borrow
//!   a bin in place ([`BinCache::with_bin`]) even while the worker saves,
//!   and only storing a finished bin (one copy from the worker's
//!   scratch) takes the store exclusively. Readiness, progress and
//!   failure reach the owner over a channel it drains with
//!   [`BinCache::poll_progress`]; only the computer must be `Send`.
//!   The worker runs at the lowest priority short of idle: it only fills
//!   ahead, and a request for what is on screen is cheap next to the
//!   sweep, so the decode never takes a core from playback or the
//!   interface.
//!
//! The `BinManager` (one cache per document) is
//! [`BinManager`](crate::media::managers::BinManager).

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{
    Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use moosub_base::thread_priority;
use sha1::{Digest, Sha1};

use crate::event_hook::Outbox;
use crate::media::backend::MediaError;
use crate::media::npz::{self, Dtype, NpzError};

/// Save at most this often while bins are still being computed; the
/// final state is always saved once the fill ends.
pub const SAVE_INTERVAL: Duration = Duration::from_secs(5);
/// Report progress at most this often: every report redraws the widgets,
/// and the worker fills hundreds of bins a second.
pub const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// The cache file for something derived from `source`, keyed by its
/// absolute path and size so a replaced file doesn't load stale data:
/// `<cache_dir>/<sha1 of path>-<size><suffix>`. The app passes
/// [`Paths::cache_dir`](crate::config::Paths::cache_dir), where
/// the caches live.
pub fn cache_path(cache_dir: &Path, source: &Path, suffix: &str) -> io::Result<PathBuf> {
    let absolute = fs::canonicalize(source)?;
    let size = fs::metadata(&absolute)?.len();
    let digest = Sha1::digest(absolute.as_os_str().as_encoded_bytes());
    let mut name = String::with_capacity(64);
    for byte in digest {
        let _ = write!(name, "{byte:02x}");
    }
    let _ = write!(name, "-{size}{suffix}");
    Ok(cache_dir.join(name))
}

const SWEEP: u8 = 1;
const REQUEST: u8 = 0;

/// Which bin to fill next.
#[derive(Debug)]
pub struct BinQueue {
    heap: BinaryHeap<Reverse<(u8, usize, usize)>>,
    /// The tier each bin is live at, if queued.
    best: Vec<Option<u8>>,
    arrivals: usize,
}

impl BinQueue {
    /// A queue holding the sweep over the bins `computed` says are not
    /// done.
    pub fn new(computed: &[bool]) -> Self {
        let mut queue = Self {
            heap: BinaryHeap::with_capacity(computed.len()),
            best: vec![None; computed.len()],
            arrivals: 0,
        };
        for bin in 0..computed.len() {
            queue.push(bin, SWEEP, computed);
        }
        queue
    }

    fn push(&mut self, bin: usize, tier: u8, computed: &[bool]) {
        if computed[bin] || self.best[bin].is_some_and(|best| best <= tier) {
            return;
        }
        self.best[bin] = Some(tier);
        // the sweep drains in bin order, which seeks well; requests in
        // arrival order
        let tiebreak = if tier == SWEEP {
            bin
        } else {
            self.arrivals += 1;
            self.arrivals
        };
        self.heap.push(Reverse((tier, tiebreak, bin)));
    }

    /// Put the bins `first..=last` (clamped) ahead of the sweep.
    pub fn request(&mut self, first: usize, last: usize, computed: &[bool]) {
        let Some(end) = computed.len().checked_sub(1) else {
            return;
        };
        for bin in first..=last.min(end) {
            self.push(bin, REQUEST, computed);
        }
    }

    /// The next bin to fill. A bin promoted to a request is queued twice;
    /// only its latest push is live, the other is dropped here.
    pub fn pop(&mut self, computed: &[bool]) -> Option<usize> {
        while let Some(Reverse((tier, _, bin))) = self.heap.pop() {
            if computed[bin] || self.best[bin] != Some(tier) {
                continue;
            }
            self.best[bin] = None;
            return Some(bin);
        }
        None
    }
}

/// One named array of bins, `bin_shape` bytes each.
#[derive(Debug)]
pub struct Layer {
    pub name: &'static str,
    bin_shape: Box<[usize]>,
    data: Vec<u8>,
}

impl Layer {
    pub fn bin_shape(&self) -> &[usize] {
        &self.bin_shape
    }

    pub fn bin_len(&self) -> usize {
        self.bin_shape.iter().product()
    }

    /// Every bin's bytes, bin after bin.
    pub fn data(&self) -> &[u8] {
        &self.data
    }
}

/// Bins and which of them are done.
#[derive(Debug)]
pub struct BinStore {
    layers: Vec<Layer>,
    computed: Vec<bool>,
    /// Saved as `version` and checked on load, when set.
    version: Option<i64>,
}

impl BinStore {
    /// `n_bins` empty bins in each of `layers` (name, bin shape).
    pub fn new(n_bins: usize, layers: &[(&'static str, &[usize])], version: Option<i64>) -> Self {
        let layers = layers
            .iter()
            .map(|&(name, bin_shape)| Layer {
                name,
                bin_shape: bin_shape.into(),
                data: vec![0; n_bins * bin_shape.iter().product::<usize>()],
            })
            .collect();
        Self {
            layers,
            computed: vec![false; n_bins],
            version,
        }
    }

    pub const fn n_bins(&self) -> usize {
        self.computed.len()
    }

    pub fn computed(&self) -> &[bool] {
        &self.computed
    }

    pub fn complete(&self) -> bool {
        self.computed.iter().all(|&done| done)
    }

    pub fn done(&self) -> usize {
        self.computed.iter().filter(|&&done| done).count()
    }

    pub fn layer(&self, index: usize) -> &Layer {
        &self.layers[index]
    }

    /// Bin `bin` of layer `layer`, if computed.
    pub fn bin(&self, layer: usize, bin: usize) -> Option<&[u8]> {
        if !*self.computed.get(bin)? {
            return None;
        }
        let layer = &self.layers[layer];
        let len = layer.bin_len();
        Some(&layer.data[bin * len..(bin + 1) * len])
    }

    /// Store bin `bin`'s layers (in layer order) and mark it done.
    pub fn store(&mut self, bin: usize, parts: &[Vec<u8>]) {
        for (layer, part) in self.layers.iter_mut().zip(parts) {
            let len = layer.bin_len();
            layer.data[bin * len..(bin + 1) * len].copy_from_slice(part);
        }
        self.computed[bin] = true;
    }

    /// Take in `file`'s bins when it holds this store's version, layers
    /// and bin count; otherwise leave the store empty. A missing file is
    /// no error.
    pub fn load(&mut self, file: &Path) -> Result<bool, NpzError> {
        let bytes = match fs::read(file) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        let arrays = npz::read(&bytes)?;
        let get = |name: &str| arrays.iter().find(|(n, _)| *n == name).map(|(_, a)| *a);
        if let Some(version) = self.version
            && get("version").and_then(|a| a.scalar_i64()) != Some(version)
        {
            return Ok(false);
        }
        let n = self.n_bins();
        let fits = |array: npz::Array<'_>, dtype: Dtype, tail: &[usize]| {
            array.dtype == dtype && array.shape().first() == Some(&n) && &array.shape()[1..] == tail
        };
        let Some(computed) = get("computed").filter(|a| fits(*a, Dtype::Bool, &[])) else {
            return Ok(false);
        };
        let mut found = Vec::with_capacity(self.layers.len());
        for layer in &self.layers {
            match get(layer.name).filter(|a| fits(*a, Dtype::U8, &layer.bin_shape)) {
                Some(array) => found.push(array.data),
                None => return Ok(false),
            }
        }
        for (layer, data) in self.layers.iter_mut().zip(found) {
            layer.data.copy_from_slice(data);
        }
        for (done, &byte) in self.computed.iter_mut().zip(computed.data) {
            *done = byte != 0;
        }
        Ok(true)
    }

    /// Write the store to `file` (through a `.partial` file renamed over
    /// it, so a reader never sees half of one).
    pub fn save(&self, file: &Path) -> Result<(), NpzError> {
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut partial = file.as_os_str().to_owned();
        partial.push(".partial");
        let partial = PathBuf::from(partial);
        let mut writer = npz::Writer::new(BufWriter::new(fs::File::create(&partial)?));
        let mut shape = [0; 5];
        for layer in &self.layers {
            shape[0] = self.n_bins();
            shape[1..=layer.bin_shape.len()].copy_from_slice(&layer.bin_shape);
            writer.add(
                layer.name,
                Dtype::U8,
                &shape[..=layer.bin_shape.len()],
                &layer.data,
            )?;
        }
        let computed: Vec<u8> = self.computed.iter().map(|&done| u8::from(done)).collect();
        writer.add("computed", Dtype::Bool, &[self.n_bins()], &computed)?;
        if let Some(version) = self.version {
            writer.add("version", Dtype::I64, &[], &version.to_le_bytes())?;
        }
        writer
            .finish()?
            .into_inner()
            .map_err(io::IntoInnerError::into_error)?;
        fs::rename(&partial, file)?;
        Ok(())
    }
}

/// Computes one bin's layers.
///
/// Kept to one call per bin so a backend can implement it as "take bin
/// `bin` from my own decode thread and finish it" (decoding pipelined
/// ahead of the transform) without the cache changing.
pub trait ComputeBin {
    /// Fill `parts` (one buffer per layer, each sized to its bin) for bin
    /// `bin`. A bin that cannot be computed is left zeroed.
    fn compute(&mut self, bin: usize, parts: &mut [Vec<u8>]);
}

/// How far a fill has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
}

/// What a cache's worker reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FillEvent {
    /// The store is ready (the first report, with what the cache file
    /// held) or has filled further.
    Progress(Progress),
    /// The source or store could not be made; the cache stays empty.
    Failed(MediaError),
}

/// A ready store and its queue, locked apart: readers and the save share
/// the store, so a save never stalls a read, and only storing a finished
/// bin takes it exclusively. The queue is taken before the store when
/// both are needed.
#[derive(Debug)]
struct Filled {
    n_bins: usize,
    store: RwLock<BinStore>,
    queue: Mutex<BinQueue>,
}

impl Filled {
    fn new(store: BinStore) -> Self {
        Self {
            n_bins: store.n_bins(),
            queue: Mutex::new(BinQueue::new(&store.computed)),
            store: RwLock::new(store),
        }
    }

    fn request(&self, first: usize, last: usize) {
        lock(&self.queue).request(first, last, &read(&self.store).computed);
    }

    /// Fill the next queued bin with `compute` into `parts`; `false` once
    /// none is left.
    fn fill_next(&self, compute: &mut dyn ComputeBin, parts: &mut [Vec<u8>]) -> bool {
        let bin = lock(&self.queue).pop(&read(&self.store).computed);
        let Some(bin) = bin else {
            return false;
        };
        for part in parts.iter_mut() {
            part.fill(0);
        }
        compute.compute(bin, parts);
        write(&self.store).store(bin, parts);
        true
    }

    fn progress(&self) -> Progress {
        Progress {
            done: read(&self.store).done(),
            total: self.n_bins,
        }
    }
}

#[derive(Debug, Default)]
struct Shared {
    /// Set once, by the worker, when its store is made.
    filled: OnceLock<Filled>,
    /// Requests made before the store was ready, queued once it is.
    early: Mutex<Vec<(usize, usize)>>,
}

/// A store and queue shared with the worker that fills them.
#[derive(Debug)]
pub struct BinCache {
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    events: Receiver<FillEvent>,
    worker: Option<JoinHandle<()>>,
}

// a worker that panicked leaves consistent bins behind, so poisoning is
// ignored throughout
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

fn write<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

fn scratch(store: &BinStore) -> Vec<Vec<u8>> {
    store
        .layers
        .iter()
        .map(|layer| vec![0; layer.bin_len()])
        .collect()
}

/// Called on the worker after each report, to wake whoever reads the
/// cache (a frontend's repaint) instead of having it poll.
pub type Notify = Box<dyn Fn() + Send>;

struct Worker {
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    events: Sender<FillEvent>,
    file: Option<PathBuf>,
    notify: Option<Notify>,
}

impl Worker {
    /// Make the store, load what `file` holds into it, and publish it.
    fn prepare<C>(
        &self,
        build: impl FnOnce() -> Result<(BinStore, C), MediaError>,
    ) -> Option<(&Filled, C)> {
        let (mut store, compute) = match build() {
            Ok(parts) => parts,
            Err(error) => {
                let _ = self.events.send(FillEvent::Failed(error));
                self.notify();
                return None;
            }
        };
        if let Some(file) = &self.file {
            // an unreadable or stale cache leaves the store empty, to be
            // recomputed as a missing one is
            let _ = store.load(file);
        }
        let mut early = lock(&self.shared.early);
        let filled = self.shared.filled.get_or_init(|| Filled::new(store));
        for (first, last) in early.drain(..) {
            filled.request(first, last);
        }
        drop(early);
        Some((filled, compute))
    }

    fn notify(&self) {
        if let Some(notify) = &self.notify {
            notify();
        }
    }

    fn report(&self, filled: &Filled) {
        let _ = self.events.send(FillEvent::Progress(filled.progress()));
        self.notify();
    }

    fn save(&self, filled: &Filled) {
        if let Some(file) = &self.file {
            // the next save tries again; a cache that can't be written
            // only costs the next run its head start
            let _ = read(&filled.store).save(file);
        }
    }

    fn run<C: ComputeBin>(self, make: impl FnOnce() -> Result<(BinStore, C), MediaError>) {
        thread_priority::lower_current();
        let Some((filled, mut compute)) = self.prepare(make) else {
            return;
        };
        self.report(filled);
        let mut parts = scratch(&read(&filled.store));
        let (mut last_save, mut last_progress) = (Instant::now(), Instant::now());
        let (mut any, mut pending) = (false, false);
        while !self.stop.load(Ordering::Relaxed) {
            if !filled.fill_next(&mut compute, &mut parts) {
                break;
            }
            any = true;
            pending = true;
            if last_progress.elapsed() >= PROGRESS_INTERVAL {
                self.report(filled);
                pending = false;
                last_progress = Instant::now();
            }
            if last_save.elapsed() >= SAVE_INTERVAL {
                self.save(filled);
                last_save = Instant::now();
            }
        }
        if pending {
            self.report(filled);
        }
        // always save once the sweep drains or stops, so the work since
        // the last periodic save isn't lost
        if any {
            self.save(filled);
        }
    }
}

impl BinCache {
    /// Share `store` (its undone bins queued for the sweep) without a
    /// worker: the owner fills bins with [`BinCache::fill_next`].
    pub fn new(store: BinStore) -> Self {
        let shared = Shared::default();
        let _ = shared.filled.set(Filled::new(store));
        let (_, events) = mpsc::channel();
        Self {
            shared: Arc::new(shared),
            stop: Arc::new(AtomicBool::new(false)),
            events,
            worker: None,
        }
    }

    /// Start a worker thread and return at once. The worker runs `make`
    /// (opening the media and sizing the store, which can take seconds),
    /// loads `file` into the store if it holds matching bins, fills the
    /// rest and saves them to `file`. Its first report is the ready
    /// store's [`FillEvent::Progress`], or [`FillEvent::Failed`].
    pub fn spawn<C: ComputeBin + 'static>(
        file: Option<PathBuf>,
        make: impl FnOnce() -> Result<(BinStore, C), MediaError> + Send + 'static,
    ) -> io::Result<Self> {
        Self::spawn_notifying(file, make, None)
    }

    /// [`Self::spawn`], calling `notify` on the worker after each of its
    /// reports.
    pub fn spawn_notifying<C: ComputeBin + 'static>(
        file: Option<PathBuf>,
        make: impl FnOnce() -> Result<(BinStore, C), MediaError> + Send + 'static,
        notify: Option<Notify>,
    ) -> io::Result<Self> {
        let shared = Arc::new(Shared::default());
        let stop = Arc::new(AtomicBool::new(false));
        let (sender, events) = mpsc::channel();
        let worker = Worker {
            shared: Arc::clone(&shared),
            stop: Arc::clone(&stop),
            events: sender,
            file,
            notify,
        };
        let worker = thread::Builder::new()
            .name("bin-cache".to_owned())
            .spawn(move || worker.run(make))?;
        Ok(Self {
            shared,
            stop,
            events,
            worker: Some(worker),
        })
    }

    /// How many bins there are, once the store is ready.
    pub fn n_bins(&self) -> Option<usize> {
        self.shared.filled.get().map(|filled| filled.n_bins)
    }

    /// Whether every bin is computed (or was loaded from the cache).
    pub fn complete(&self) -> bool {
        self.shared
            .filled
            .get()
            .is_some_and(|filled| read(&filled.store).complete())
    }

    /// Put the bins `first..=last` ahead of the sweep; before the store
    /// is ready, as soon as it is.
    pub fn request_range(&self, first: usize, last: usize) {
        if let Some(filled) = self.shared.filled.get() {
            filled.request(first, last);
            return;
        }
        let mut early = lock(&self.shared.early);
        match self.shared.filled.get() {
            // made ready while this waited for the lock
            Some(filled) => filled.request(first, last),
            None => early.push((first, last)),
        }
    }

    /// Run `read` on layer `layer` of bin `bin`, borrowed in place, if
    /// it is computed.
    pub fn with_bin<R>(
        &self,
        layer: usize,
        bin: usize,
        read: impl FnOnce(&[u8]) -> R,
    ) -> Option<R> {
        let filled = self.shared.filled.get()?;
        self::read(&filled.store).bin(layer, bin).map(read)
    }

    /// Run `read` on the whole store, for reads that span many bins
    /// (one lock for a whole view), once it is ready.
    pub fn with_store<R>(&self, read: impl FnOnce(&BinStore) -> R) -> Option<R> {
        let filled = self.shared.filled.get()?;
        Some(read(&self::read(&filled.store)))
    }

    /// Fill one bin on this thread; `false` once none is queued (or the
    /// store isn't ready).
    pub fn fill_next(&self, compute: &mut dyn ComputeBin, parts: &mut Vec<Vec<u8>>) -> bool {
        let Some(filled) = self.shared.filled.get() else {
            return false;
        };
        if parts.is_empty() {
            *parts = scratch(&read(&filled.store));
        }
        filled.fill_next(compute, parts)
    }

    /// Move the worker's reports into `out`.
    pub fn poll_progress(&self, out: &mut Outbox<FillEvent>) {
        for event in self.events.try_iter() {
            out.push(event);
        }
    }

    /// Stop the worker after the bin it is on, and wait for its save
    /// (shutdown, where the save must land).
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.wait();
    }

    /// Wait for the worker to drain the queue (tests and tools).
    pub fn wait(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for BinCache {
    /// Tell the worker to stop without waiting for it: dropping a cache
    /// (switching audio tracks) must not wait for a large save, which
    /// the worker finishes on its own.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    /// Fills each bin with its own index.
    struct Index;

    impl ComputeBin for Index {
        fn compute(&mut self, bin: usize, parts: &mut [Vec<u8>]) {
            parts[0].fill(u8::try_from(bin % 256).unwrap());
        }
    }

    const LAYERS: &[(&str, &[usize])] = &[("data", &[2])];

    #[test]
    fn the_sweep_goes_in_order_and_requests_jump_it() {
        let computed = [false, false, true, false, false, false];
        let mut queue = BinQueue::new(&computed);
        queue.request(4, 4, &computed);
        queue.request(1, 2, &computed);
        let order: Vec<usize> = std::iter::from_fn(|| queue.pop(&computed)).collect();
        assert_eq!(order, [4, 1, 0, 3, 5]);
    }

    #[test]
    fn a_request_past_the_end_is_clamped() {
        let computed = [false; 3];
        let mut queue = BinQueue::new(&computed);
        queue.request(2, 99, &computed);
        assert_eq!(queue.pop(&computed), Some(2));
        let mut empty = BinQueue::new(&[]);
        empty.request(0, 5, &[]);
        assert_eq!(empty.pop(&[]), None);
    }

    #[test]
    fn bins_read_back_once_filled() {
        let cache = BinCache::new(BinStore::new(3, LAYERS, None));
        assert_eq!(cache.with_bin(0, 1, <[u8]>::to_vec), None);
        let mut parts = Vec::new();
        while cache.fill_next(&mut Index, &mut parts) {}
        assert!(cache.complete());
        assert_eq!(cache.with_bin(0, 1, <[u8]>::to_vec), Some(vec![1, 1]));
        assert_eq!(cache.with_bin(0, 3, <[u8]>::to_vec), None);
    }

    fn spawn_index(n_bins: usize, file: Option<PathBuf>) -> BinCache {
        BinCache::spawn(file, move || {
            Ok((BinStore::new(n_bins, LAYERS, None), Index))
        })
        .unwrap()
    }

    fn events(cache: &BinCache) -> Vec<FillEvent> {
        let mut out = Outbox::new();
        cache.poll_progress(&mut out);
        out.as_slice().to_vec()
    }

    #[test]
    fn progress_is_reported_once_the_sweep_drains() {
        let dir = TempDir::new();
        let file = dir.path().join("cache.npz");
        let mut cache = spawn_index(100, Some(file.clone()));
        cache.request_range(99, 99);
        cache.wait();
        let events = events(&cache);
        // ready first, at most one per interval, and the last when the
        // sweep drained
        let progress = |done| FillEvent::Progress(Progress { done, total: 100 });
        assert_eq!(events.first(), Some(&progress(0)));
        assert_eq!(events.last(), Some(&progress(100)));
        assert!(events.len() < 100);
        assert_eq!(cache.n_bins(), Some(100));
        assert!(cache.with_bin(0, 99, |_| ()).is_some());
        assert!(file.exists(), "saved once drained");
    }

    #[test]
    fn the_worker_loads_the_cache_file() {
        let dir = TempDir::new();
        let file = dir.path().join("cache.npz");
        let mut saved = BinStore::new(3, LAYERS, None);
        saved.store(1, &[vec![9, 9]]);
        saved.save(&file).unwrap();
        let mut cache = spawn_index(3, Some(file));
        cache.wait();
        assert_eq!(cache.with_bin(0, 1, <[u8]>::to_vec), Some(vec![9, 9]));
        assert_eq!(cache.with_bin(0, 2, <[u8]>::to_vec), Some(vec![2, 2]));
    }

    /// Fills bins in the order given, recording it, once let through.
    struct Gated {
        order: Arc<Mutex<Vec<usize>>>,
        gate: Option<Receiver<()>>,
    }

    impl ComputeBin for Gated {
        fn compute(&mut self, bin: usize, _: &mut [Vec<u8>]) {
            if let Some(gate) = &self.gate {
                let _ = gate.recv();
            }
            self.order.lock().unwrap().push(bin);
        }
    }

    #[test]
    fn spawn_returns_before_the_store_is_made() {
        let (open, opened) = mpsc::channel::<()>();
        let order = Arc::new(Mutex::new(Vec::new()));
        let compute = Gated {
            order: Arc::clone(&order),
            gate: None,
        };
        let mut cache = BinCache::spawn(None, move || {
            // a slow open: waits until the test lets it through
            opened.recv().unwrap();
            Ok((BinStore::new(10, LAYERS, None), compute))
        })
        .unwrap();
        assert_eq!(cache.n_bins(), None);
        assert!(!cache.complete());
        assert_eq!(cache.with_bin(0, 0, |_| ()), None);
        cache.request_range(7, 7);
        open.send(()).unwrap();
        cache.wait();
        assert_eq!(cache.n_bins(), Some(10));
        assert_eq!(order.lock().unwrap()[0], 7, "an early request goes first");
    }

    #[test]
    fn a_failed_open_is_reported() {
        let mut cache = BinCache::spawn(None, || {
            Err::<(BinStore, Index), _>(MediaError::NotFound("a.mkv".to_owned()))
        })
        .unwrap();
        cache.wait();
        assert_eq!(
            events(&cache),
            [FillEvent::Failed(MediaError::NotFound("a.mkv".to_owned()))]
        );
        assert_eq!(cache.n_bins(), None);
    }

    #[test]
    fn dropping_a_cache_does_not_wait_for_its_worker() {
        let (step, gate) = mpsc::channel();
        let compute = Gated {
            order: Arc::default(),
            gate: Some(gate),
        };
        let cache =
            BinCache::spawn(None, move || Ok((BinStore::new(4, LAYERS, None), compute))).unwrap();
        while cache.n_bins().is_none() {
            thread::yield_now();
        }
        // the worker is stuck in its first bin until `step` sends
        drop(cache);
        // a worker that saw the cancel before its first bin has quit and
        // dropped `gate`: the send then fails, and drop didn't wait either
        let _ = step.send(());
    }

    /// The save writes into a FIFO the test holds open without reading,
    /// so the worker stays inside the save while the owner reads.
    #[cfg(unix)]
    #[test]
    fn a_save_does_not_block_readers() {
        let dir = TempDir::new();
        let file = dir.path().join("cache.npz");
        let fifo = dir.path().join("cache.npz.partial");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success());
        // well over a pipe's buffer, so the save blocks writing it
        let cache = Arc::new(Mutex::new(spawn_index(100_000, Some(file.clone()))));
        // opening the read end waits until the worker's save opens the
        // write end, which it does with the store locked for reading
        let mut reader = fs::File::open(&fifo).unwrap();
        let (done, finished) = mpsc::channel();
        let owner = Arc::clone(&cache);
        thread::spawn(move || {
            let cache = owner.lock().unwrap();
            let bin = cache.with_bin(0, 5, <[u8]>::to_vec);
            cache.request_range(0, 10);
            let _ = done.send((bin, cache.complete()));
        });
        let reads = finished.recv_timeout(Duration::from_secs(10));
        io::copy(&mut reader, &mut io::sink()).unwrap();
        cache.lock().unwrap().wait();
        assert_eq!(reads, Ok((Some(vec![5, 5]), true)), "reads during the save");
        assert!(file.exists());
    }

    #[test]
    fn a_saved_store_loads_back_and_a_different_one_does_not() {
        let dir = TempDir::new();
        let file = dir.path().join("cache.npz");
        let mut store = BinStore::new(4, LAYERS, Some(2));
        store.store(1, &[vec![7, 8]]);
        store.save(&file).unwrap();
        let mut again = BinStore::new(4, LAYERS, Some(2));
        assert!(again.load(&file).unwrap());
        assert_eq!(again.bin(0, 1), Some(&[7, 8][..]));
        assert_eq!(again.computed(), [false, true, false, false]);
        for mut other in [
            BinStore::new(5, LAYERS, Some(2)),
            BinStore::new(4, LAYERS, Some(3)),
            BinStore::new(4, &[("data", &[3])], Some(2)),
        ] {
            assert!(!other.load(&file).unwrap());
            assert_eq!(other.done(), 0);
        }
        let mut missing = BinStore::new(4, LAYERS, None);
        assert!(!missing.load(&dir.path().join("none.npz")).unwrap());
    }

    #[test]
    fn the_cache_path_is_keyed_by_path_and_size() {
        let dir = TempDir::new();
        let source = dir.path().join("ep.mkv");
        fs::write(&source, "12345").unwrap();
        let path = cache_path(dir.path(), &source, "-video-band.npz").unwrap();
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(name.ends_with("-5-video-band.npz"), "{name}");
        assert_eq!(name.len(), 40 + "-5-video-band.npz".len());
        assert_eq!(path.parent(), Some(dir.path()));
    }
}
