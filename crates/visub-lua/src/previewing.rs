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

use visub_core::document::subtitle::{LineId, SubtitleLine};
use visub_core::document::{AssStyle, OrderedMap};
use visub_core::jobs::{Jobs, Poster};
use visub_core::progress::{Progress, ProgressList};
use visub_core::script_cache::ScriptCache;
use visub_core::worker::Worker;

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
            started: false,
            worker: None,
            wanted: HashSet::new(),
            shown: HashMap::new(),
        }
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

    fn start_worker(&mut self, jobs: &Jobs) {
        if self.started {
            return;
        }
        self.started = true;
        let shared = Arc::clone(&self.shared);
        let cache_dir = self.cache_dir.clone();
        let poster = jobs.poster();
        let spawned = Worker::spawn("scripts", move |_, _| work(&shared, cache_dir, &poster));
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
fn work(shared: &Arc<Shared>, cache_dir: Option<PathBuf>, poster: &Poster) {
    let mut runner = ScriptRunner::new(cache_dir.map(ScriptCache::new));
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
            (job, wanted)
        };
        let lines = if wanted { runner.run_job(&job) } else { None };
        let made = lines.is_some();
        let reload = {
            let mut state = shared.lock();
            state.queued.remove(&job.key);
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
