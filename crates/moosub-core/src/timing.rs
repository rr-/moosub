//! Timing the start-up's steps: each is logged at debug level with how
//! long it took, under the `startup:` prefix, so `-v` shows where the
//! time goes.

use std::time::Instant;

/// Runs `step`, logging how long it took.
pub fn timed<T>(name: &str, step: impl FnOnce() -> T) -> T {
    let started = Instant::now();
    let out = step();
    log::debug!(
        "startup: {name} took {:.1} ms",
        started.elapsed().as_secs_f64() * 1000.0
    );
    out
}

/// Logs that the start reached `what`, with the time since the process
/// started where the system says.
pub fn mark(what: &str) {
    let since = process_age().map_or_else(String::new, |age| format!(" at {age:.0} ms"));
    log::debug!("startup: {what}{since}");
}

/// How long ago the process started, in milliseconds, from Linux's
/// `/proc/self/stat`; to the clock's tick, 10 ms.
fn process_age() -> Option<f64> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    // after the command's parenthesised name: field 22 is the start, in
    // clock ticks since boot
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    let ticks: f64 = fields.get(19)?.parse().ok()?;
    let uptime: f64 = std::fs::read_to_string("/proc/uptime")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    // USER_HZ is 100 on every Linux it runs on
    Some((uptime - ticks / 100.0) * 1000.0)
}
