//! The splash, `moosub-splash` next to the editor's executable, as the
//! editor runs it: started first thing, told when the editor has loaded,
//! and closed once the editor's window is up beneath it.
//!
//! eframe shows the editor's window as soon as its first frame is
//! painted, so the editor holds that frame back by waiting, before it
//! returns from eframe's app creator, for the splash's `over`: the hold
//! is past (or skipped) and the editor has loaded. The splash stays on
//! top and animates while the window maps and settles beneath it, so
//! nothing is ever blank. A missing or broken splash costs nothing but
//! itself: no `over` within [`TIMEOUT`] and it is killed.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use moosub_core::timing::mark;

/// How long the editor waits for `over` once loaded: the splash's hold
/// with room to spare.
const TIMEOUT: Duration = Duration::from_millis(3500);
/// How long the splash stays up after the editor's first frame at most,
/// while the window settles to its size.
const SETTLE: Duration = Duration::from_millis(500);

/// The running splash, as the editor holds it.
pub(crate) struct SplashChild {
    child: Child,
    stdin: Option<ChildStdin>,
    /// Its lines, read on a thread.
    lines: Receiver<String>,
}

impl std::fmt::Debug for SplashChild {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SplashChild").finish_non_exhaustive()
    }
}

impl SplashChild {
    /// Starts the splash, logging with `verbose`; `None` when it is
    /// missing or cannot start.
    pub(crate) fn spawn(verbose: bool) -> Option<Self> {
        let exe = std::env::current_exe()
            .ok()?
            .with_file_name("moosub-splash");
        let mut child = Command::new(&exe)
            .args(verbose.then_some("-v"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| log::debug!("no splash at {}: {error}", exe.display()))
            .ok()?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take()?;
        let (send, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        Some(Self {
            child,
            stdin,
            lines,
        })
    }

    /// Tells the splash the editor has loaded, and waits until it says
    /// the editor may show its window: its hold is past or skipped, it is
    /// gone, or it took too long.
    pub(crate) fn wait_over(&mut self) {
        if let Some(stdin) = &mut self.stdin
            && writeln!(stdin, "loaded")
                .and_then(|()| stdin.flush())
                .is_err()
        {
            return;
        }
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) if line == "over" => break,
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    log::warn!("the splash never ended; closing it");
                    let _ = self.child.kill();
                    break;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        mark("the splash is over");
    }
}

impl Drop for SplashChild {
    /// Closes the splash: the end of its stdin ends it.
    fn drop(&mut self) {
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_millis(200);
        while Instant::now() < deadline {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The splash over the editor's first frames: closed once the window has
/// painted a frame at the size it opens in, or after [`SETTLE`].
#[derive(Debug)]
pub(crate) struct Handoff {
    splash: SplashChild,
    since: Instant,
    /// Whether a frame was laid out at the wanted size: the splash goes
    /// at the next, once that one is on screen.
    settled: bool,
}

impl Handoff {
    pub(crate) fn new(splash: SplashChild) -> Self {
        Self {
            splash,
            since: Instant::now(),
            settled: false,
        }
    }

    /// Notes a frame, `settled` if laid out at the wanted size; the
    /// splash, to be dropped, once it may go.
    pub(crate) fn frame(mut self, settled: bool) -> Result<SplashChild, Self> {
        if self.settled || self.since.elapsed() >= SETTLE {
            mark("the splash is closed");
            return Ok(self.splash);
        }
        self.settled = settled;
        Err(self)
    }
}
