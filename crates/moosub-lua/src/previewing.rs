//! Port of `ScriptRunner.previewing()` in bubblesub2/scripting.py: the
//! video's preview lays out every line at each edit and mustn't wait on
//! a title's worth of scripts. Within a pass
//! ([`ScriptRunner::previewing`](crate::ScriptRunner::previewing)) a line
//! whose result isn't known yet shows what its script last made of it
//! (so tweaking an argument doesn't flicker), or the line itself, and its
//! job goes to a background thread. That thread owns a runner of its own
//! (a Lua state can't change threads), keeps what it makes in the disk
//! cache and here, and posts a reload of the preview to the loop's
//! thread, which then finds the result. What the last pass asked for is
//! what stays wanted: a job nothing asked for since is dropped unrun.
//!
//! How far the jobs are shows in the footer as one `scripts` job, and a
//! failure is flashed, as Python's `progress` and `failed` did.
//!
//! Difference from Python: no "still running after" flash for a slow
//! script; the engine's time limit stops it instead.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use moosub_core::document::subtitle::{LineId, SubtitleLine};
use moosub_core::document::{AssStyle, OrderedMap};
use moosub_core::jobs::{Jobs, Poster};
use moosub_core::media::span_frames::SpanFrames;
use moosub_core::media::video_crop::Crop;
use moosub_core::progress::{Progress, ProgressList};
use moosub_core::script_cache::ScriptCache;
use moosub_core::worker::Worker;

use crate::outline::Fonts;
use crate::runner::{RESULTS_KEPT, ScriptEvent, ScriptRunner};

/// A line's script run, owned so it can go to the worker.
#[derive(Debug)]
pub(crate) struct Job {
    /// The result's cache key.
    pub key: String,
    pub source: Arc<str>,
    pub digest: Arc<str>,
    pub line: SubtitleLine,
    pub language: String,
    pub style: Option<AssStyle>,
    /// The owner's `[Script Info]`.
    pub info: OrderedMap<String>,
    /// The owner's video file and its crop.
    pub video: Option<String>,
    pub video_crop: Option<Crop>,
}

/// What the loop's thread and the worker share.
#[derive(Debug, Default)]
struct State {
    jobs: VecDeque<Job>,
    queued: HashSet<String>,
    /// What the last pass asked for, and what was queued since.
    wanted: HashSet<String>,
    /// Results made since the loop's thread last looked.
    done: HashMap<String, Arc<[SubtitleLine]>>,
    failed: HashSet<String>,
    batch_done: usize,
    batch_total: usize,
    /// Whether a reload is posted and not run yet.
    reload_posted: bool,
    closed: bool,
    /// The key of the job the worker is running.
    running: Option<String>,
}

#[derive(Debug, Default)]
struct Shared {
    state: Mutex<State>,
    ready: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Who a line is in a pass: its owner's address and its id.
pub(crate) type Who = (usize, LineId);

/// The preview's background scripts: the worker and what the loop's
/// thread remembers of it.
#[derive(Debug)]
pub struct Background {
    shared: Arc<Shared>,
    /// The disk cache's directory, for the worker's runner.
    cache_dir: Option<PathBuf>,
    /// The fonts the worker's runner lays text out with.
    fonts: Option<Fonts>,
    /// The video frames the worker's runner reads, shared with the
    /// export's.
    frames: Option<SpanFrames>,
    started: bool,
    /// The thread that runs the jobs, joined when this is dropped.
    worker: Option<Worker<(), ()>>,
    /// What this pass asked for.
    wanted: HashSet<String>,
    /// What each line's script last made of it, with the script's name.
    shown: HashMap<Who, (String, Arc<[SubtitleLine]>)>,
}

impl Background {
    /// Background scripts keeping their results in `cache_dir` too
    /// (`None`: in memory only). The worker starts with the first job.
    pub fn new(cache_dir: Option<PathBuf>) -> Self {
        Self {
            shared: Arc::default(),
            cache_dir,
            fonts: None,
            frames: None,
            started: false,
            worker: None,
            wanted: HashSet::new(),
            shown: HashMap::new(),
        }
    }

    /// The worker lays text out (`moosub.text_outline`) with `fonts`.
    #[must_use]
    pub fn with_fonts(mut self, fonts: Fonts) -> Self {
        self.fonts = Some(fonts);
        self
    }

    /// The worker reads the video (`moosub.video_frames`) through
    /// `frames`: hand it the export's, and the two share each decode.
    #[must_use]
    pub fn with_video_frames(mut self, frames: SpanFrames) -> Self {
        self.frames = Some(frames);
        self
    }

    pub(crate) fn start_pass(&mut self) {
        self.wanted.clear();
    }

    /// Makes what the pass asked for what is wanted.
    pub(crate) fn end_pass(&mut self) {
        let mut state = self.shared.lock();
        std::mem::swap(&mut state.wanted, &mut self.wanted);
    }

    /// The result the worker made for `key`, if it has.
    pub(crate) fn take_done(&self, key: &str) -> Option<Arc<[SubtitleLine]>> {
        self.shared.lock().done.remove(key)
    }

    /// Keeps `lines` as what `who`'s script `name` last made.
    pub(crate) fn show(&mut self, who: Who, name: &str, lines: Arc<[SubtitleLine]>) {
        if let Some((shown_name, shown)) = self.shown.get_mut(&who) {
            if shown_name != name {
                name.clone_into(shown_name);
            }
            *shown = lines;
            return;
        }
        if self.shown.len() >= RESULTS_KEPT {
            self.shown.clear();
        }
        self.shown.insert(who, (name.to_owned(), lines));
    }

    /// What `who`'s script `name` last made, if it is the same script.
    pub(crate) fn shown(&self, who: Who, name: &str) -> Option<&Arc<[SubtitleLine]>> {
        self.shown
            .get(&who)
            .filter(|(shown_name, _)| shown_name == name)
            .map(|(_, lines)| lines)
    }

    /// Asks for `key`'s result: queues `job()` unless it is queued
    /// already. Whether its job failed (the line then shows as written).
    pub(crate) fn want(&mut self, key: &str, job: impl FnOnce() -> Job, jobs: &Jobs) -> bool {
        self.poll(jobs);
        if !self.wanted.contains(key) {
            self.wanted.insert(key.to_owned());
        }
        let mut state = self.shared.lock();
        if state.failed.contains(key) {
            return true;
        }
        if !state.queued.contains(key) {
            state.queued.insert(key.to_owned());
            state.wanted.insert(key.to_owned());
            state.jobs.push_back(job());
            state.batch_total += 1;
            drop(state);
            self.start_worker(jobs);
            self.shared.ready.notify_one();
        }
        false
    }

    /// If the worker panicked, flashes it once, marks the job it died on
    /// as failed, drops the queue and lets the next job start a new one.
    pub(crate) fn poll(&mut self, jobs: &Jobs) {
        let Some(message) = self.worker.as_ref().and_then(Worker::take_panic) else {
            return;
        };
        self.worker = None;
        self.started = false;
        {
            let mut state = self.shared.lock();
            if let Some(key) = state.running.take() {
                state.failed.insert(key);
            }
            // the old worker's drop closed the state
            state.closed = false;
            state.jobs.clear();
            state.queued.clear();
            state.batch_done = 0;
            state.batch_total = 0;
        }
        log_failure(
            &jobs.poster(),
            format!("The scripts' worker stopped: {message}"),
        );
    }

    fn start_worker(&mut self, jobs: &Jobs) {
        if self.started {
            return;
        }
        self.started = true;
        let shared = Arc::clone(&self.shared);
        let cache_dir = self.cache_dir.clone();
        let fonts = self.fonts.clone();
        let frames = self.frames.clone();
        let poster = jobs.poster();
        let spawned = Worker::spawn("scripts", move |_, _| {
            let mut runner = ScriptRunner::new(cache_dir.map(ScriptCache::new));
            if let Some(fonts) = &fonts {
                runner.set_fonts(fonts);
            }
            if let Some(frames) = &frames {
                runner.set_video_frames(frames);
            }
            work(&shared, runner, &poster);
        });
        match spawned {
            Ok(worker) => {
                // the thread waits on the condvar, not on its requests
                let shared = Arc::clone(&self.shared);
                self.worker = Some(worker.closing_with(move || {
                    shared.lock().closed = true;
                    shared.ready.notify_all();
                }));
            }
            // the lines keep showing as written
            Err(error) => log_failure(&jobs.poster(), format!("Cannot run the scripts: {error}")),
        }
    }
}

/// The worker's loop: one job at a time, in the order asked, each
/// skipped if nothing wants it any more.
fn work(shared: &Arc<Shared>, mut runner: ScriptRunner, poster: &Poster) {
    let mut progress = None;
    loop {
        let (job, wanted) = {
            let mut state = shared.lock();
            while state.jobs.is_empty() && !state.closed {
                state = shared
                    .ready
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            let Some(job) = state.jobs.pop_front().filter(|_| !state.closed) else {
                return;
            };
            announce(&mut state, &mut progress, &poster.progress);
            let wanted = state.wanted.contains(&job.key);
            state.running = Some(job.key.clone());
            (job, wanted)
        };
        let lines = if wanted { runner.run_job(&job) } else { None };
        let made = lines.is_some();
        let reload = {
            let mut state = shared.lock();
            state.queued.remove(&job.key);
            state.running = None;
            state.batch_done += 1;
            if wanted {
                match lines {
                    None => {
                        if state.failed.len() >= RESULTS_KEPT {
                            state.failed.clear();
                        }
                        state.failed.insert(job.key);
                    }
                    Some(lines) => {
                        if state.done.len() >= RESULTS_KEPT {
                            state.done.clear();
                        }
                        state.done.insert(job.key, Arc::from(lines));
                    }
                }
            }
            announce(&mut state, &mut progress, &poster.progress);
            let reload = made && !state.reload_posted;
            state.reload_posted |= reload;
            reload
        };
        for event in runner.take_events() {
            if let ScriptEvent::Failed(message) = event {
                log_failure(poster, message);
            }
        }
        if reload {
            let shared = Arc::clone(shared);
            poster.post(move |core| {
                shared.lock().reload_posted = false;
                core.editor.services.preview.reload();
                Ok(())
            });
        }
    }
}

/// Shows how far the batch since the worker was last idle is, as one
/// footer job.
fn announce(state: &mut State, progress: &mut Option<Progress>, list: &ProgressList) {
    if state.batch_done >= state.batch_total {
        state.batch_done = 0;
        state.batch_total = 0;
        *progress = None;
        return;
    }
    #[expect(clippy::cast_precision_loss, reason = "a fraction for the footer")]
    let fraction = state.batch_done as f64 / state.batch_total as f64;
    progress
        .get_or_insert_with(|| list.start("scripts"))
        .update(Some(fraction), None);
}

/// Flashes `message` on the loop's thread.
fn log_failure(poster: &Poster, message: String) {
    poster.post(move |core| {
        core.editor.flash(message);
        Ok(())
    });
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::{Duration, Instant};

    use moosub_core::jobs::run_posted;
    use moosub_core::session::Core;

    use super::*;

    #[test]
    fn a_panicking_worker_is_flashed_once_and_started_again() {
        let mut core = Core::default();
        core.editor.flash_log = Some(Vec::new());
        let mut background = Background::new(None);
        let worker = Worker::spawn("test-scripts", |_, _| panic!("boom")).unwrap();
        background.worker = Some(worker);
        background.started = true;
        background.shared.lock().running = Some("key".to_owned());
        background.shared.lock().queued.insert("key".to_owned());
        let start = Instant::now();
        while !background.worker.as_ref().unwrap().is_finished()
            && start.elapsed() < Duration::from_secs(5)
        {
            thread::yield_now();
        }
        let jobs = &core.editor.services.jobs;
        background.poll(jobs);
        background.poll(jobs);
        run_posted(&mut core);
        let flashes = core.editor.flash_log.clone().unwrap();
        assert_eq!(flashes.len(), 1, "{flashes:?}");
        assert!(flashes[0].contains("boom"), "{flashes:?}");
        assert!(!background.started && background.worker.is_none());
        let state = background.shared.lock();
        assert!(state.failed.contains("key") && state.queued.is_empty());
        assert!(!state.closed);
    }
}
