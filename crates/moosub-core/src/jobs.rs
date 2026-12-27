//! Background jobs: port of editor.py's `post` / `run_posted`.
//!
//! A job (a plugin's transcription, say) runs on a thread of its own and
//! may not touch the [`Core`]. It shows how far along it is in the
//! [`ProgressList`] until it finishes, and hands its result back as a
//! [`Posted`] closure through a [`Poster`]; [`run_posted`] runs what was
//! posted on the loop's thread, with the whole core.
//!
//! Differences from Python: a posted closure gets the core instead of
//! closing over the editor, and returns a [`CommandResult`] whose error
//! is flashed, as a command's is (Python logs the exception a callback
//! raises; moosub-core has no logger). The wake-up hook (`posted`) is a
//! [`Waker`] set once by the frontend.

use std::fmt;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::changes::Snapshot;
use crate::cmd::CommandResult;
use crate::progress::ProgressList;
use crate::session::Core;

/// Work handed to the loop's thread.
pub type Posted = Box<dyn FnOnce(&mut Core) -> CommandResult + Send>;

/// Wakes the loop's thread up when something is posted (egui's
/// `request_repaint`).
pub type Waker = Box<dyn Fn() + Send + Sync>;

/// Posts work to the loop's thread; clone it into the job's thread.
#[derive(Clone)]
pub struct Poster {
    sender: Sender<Posted>,
    waker: Arc<OnceLock<Waker>>,
    /// The editor's progress list, to show the job in the footer.
    pub progress: ProgressList,
}

impl fmt::Debug for Poster {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Poster").finish_non_exhaustive()
    }
}

impl Poster {
    /// Runs `work` on the loop's thread soon. Work posted after the
    /// editor went away is dropped.
    pub fn post(&self, work: impl FnOnce(&mut Core) -> CommandResult + Send + 'static) {
        if self.sender.send(Box::new(work)).is_ok()
            && let Some(wake) = self.waker.get()
        {
            wake();
        }
    }
}

/// The running jobs and the queue of work posted for the loop's thread
/// (the editor's `progress` and `_posted`).
pub struct Jobs {
    pub progress: ProgressList,
    sender: Sender<Posted>,
    receiver: Receiver<Posted>,
    waker: Arc<OnceLock<Waker>>,
}

impl Default for Jobs {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            progress: ProgressList::default(),
            sender,
            receiver,
            waker: Arc::default(),
        }
    }
}

impl fmt::Debug for Jobs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Jobs")
            .field("progress", &self.progress)
            .finish_non_exhaustive()
    }
}

impl Jobs {
    pub fn poster(&self) -> Poster {
        Poster {
            sender: self.sender.clone(),
            waker: Arc::clone(&self.waker),
            progress: self.progress.clone(),
        }
    }

    /// Sets what wakes the loop's thread; only the first call counts.
    pub fn set_waker(&self, waker: Waker) {
        let _ = self.waker.set(waker);
    }

    /// Whether no job is running.
    pub fn is_idle(&self) -> bool {
        self.progress.is_empty()
    }
}

fn run_one(core: &mut Core, work: Posted) {
    let before = Snapshot::take(core);
    if let Err(error) = work(core) {
        core.editor.flash(error.to_string());
    }
    before.announce(core);
}

/// Runs what was posted, on the loop's thread; whether anything ran.
/// Allocates nothing when nothing was posted.
pub fn run_posted(core: &mut Core) -> bool {
    let mut ran = false;
    while let Ok(work) = core.editor.services.jobs.receiver.try_recv() {
        ran = true;
        run_one(core, work);
    }
    ran
}

/// Waits up to `timeout` for something to be posted and runs it, then
/// what else was posted; whether anything ran.
pub fn run_posted_within(core: &mut Core, timeout: Duration) -> bool {
    match core.editor.services.jobs.receiver.recv_timeout(timeout) {
        Ok(work) => {
            run_one(core, work);
            run_posted(core);
            true
        }
        Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => run_posted(core),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::cmd::CommandError;

    #[test]
    fn posted_work_runs_in_order_on_run_posted() {
        let mut core = Core::default();
        let poster = core.editor.services.jobs.poster();
        poster.post(|core| {
            core.editor.flash("a");
            Ok(())
        });
        poster.post(|core| {
            let before = core.editor.flash.take().unwrap_or_default();
            core.editor.flash(format!("{before}b"));
            Ok(())
        });
        assert_eq!(core.editor.flash, None);
        assert!(run_posted(&mut core));
        assert_eq!(core.editor.flash.as_deref(), Some("ab"));
        assert!(!run_posted(&mut core));
    }

    #[test]
    fn failing_posted_work_does_not_stop_the_rest() {
        let mut core = Core::default();
        let poster = core.editor.services.jobs.poster();
        poster.post(|_| Err(CommandError::Failed("posted work failed".to_owned())));
        poster.post(|core| {
            core.editor.flash("after");
            Ok(())
        });
        assert!(run_posted(&mut core));
        assert_eq!(core.editor.flash.as_deref(), Some("after"));
        assert!(core.editor.services.jobs.is_idle());
    }

    #[test]
    fn the_waker_runs_for_each_post() {
        let core = Core::default();
        let wakes = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&wakes);
        core.editor.services.jobs.set_waker(Box::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        }));
        let poster = core.editor.services.jobs.poster();
        poster.post(|_| Ok(()));
        poster.post(|_| Ok(()));
        assert_eq!(wakes.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_job_thread_posts_its_result() {
        let mut core = Core::default();
        let poster = core.editor.services.jobs.poster();
        let progress = core.editor.services.jobs.progress.start("slow_job");
        let thread = std::thread::spawn(move || {
            poster.post(move |core| {
                progress.finish();
                core.editor.flash("slow_job: done");
                Ok(())
            });
        });
        thread.join().unwrap();
        assert!(run_posted_within(&mut core, Duration::from_secs(5)));
        assert!(core.editor.services.jobs.is_idle());
        assert_eq!(core.editor.flash.as_deref(), Some("slow_job: done"));
    }
}
