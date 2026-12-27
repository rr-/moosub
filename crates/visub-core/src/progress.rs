//! Port of `bubblesub2/progress.py`: the progress of background jobs, for
//! the footer.
//!
//! A job starts one with [`ProgressList::start`], updates it as it goes
//! and finishes it when done; any number can run at once, each shown
//! until finished. Updating and finishing are safe from any thread: they
//! store values and send [`Topic::JOBS`] down the channel the list was
//! made with, which the owner moves into its
//! [`ChangeBus`](crate::changes::ChangeBus); the footer reads
//! [`ProgressList::items`] when it next redraws.
//!
//! Differences from Python: a [`Progress`] that is dropped is finished,
//! so a job that fails or panics never leaves its row in the footer, and
//! [`ProgressList::items`] copies the jobs out (a snapshot, as Python's
//! tuple of live objects was in effect, since a job may update from
//! another thread at any time).

use std::fmt;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::changes::Topic;

/// What the footer shows of one job.
#[derive(Debug, Clone, PartialEq)]
pub struct ProgressItem {
    pub label: String,
    /// How far along it is (0-1), or `None` while that isn't known yet.
    pub fraction: Option<f64>,
}

impl fmt::Display for ProgressItem {
    /// `label…` while the fraction is unknown, else `label 40%`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.fraction {
            None => write!(f, "{}…", self.label),
            Some(fraction) => write!(f, "{} {:.0}%", self.label, fraction * 100.0),
        }
    }
}

struct Job {
    id: u64,
    item: ProgressItem,
}

#[derive(Default)]
struct Jobs {
    next_id: u64,
    running: Vec<Job>,
}

struct Shared {
    jobs: Mutex<Jobs>,
    changed: Option<Sender<Topic>>,
    /// Called after each message, from the thread that changed the list.
    wake: Option<Waker>,
}

/// What wakes the owner's loop from any thread.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Jobs> {
        // a job that panicked while holding the lock leaves a list that
        // is still a list
        self.jobs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn changed(&self) {
        if let Some(changed) = &self.changed {
            // the owner is gone: nobody to tell
            let _ = changed.send(Topic::JOBS);
            if let Some(wake) = &self.wake {
                wake();
            }
        }
    }
}

/// The running jobs, oldest first.
#[derive(Clone)]
pub struct ProgressList {
    shared: Arc<Shared>,
}

impl fmt::Debug for ProgressList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProgressList")
            .field("running", &self.shared.lock().running.len())
            .finish_non_exhaustive()
    }
}

impl Default for ProgressList {
    /// A list that tells nobody (tests, headless runs).
    fn default() -> Self {
        Self::new(None)
    }
}

impl ProgressList {
    /// A list that sends [`Topic::JOBS`] to `changed` whenever a job
    /// starts, moves on or finishes.
    pub fn new(changed: Option<Sender<Topic>>) -> Self {
        Self::waking(changed, None)
    }

    /// As [`new`](Self::new), and calls `wake` after each message, so
    /// the owner's loop notices without a relay thread.
    pub fn waking(changed: Option<Sender<Topic>>, wake: Option<Waker>) -> Self {
        Self {
            shared: Arc::new(Shared {
                jobs: Mutex::default(),
                changed,
                wake,
            }),
        }
    }

    /// Starts a job, shown until the [`Progress`] is finished or dropped.
    pub fn start(&self, label: &str) -> Progress {
        let id = {
            let mut jobs = self.shared.lock();
            let id = jobs.next_id;
            jobs.next_id += 1;
            jobs.running.push(Job {
                id,
                item: ProgressItem {
                    label: label.to_owned(),
                    fraction: None,
                },
            });
            id
        };
        self.shared.changed();
        Progress {
            shared: Arc::clone(&self.shared),
            id,
        }
    }

    /// The running jobs, oldest first.
    pub fn items(&self) -> Vec<ProgressItem> {
        self.shared
            .lock()
            .running
            .iter()
            .map(|job| job.item.clone())
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.shared.lock().running.is_empty()
    }
}

/// One job's progress. Finishing is dropping it.
pub struct Progress {
    shared: Arc<Shared>,
    id: u64,
}

impl fmt::Debug for Progress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Progress")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl Progress {
    /// How far along the job is (clamped to 0-1; `None`: not known), and
    /// what to call it from now on when `label` is given.
    pub fn update(&self, fraction: Option<f64>, label: Option<&str>) {
        {
            let mut jobs = self.shared.lock();
            if let Some(job) = jobs.running.iter_mut().find(|job| job.id == self.id) {
                job.item.fraction = fraction.map(|fraction| fraction.clamp(0.0, 1.0));
                if let Some(label) = label {
                    label.clone_into(&mut job.item.label);
                }
            }
        }
        self.shared.changed();
    }

    /// Takes the job off the footer; the same as dropping it.
    pub fn finish(self) {
        drop(self);
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        self.shared.lock().running.retain(|job| job.id != self.id);
        self.shared.changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use std::thread;

    #[test]
    fn a_job_shows_its_label_then_its_percentage() {
        let list = ProgressList::default();
        let job = list.start("whisper");
        assert_eq!(list.items()[0].to_string(), "whisper…");
        job.update(Some(0.4), None);
        assert_eq!(list.items()[0].to_string(), "whisper 40%");
        job.update(Some(0.126), Some("whisper pass 2"));
        assert_eq!(list.items()[0].to_string(), "whisper pass 2 13%");
        job.update(None, None);
        assert_eq!(list.items()[0].to_string(), "whisper pass 2…");
    }

    #[test]
    fn the_fraction_is_clamped_and_rounds_like_python() {
        let list = ProgressList::default();
        let job = list.start("x");
        job.update(Some(7.0), None);
        assert_eq!(list.items()[0].fraction, Some(1.0));
        job.update(Some(-1.0), None);
        assert_eq!(list.items()[0].fraction, Some(0.0));
        // `f"{12.5:.0f}"` is 12 (to even), and so is `13.5` -> 14
        job.update(Some(0.125), None);
        assert_eq!(list.items()[0].to_string(), "x 12%");
        job.update(Some(0.135), None);
        assert_eq!(list.items()[0].to_string(), "x 14%");
    }

    #[test]
    fn jobs_run_side_by_side_oldest_first_until_finished() {
        let list = ProgressList::default();
        let first = list.start("a");
        let second = list.start("b");
        let labels = |list: &ProgressList| {
            list.items()
                .into_iter()
                .map(|item| item.label)
                .collect::<Vec<_>>()
        };
        assert_eq!(labels(&list), ["a", "b"]);
        first.finish();
        assert_eq!(labels(&list), ["b"]);
        drop(second);
        assert!(list.is_empty());
    }

    #[test]
    fn every_change_tells_the_owner_even_from_another_thread() {
        let (sender, receiver) = channel();
        let list = ProgressList::new(Some(sender));
        let job = list.start("a");
        thread::spawn(move || {
            job.update(Some(0.5), None);
            job.finish();
        })
        .join()
        .unwrap();
        assert_eq!(receiver.try_iter().count(), 3);
        assert!(list.is_empty());
    }

    #[test]
    fn a_dropped_owner_does_not_stop_a_job() {
        let (sender, receiver) = channel();
        let list = ProgressList::new(Some(sender));
        drop(receiver);
        let job = list.start("a");
        job.update(Some(1.0), None);
        assert_eq!(list.items().len(), 1);
    }
}
