//! Port of bubblesub2/debounce.py: coalescing a burst of events into one
//! delayed action.
//!
//! Python starts a `threading.Timer` per `schedule()` call and runs the
//! callback from the timer's thread. Here a [`Debouncer`] is only a
//! deadline: [`schedule`](Debouncer::schedule) moves it to `delay` after
//! now, and whoever owns the debouncer asks [`poll`](Debouncer::poll)
//! from its own event loop (it returns `true` once, when the deadline
//! has passed) and runs the action itself, on its own thread, with `&mut`
//! access to whatever the action touches. There is no callback to box, no
//! thread and no lock, and a poll or a schedule allocates nothing.
//!
//! Time comes from a [`Clock`], so tests drive a [`ManualClock`] and
//! never sleep. A time is a [`Duration`] since the clock's own origin;
//! [`SystemClock`] counts from when it was made, off the monotonic
//! `Instant`.
//!
//! Differences from Python:
//!
//! - `flush` cancels and tells the caller whether something was pending;
//!   Python's runs the callback either way, which here is the caller's
//!   one line (`debouncer.flush(); act();`).
//! - [`Debouncer::time_left`] says how long an event loop may sleep.

use std::cell::Cell;
use std::time::{Duration, Instant};

/// A monotonic time source.
pub trait Clock {
    /// Time since the clock's origin; never goes back.
    fn now(&self) -> Duration;
}

/// The real clock.
#[derive(Debug, Clone, Copy)]
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.origin.elapsed()
    }
}

/// A clock that moves only when told to, for tests.
#[derive(Debug, Default)]
pub struct ManualClock {
    now: Cell<Duration>,
}

impl ManualClock {
    pub const fn new() -> Self {
        Self {
            now: Cell::new(Duration::ZERO),
        }
    }

    pub fn advance(&self, by: Duration) {
        self.now.set(self.now.get() + by);
    }

    pub fn set(&self, now: Duration) {
        self.now.set(now);
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Duration {
        self.now.get()
    }
}

impl<C: Clock + ?Sized> Clock for &C {
    fn now(&self) -> Duration {
        (**self).now()
    }
}

/// Coalesces a burst of [`schedule`](Self::schedule) calls into one due
/// time, `delay` after the last of them: it reflects the final state, not
/// a snapshot from partway through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Debouncer {
    delay: Duration,
    due: Option<Duration>,
}

impl Debouncer {
    pub const fn new(delay: Duration) -> Self {
        Self { delay, due: None }
    }

    pub const fn delay(&self) -> Duration {
        self.delay
    }

    /// Asks for the action `delay` after `now`, replacing any earlier ask.
    pub fn schedule(&mut self, now: Duration) {
        self.due = Some(now + self.delay);
    }

    /// Drops a pending action.
    pub const fn cancel(&mut self) {
        self.due = None;
    }

    /// Drops a pending action because the caller runs it now. Whether one
    /// was pending.
    pub const fn flush(&mut self) -> bool {
        self.due.take().is_some()
    }

    pub const fn is_pending(&self) -> bool {
        self.due.is_some()
    }

    /// `true`, once, when the action is due at `now`.
    pub fn poll(&mut self, now: Duration) -> bool {
        match self.due {
            Some(due) if due <= now => {
                self.due = None;
                true
            }
            _ => false,
        }
    }

    /// How long until the action is due (zero if it is overdue); `None`
    /// with nothing pending.
    pub fn time_left(&self, now: Duration) -> Option<Duration> {
        self.due.map(|due| due.saturating_sub(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DELAY: Duration = Duration::from_millis(50);

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn rapid_schedule_calls_result_in_one_action_after_the_last() {
        let clock = ManualClock::new();
        let mut debouncer = Debouncer::new(DELAY);
        let mut fired = 0;
        for _ in 0..30 {
            debouncer.schedule(clock.now());
            clock.advance(ms(10));
            fired += usize::from(debouncer.poll(clock.now()));
        }
        assert_eq!(fired, 0, "each call pushes the deadline back");
        clock.advance(ms(39));
        assert!(!debouncer.poll(clock.now()));
        clock.advance(ms(1));
        assert!(debouncer.poll(clock.now()));
        assert!(!debouncer.poll(clock.now()), "fires once");
        clock.advance(Duration::from_secs(10));
        assert!(!debouncer.poll(clock.now()));
    }

    #[test]
    fn flush_cancels_the_pending_action() {
        let clock = ManualClock::new();
        let mut debouncer = Debouncer::new(Duration::from_secs(1));
        debouncer.schedule(clock.now());
        assert!(debouncer.flush());
        clock.advance(Duration::from_secs(5));
        assert!(
            !debouncer.poll(clock.now()),
            "the cancelled one never fires"
        );
    }

    #[test]
    fn flush_without_a_pending_schedule_says_so() {
        let mut debouncer = Debouncer::new(Duration::from_secs(1));
        assert!(!debouncer.flush());
    }

    #[test]
    fn cancel_drops_the_pending_action() {
        let clock = ManualClock::new();
        let mut debouncer = Debouncer::new(DELAY);
        debouncer.schedule(clock.now());
        debouncer.cancel();
        clock.advance(ms(100));
        assert!(!debouncer.is_pending());
        assert!(!debouncer.poll(clock.now()));
    }

    #[test]
    fn time_left_counts_down_to_zero() {
        let clock = ManualClock::new();
        let mut debouncer = Debouncer::new(DELAY);
        assert_eq!(debouncer.time_left(clock.now()), None);
        debouncer.schedule(clock.now());
        clock.advance(ms(20));
        assert_eq!(debouncer.time_left(clock.now()), Some(ms(30)));
        clock.advance(ms(100));
        assert_eq!(debouncer.time_left(clock.now()), Some(Duration::ZERO));
    }

    #[test]
    fn the_system_clock_does_not_go_back() {
        let clock = SystemClock::new();
        let first = clock.now();
        assert!(clock.now() >= first);
    }
}
