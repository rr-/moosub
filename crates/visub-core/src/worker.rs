//! One background thread with its request and result channels, joined
//! when the owner drops it.
//!
//! A bare `thread::spawn` leaves no one to wait for the thread, so it
//! can outlive what it was handed work for, and a panic in it only
//! closes its channel. A [`Worker`] owns the handle: dropping it
//! disconnects the request channel, runs the closer for a thread that
//! blocks on something else, and joins it, for a grace period: a thread
//! still busy after that is detached with a warning, so quitting never
//! waits on it. A panic in the body is caught and logged, and its
//! message waits for [`Worker::take_panic`], so the owner can say so
//! and start a new worker.

use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How long a drop waits for the thread, as Python's `stop(timeout=2.0)`.
const GRACE: Duration = Duration::from_secs(2);

/// Wakes a thread that is blocked on something other than its request
/// channel (a condvar, a socket) so that it notices the close.
type Closer = Box<dyn Fn() + Send>;

pub struct Worker<Req, Res> {
    requests: Option<Sender<Req>>,
    results: Receiver<Res>,
    handle: Option<JoinHandle<()>>,
    closer: Option<Closer>,
    name: String,
    grace: Duration,
    /// The message of the body's panic, until the owner takes it.
    panicked: Arc<Mutex<Option<String>>>,
}

impl<Req: Send + 'static, Res: Send + 'static> Worker<Req, Res> {
    /// Runs `body` on a thread named `name`, with the receiving end of the
    /// requests and the sending end of the results. `body` returns when
    /// the requests disconnect (or when `closer` made it).
    pub fn spawn(
        name: &str,
        body: impl FnOnce(Receiver<Req>, Sender<Res>) + Send + 'static,
    ) -> io::Result<Self> {
        let (requests, request_rx) = mpsc::channel();
        let (result_tx, results) = mpsc::channel();
        let owner = name.to_owned();
        let panicked = Arc::new(Mutex::new(None));
        let record = Arc::clone(&panicked);
        let handle = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                let run = panic::catch_unwind(AssertUnwindSafe(|| body(request_rx, result_tx)));
                if let Err(payload) = run {
                    let message = payload
                        .downcast_ref::<&str>()
                        .map(|message| (*message).to_owned())
                        .or_else(|| payload.downcast_ref::<String>().cloned())
                        .unwrap_or_else(|| "panicked".to_owned());
                    log::warn!("worker {owner} panicked: {message}");
                    *record.lock().unwrap_or_else(PoisonError::into_inner) = Some(message);
                }
            })?;
        Ok(Self {
            requests: Some(requests),
            results,
            handle: Some(handle),
            closer: None,
            name: name.to_owned(),
            grace: GRACE,
            panicked,
        })
    }

    /// Waits this long on drop instead of the default grace period.
    #[must_use]
    pub fn with_grace(mut self, grace: Duration) -> Self {
        self.grace = grace;
        self
    }

    /// Calls `closer` on drop, after the requests disconnect and before
    /// the join: it must make a body blocked elsewhere return.
    #[must_use]
    pub fn closing_with(mut self, closer: impl Fn() + Send + 'static) -> Self {
        self.closer = Some(Box::new(closer));
        self
    }

    /// Queues `request`; false if the thread is gone.
    pub fn send(&self, request: Req) -> bool {
        self.requests
            .as_ref()
            .is_some_and(|requests| requests.send(request).is_ok())
    }

    /// The next result, if one has come.
    pub fn try_recv(&self) -> Option<Res> {
        self.results.try_recv().ok()
    }

    /// Waits for the next result; `None` once the thread has returned.
    pub fn recv(&self) -> Option<Res> {
        self.results.recv().ok()
    }

    /// The message of the body's panic, once: the first call after it
    /// panicked has it, later ones have `None`.
    pub fn take_panic(&self) -> Option<String> {
        self.panicked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Whether the thread has returned (it ended or it panicked).
    pub fn is_finished(&self) -> bool {
        self.handle.as_ref().is_none_or(JoinHandle::is_finished)
    }
}

impl<Req, Res> Drop for Worker<Req, Res> {
    fn drop(&mut self) {
        self.requests = None;
        if let Some(closer) = &self.closer {
            closer();
        }
        if let Some(handle) = self.handle.take() {
            let start = Instant::now();
            while !handle.is_finished() && start.elapsed() < self.grace {
                thread::sleep(Duration::from_millis(10));
            }
            if handle.is_finished() {
                // a panic was caught in the thread; nothing else can fail
                let _ = handle.join();
            } else {
                log::warn!(
                    "worker {} still running after {:?}; detached",
                    self.name,
                    self.grace
                );
            }
        }
    }
}

impl<Req, Res> std::fmt::Debug for Worker<Req, Res> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Worker")
            .field(
                "finished",
                &self.handle.as_ref().is_none_or(JoinHandle::is_finished),
            )
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    fn wait_for<T: Send + 'static>(worker: &Worker<u32, T>) -> Option<T> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            if let Some(result) = worker.try_recv() {
                return Some(result);
            }
            thread::yield_now();
        }
        None
    }

    #[test]
    fn a_request_comes_back_as_a_result() {
        let worker = Worker::spawn("test-double", |requests, results| {
            while let Ok(n) = requests.recv() {
                let _ = results.send(n * 2);
            }
        })
        .unwrap();
        assert!(worker.send(21));
        assert_eq!(wait_for(&worker), Some(42));
    }

    #[test]
    fn dropping_joins_the_thread() {
        let done = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&done);
        let worker: Worker<u32, ()> = Worker::spawn("test-join", move |requests, _| {
            while requests.recv().is_ok() {}
            flag.store(true, Ordering::SeqCst);
        })
        .unwrap();
        drop(worker);
        assert!(done.load(Ordering::SeqCst));
    }

    #[test]
    fn a_closer_wakes_a_body_blocked_elsewhere() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let inside = Arc::clone(&gate);
        let worker: Worker<(), ()> = Worker::spawn("test-close", move |_, _| {
            let (closed, wake) = &*inside;
            let mut closed = closed.lock().unwrap();
            while !*closed {
                closed = wake.wait(closed).unwrap();
            }
        })
        .unwrap();
        let outside = Arc::clone(&gate);
        let worker = worker.closing_with(move || {
            *outside.0.lock().unwrap() = true;
            outside.1.notify_all();
        });
        drop(worker);
    }

    #[test]
    fn a_busy_thread_is_detached_after_the_grace() {
        let worker: Worker<(), ()> = Worker::spawn("test-busy", |_, _| {
            thread::sleep(Duration::from_secs(3));
        })
        .unwrap()
        .with_grace(Duration::from_millis(100));
        let start = Instant::now();
        drop(worker);
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_quick_job_still_joins_within_the_grace() {
        let done = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&done);
        let worker: Worker<(), ()> = Worker::spawn("test-quick", move |requests, _| {
            while requests.recv().is_ok() {}
            thread::sleep(Duration::from_millis(50));
            flag.store(true, Ordering::SeqCst);
        })
        .unwrap()
        .with_grace(Duration::from_secs(2));
        drop(worker);
        assert!(done.load(Ordering::SeqCst));
    }

    #[test]
    fn a_panic_finishes_the_worker() {
        let worker: Worker<(), ()> = Worker::spawn("test-panic", |_, _| panic!("boom")).unwrap();
        let start = Instant::now();
        while !worker.is_finished() && start.elapsed() < Duration::from_secs(5) {
            thread::yield_now();
        }
        assert!(worker.is_finished());
        assert_eq!(worker.take_panic().as_deref(), Some("boom"));
        assert_eq!(worker.take_panic(), None);
    }
}
