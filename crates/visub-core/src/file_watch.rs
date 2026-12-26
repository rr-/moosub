//! Port of `bubblesub2/file_watch.py`: watching files for changes other
//! programs make.
//!
//! A thin adapter that only says which file changed, once a burst of
//! changes to it has settled, and leaves what that means to `disk_sync`.
//! Directories are watched rather than files, since programs often save
//! by writing a new file and renaming it over the old one.
//!
//! Python's `FileWatcher` calls back from watchdog's thread (the callback
//! hands the work to the UI thread). Here nothing calls back:
//!
//! - [`PathWatcher`] is what a frontend's event loop holds: it tells it
//!   what to watch ([`set_paths`](PathWatcher::set_paths)) and, once per
//!   turn of the loop, [`pump`](PathWatcher::pump)s it for the paths that
//!   changed. A turn with nothing to report allocates nothing.
//!   [`next_wake`](PathWatcher::next_wake) says how long the loop may
//!   sleep when it has nothing else to wait for.
//! - [`Settling`] is the logic with no operating system in it: it takes
//!   events (real, or made up by a test) and a [`Clock`] and reports
//!   settled paths. It is a [`PathWatcher`] itself.
//! - [`NotifyWatcher`] feeds a [`Settling`] from the `notify` crate (the
//!   native backend of each platform: inotify, `FSEvents`, and
//!   `ReadDirectoryChangesW` on Windows). `notify`'s thread only sends
//!   the events over a channel and calls the waker the frontend gave it
//!   (e.g. egui's `request_repaint`), so all state stays on the pumping
//!   thread.
//!
//! A frontend wires it up with two lines:
//!
//! ```text
//! watcher.set_paths(&sync.watched_paths());   // when a document's file changes
//! watcher.pump(&mut changed);                 // each turn; feed `changed` to `file_changed`
//! ```
//!
//! Differences from Python:
//!
//! - Paths are `PathBuf` and never go through `str`. They are made
//!   absolute with [`std::path::absolute`] (no symlink resolution, no
//!   `\\?\` prefix on Windows). A watched file is also matched through
//!   its directory's canonical path, which is what macOS reports. On
//!   Windows the comparison ignores ASCII case.
//! - Setting the same paths again does nothing, and one directory's
//!   watch is shared by the files in it.
//! - Errors from `notify` itself (a watch lost, an overflow) are dropped:
//!   the next change to the file reports it anyway.

use std::path::{self, Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use notify::event::{AccessKind, AccessMode};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::debounce::{Clock, Debouncer, SystemClock};

/// Long enough for a program to finish writing a file in a few goes.
pub const SETTLE: Duration = Duration::from_millis(200);

/// A directory that could not be watched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchFailure {
    pub directory: PathBuf,
    pub error: String,
}

/// What a frontend's event loop asks about changing files.
pub trait PathWatcher {
    /// Watches exactly these files from now on. Returns the directories
    /// it could not watch (usually none).
    fn set_paths(&mut self, paths: &[&Path]) -> Vec<WatchFailure>;

    /// Moves the files whose changes have settled to the end of
    /// `changed` (the paths as given to `set_paths`, made absolute).
    fn pump(&mut self, changed: &mut Vec<PathBuf>);

    /// How long until `pump` has something to report, if a change is
    /// settling; `None` when nothing is.
    fn next_wake(&self) -> Option<Duration>;
}

/// Whether `kind` leaves a file with new content. A file being read, or
/// deleted, does not count (bsub reading a file must not report it).
pub fn is_write_event(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(_)
            | EventKind::Modify(_)
            | EventKind::Access(AccessKind::Close(AccessMode::Write))
    )
}

fn same_path(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
    } else {
        a == b
    }
}

#[derive(Debug)]
struct Wanted {
    path: PathBuf,
    /// The same file through its directory's canonical path, if that
    /// differs.
    real: Option<PathBuf>,
}

impl Wanted {
    fn of(path: &Path) -> Self {
        let path = path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let real = path
            .parent()
            .and_then(|dir| dir.canonicalize().ok())
            .zip(path.file_name())
            .map(|(dir, name)| dir.join(name))
            .filter(|real| *real != path);
        Self { path, real }
    }

    fn is(&self, candidate: &Path) -> bool {
        same_path(&self.path, candidate)
            || self
                .real
                .as_deref()
                .is_some_and(|real| same_path(real, candidate))
    }
}

/// Which watched files changed lately and when they settle: the part of a
/// watcher that does not need an operating system.
#[derive(Debug)]
pub struct Settling<C = SystemClock> {
    clock: C,
    settle: Duration,
    wanted: Vec<Wanted>,
    /// Files with a change that has not settled, as indices of `wanted`.
    pending: Vec<(usize, Debouncer)>,
}

impl Settling {
    pub const fn new(clock: SystemClock) -> Self {
        Self::with_clock(clock, SETTLE)
    }
}

impl<C: Clock> Settling<C> {
    pub const fn with_clock(clock: C, settle: Duration) -> Self {
        Self {
            clock,
            settle,
            wanted: Vec::new(),
            pending: Vec::new(),
        }
    }

    /// The directories of the watched files, without repeats.
    pub fn directories(&self) -> Vec<PathBuf> {
        let mut directories: Vec<PathBuf> = Vec::new();
        for dir in self.wanted.iter().filter_map(|w| w.path.parent()) {
            if !directories.iter().any(|seen| seen == dir) {
                directories.push(dir.to_path_buf());
            }
        }
        directories
    }

    /// Whether the watched files are exactly `paths`.
    fn is_set_to(&self, paths: &[&Path]) -> bool {
        self.wanted.len() == paths.len()
            && paths.iter().all(|path| {
                self.wanted
                    .iter()
                    .any(|w| path::absolute(path).is_ok_and(|abs| w.path == abs))
            })
    }

    /// Changes the files to watch; the changes still settling of a file
    /// that stays are kept. Whether anything changed.
    pub fn set_wanted(&mut self, paths: &[&Path]) -> bool {
        if self.is_set_to(paths) {
            return false;
        }
        let wanted: Vec<Wanted> = paths.iter().map(|path| Wanted::of(path)).collect();
        let old = std::mem::take(&mut self.wanted);
        self.pending = std::mem::take(&mut self.pending)
            .into_iter()
            .filter_map(|(index, debouncer)| {
                let new = wanted.iter().position(|w| w.path == old[index].path)?;
                Some((new, debouncer))
            })
            .collect();
        self.wanted = wanted;
        true
    }

    /// A change to `path` (absolute, as an event reports it); ignored if
    /// it is not a watched file.
    pub fn touch(&mut self, path: &Path) {
        let Some(index) = self.wanted.iter().position(|w| w.is(path)) else {
            return;
        };
        let now = self.clock.now();
        if let Some((_, debouncer)) = self.pending.iter_mut().find(|(i, _)| *i == index) {
            debouncer.schedule(now);
        } else {
            let mut debouncer = Debouncer::new(self.settle);
            debouncer.schedule(now);
            self.pending.push((index, debouncer));
        }
    }

    /// An event from the operating system: counts if it leaves content
    /// behind and is not about a directory. A rename names both ends.
    pub fn event(&mut self, event: &Event) {
        if !is_write_event(&event.kind) {
            return;
        }
        for path in &event.paths {
            self.touch(path);
        }
    }

    pub fn pump_settled(&mut self, changed: &mut Vec<PathBuf>) {
        if self.pending.is_empty() {
            return;
        }
        let now = self.clock.now();
        let wanted = &self.wanted;
        self.pending.retain_mut(|(index, debouncer)| {
            let settled = debouncer.poll(now);
            if settled {
                changed.push(wanted[*index].path.clone());
            }
            !settled
        });
    }

    pub fn next_due(&self) -> Option<Duration> {
        let now = self.clock.now();
        self.pending
            .iter()
            .filter_map(|(_, debouncer)| debouncer.time_left(now))
            .min()
    }
}

impl<C: Clock> PathWatcher for Settling<C> {
    fn set_paths(&mut self, paths: &[&Path]) -> Vec<WatchFailure> {
        self.set_wanted(paths);
        Vec::new()
    }

    fn pump(&mut self, changed: &mut Vec<PathBuf>) {
        self.pump_settled(changed);
    }

    fn next_wake(&self) -> Option<Duration> {
        self.next_due()
    }
}

/// A watcher on the platform's native file notification, through the
/// `notify` crate.
pub struct NotifyWatcher {
    watcher: RecommendedWatcher,
    events: Receiver<notify::Result<Event>>,
    settling: Settling,
    directories: Vec<PathBuf>,
}

impl std::fmt::Debug for NotifyWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotifyWatcher")
            .field("directories", &self.directories)
            .finish_non_exhaustive()
    }
}

impl NotifyWatcher {
    /// `wake` runs on `notify`'s thread when an event arrives: have it
    /// wake the frontend's event loop, which then pumps.
    pub fn new(wake: impl Fn() + Send + 'static) -> notify::Result<Self> {
        Self::with_settle(wake, SETTLE)
    }

    pub fn with_settle(wake: impl Fn() + Send + 'static, settle: Duration) -> notify::Result<Self> {
        let (sender, events) = mpsc::channel();
        let watcher = notify::recommended_watcher(move |event| {
            if sender.send(event).is_ok() {
                wake();
            }
        })?;
        Ok(Self {
            watcher,
            events,
            settling: Settling::with_clock(SystemClock::new(), settle),
            directories: Vec::new(),
        })
    }
}

impl PathWatcher for NotifyWatcher {
    fn set_paths(&mut self, paths: &[&Path]) -> Vec<WatchFailure> {
        if !self.settling.set_wanted(paths) {
            return Vec::new();
        }
        let wanted = self.settling.directories();
        let mut failures = Vec::new();
        self.directories.retain(|dir| {
            let keep = wanted.contains(dir);
            if !keep {
                // a directory that is gone is no longer watched anyway
                let _ = self.watcher.unwatch(dir);
            }
            keep
        });
        for dir in wanted {
            if self.directories.contains(&dir) {
                continue;
            }
            match self.watcher.watch(&dir, RecursiveMode::NonRecursive) {
                Ok(()) => self.directories.push(dir),
                Err(error) => failures.push(WatchFailure {
                    directory: dir,
                    error: error.to_string(),
                }),
            }
        }
        failures
    }

    fn pump(&mut self, changed: &mut Vec<PathBuf>) {
        while let Ok(event) = self.events.try_recv() {
            if let Ok(event) = event {
                self.settling.event(&event);
            }
        }
        self.settling.pump_settled(changed);
    }

    fn next_wake(&self) -> Option<Duration> {
        self.settling.next_due()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Instant;

    use notify::event::{CreateKind, DataChange, MetadataKind, ModifyKind, RenameMode};

    use super::*;
    use crate::debounce::ManualClock;
    use crate::test_support::TempDir;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn settling<'a>(clock: &'a ManualClock, paths: &[&str]) -> Settling<&'a ManualClock> {
        let mut settling = Settling::with_clock(clock, ms(50));
        let paths: Vec<&Path> = paths.iter().map(Path::new).collect();
        settling.set_wanted(&paths);
        settling
    }

    fn pumped(settling: &mut Settling<&ManualClock>) -> Vec<PathBuf> {
        let mut changed = Vec::new();
        settling.pump_settled(&mut changed);
        changed
    }

    fn write(path: &str) -> Event {
        Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content))).add_path(path.into())
    }

    #[cfg(unix)]
    const A: &str = "/subs/a.ass";
    #[cfg(unix)]
    const B: &str = "/subs/b.ass";
    #[cfg(windows)]
    const A: &str = "C:\\subs\\a.ass";
    #[cfg(windows)]
    const B: &str = "C:\\subs\\b.ass";

    #[test]
    fn a_burst_is_reported_once_after_it_settles() {
        let clock = ManualClock::new();
        let mut settling = settling(&clock, &[A]);
        for _ in 0..10 {
            settling.event(&write(A));
            clock.advance(ms(30));
            assert!(pumped(&mut settling).is_empty());
        }
        clock.advance(ms(20));
        assert_eq!(pumped(&mut settling), [PathBuf::from(A)]);
        clock.advance(ms(500));
        assert!(pumped(&mut settling).is_empty());
    }

    #[test]
    fn unwatched_files_are_ignored() {
        let clock = ManualClock::new();
        let mut settling = settling(&clock, &[A]);
        settling.event(&write(B));
        clock.advance(ms(500));
        assert!(pumped(&mut settling).is_empty());
        assert_eq!(settling.next_due(), None);
    }

    #[test]
    fn each_file_settles_on_its_own() {
        let clock = ManualClock::new();
        let mut settling = settling(&clock, &[A, B]);
        settling.event(&write(A));
        clock.advance(ms(30));
        settling.event(&write(B));
        clock.advance(ms(20));
        assert_eq!(pumped(&mut settling), [PathBuf::from(A)]);
        clock.advance(ms(30));
        assert_eq!(pumped(&mut settling), [PathBuf::from(B)]);
    }

    #[test]
    fn only_writes_count() {
        let clock = ManualClock::new();
        let mut settling = settling(&clock, &[A]);
        for kind in [
            EventKind::Access(AccessKind::Read),
            EventKind::Access(AccessKind::Open(AccessMode::Read)),
            EventKind::Remove(notify::event::RemoveKind::File),
        ] {
            settling.event(&Event::new(kind).add_path(A.into()));
        }
        clock.advance(ms(500));
        assert!(pumped(&mut settling).is_empty());
        for kind in [
            EventKind::Create(CreateKind::File),
            EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)),
            EventKind::Access(AccessKind::Close(AccessMode::Write)),
        ] {
            settling.event(&Event::new(kind).add_path(A.into()));
            clock.advance(ms(60));
            assert_eq!(pumped(&mut settling).len(), 1, "{kind:?}");
        }
    }

    #[test]
    fn a_file_renamed_over_a_watched_one_counts() {
        let clock = ManualClock::new();
        let mut settling = settling(&clock, &[A]);
        settling.event(
            &Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
                .add_path("/subs/a.ass.tmp".into())
                .add_path(A.into()),
        );
        clock.advance(ms(60));
        assert_eq!(pumped(&mut settling), [PathBuf::from(A)]);
    }

    #[test]
    fn dropping_a_path_forgets_its_pending_change() {
        let clock = ManualClock::new();
        let mut settling = settling(&clock, &[A, B]);
        settling.event(&write(A));
        settling.event(&write(B));
        settling.set_wanted(&[Path::new(B)]);
        clock.advance(ms(60));
        assert_eq!(pumped(&mut settling), [PathBuf::from(B)]);
    }

    #[test]
    fn setting_the_same_paths_changes_nothing() {
        let clock = ManualClock::new();
        let mut settling = settling(&clock, &[A, B]);
        settling.event(&write(A));
        assert!(!settling.set_wanted(&[Path::new(B), Path::new(A)]));
        clock.advance(ms(60));
        assert_eq!(pumped(&mut settling), [PathBuf::from(A)]);
    }

    #[test]
    fn the_next_wake_counts_down_to_the_nearest_file() {
        let clock = ManualClock::new();
        let mut settling = settling(&clock, &[A, B]);
        assert_eq!(settling.next_wake(), None);
        settling.event(&write(A));
        clock.advance(ms(30));
        settling.event(&write(B));
        assert_eq!(settling.next_wake(), Some(ms(20)));
    }

    #[test]
    fn directories_are_listed_once() {
        let clock = ManualClock::new();
        let settling = settling(&clock, &[A, B]);
        assert_eq!(settling.directories(), [Path::new(A).parent().unwrap()]);
    }

    #[test]
    fn the_native_watcher_reports_a_settled_change() {
        let dir = TempDir::new();
        let path = dir.path().join("watched.ass");
        let other = dir.path().join("other.ass");
        fs::write(&path, "one").unwrap();
        let (woken, wakes) = mpsc::channel();
        let mut watcher = NotifyWatcher::with_settle(
            move || {
                let _ = woken.send(());
            },
            ms(50),
        )
        .unwrap();
        assert!(watcher.set_paths(&[&path]).is_empty());

        fs::write(&other, "not watched").unwrap();
        let temporary = dir.path().join("watched.ass.tmp");
        fs::write(&temporary, "two").unwrap();
        fs::rename(&temporary, &path).unwrap();

        let mut changed = Vec::new();
        let give_up = Instant::now() + Duration::from_secs(10);
        while changed.is_empty() && Instant::now() < give_up {
            let wait = watcher.next_wake().unwrap_or(ms(50));
            let _ = wakes.recv_timeout(wait.max(ms(5)));
            watcher.pump(&mut changed);
        }
        assert_eq!(changed, [path::absolute(&path).unwrap()]);
    }

    #[test]
    fn the_native_watcher_reports_a_directory_it_cannot_watch() {
        let dir = TempDir::new();
        let path = dir.path().join("missing").join("a.ass");
        let mut watcher = NotifyWatcher::new(|| {}).unwrap();
        let failures = watcher.set_paths(&[&path]);
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].directory, path.parent().unwrap());
    }
}
